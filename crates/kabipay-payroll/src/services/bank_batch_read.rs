use super::{
    bank_authority::{BankActor, BankPermission},
    bank_templates::stmt,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, TransactionTrait};
use serde_json::{json, Value};
use uuid::Uuid;

#[cfg(test)]
#[path = "bank_batch_read_tests.rs"]
mod tests;

pub(crate) fn masked(value: &str) -> String {
    format!(
        "••••{}",
        value
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>()
    )
}

pub async fn candidates(
    db: &DatabaseConnection,
    actor: &BankActor,
    month: i32,
    year: i32,
    after: Option<Uuid>,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::Prepare)?;
    if !(1..=12).contains(&month) || !(1900..=2200).contains(&year) {
        return Err(KabiPayError::Validation(
            "Choose a valid salary period".into(),
        ));
    }
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let legacy=tx.query_one(stmt("SELECT COUNT(*) AS n FROM payslip p JOIN payroll_cycle c ON c.tenant_id=p.tenant_id AND c.id=p.payroll_cycle_id WHERE p.tenant_id=$1 AND c.month=$2 AND c.year=$3 AND c.status='PROCESSED' AND p.net_salary>0 AND NOT EXISTS(SELECT 1 FROM employee_liability l WHERE l.tenant_id=p.tenant_id AND l.source_kind='PAYROLL' AND l.source_id=p.id)",vec![actor.tenant().into(),month.into(),year.into()])).await?.ok_or_else(||KabiPayError::Internal("Bank opening review count unavailable".into()))?.try_get::<i64>("","n")?;
    let rows=tx.query_all(stmt("SELECT l.id,l.employee_id,l.source_version,e.employee_code,concat_ws(' ',e.first_name,e.last_name) AS name,b.outstanding_minor,b.available_minor FROM employee_liability l JOIN payslip p ON p.tenant_id=l.tenant_id AND p.id=l.source_id JOIN payroll_cycle c ON c.tenant_id=p.tenant_id AND c.id=p.payroll_cycle_id JOIN employee e ON e.tenant_id=l.tenant_id AND e.id=l.employee_id CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=$1 AND l.source_kind='PAYROLL' AND l.status='APPROVED' AND c.status='PROCESSED' AND c.month=$2 AND c.year=$3 AND b.outstanding_minor>0 AND ($4::uuid IS NULL OR l.id>$4) ORDER BY l.id LIMIT 101",vec![actor.tenant().into(),month.into(),year.into(),after.into()])).await?;
    let next = if rows.len() > 100 {
        Some(rows[99].try_get::<Uuid>("", "id")?)
    } else {
        None
    };
    let mut items = Vec::new();
    for row in rows.into_iter().take(100) {
        let employee: Uuid = row.try_get("", "employee_id")?;
        let banks=tx.query_all(stmt("SELECT id,account_number,ifsc_code,is_verified,updated_at FROM employee_bank WHERE tenant_id=$1 AND employee_id=$2 AND is_primary ORDER BY id",vec![actor.tenant().into(),employee.into()])).await?;
        let bank = if banks.len() == 1 {
            Some(&banks[0])
        } else {
            None
        };
        let available: i64 = row.try_get("", "available_minor")?;
        let verified = bank
            .map(|bank| bank.try_get::<bool>("", "is_verified"))
            .transpose()?
            .unwrap_or(false);
        let block = if available <= 0 {
            Some("Payment is already held by another batch or settlement")
        } else if banks.len() != 1 {
            Some("Exactly one primary bank account is required")
        } else if !verified {
            Some("Primary bank account requires verification")
        } else {
            None
        };
        items.push(json!({"liabilityId":row.try_get::<Uuid>("","id")?,"employeeId":employee,"sourceVersion":row.try_get::<String>("","source_version")?,"employeeCode":row.try_get::<String>("","employee_code")?,"name":row.try_get::<String>("","name")?,"outstanding":kabipay_payables::amount(row.try_get("","outstanding_minor")?).to_string(),"available":kabipay_payables::amount(available).to_string(),"bankId":bank.map(|bank|bank.try_get::<Uuid>("","id")).transpose()?,"bankUpdatedAt":bank.map(|bank|bank.try_get::<chrono::DateTime<chrono::Utc>>("","updated_at")).transpose()?,"maskedAccount":bank.map(|bank|bank.try_get::<String>("","account_number").map(|value|masked(&value))).transpose()?,"ifsc":bank.map(|bank|bank.try_get::<String>("","ifsc_code")).transpose()?,"blockedReason":block}));
    }
    tx.commit().await?;
    Ok(json!({"items":items,"next":next,"legacyReviewCount":legacy}))
}

pub(crate) async fn detail(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    batch: Uuid,
) -> KabiPayResult<Value> {
    let header=tx.query_one(stmt("SELECT id,month,year,value_date,status,total_minor::text AS total_minor,control_count,checksum,created_at,exported_at FROM bank_payment_batch WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),batch.into()])).await?
        .ok_or_else(||KabiPayError::Validation("Bank batch is unavailable".into()))?;
    let rows=tx.query_all(stmt("SELECT i.id,i.amount_minor::text AS amount_minor,i.beneficiary_snapshot,a.settled_minor::text AS settled_minor,a.reversed_minor::text AS reversed_minor,a.state FROM bank_payment_item i JOIN employee_liability_allocation a ON a.tenant_id=i.tenant_id AND a.id=i.allocation_id WHERE i.tenant_id=$1 AND i.batch_id=$2 ORDER BY i.id",vec![tenant.into(),batch.into()])).await?;
    let cash=tx.query_all(stmt("SELECT i.id AS item_id,s.id,s.amount_minor::text AS amount_minor,p.external_reference,COALESCE((SELECT -SUM(r.amount_minor) FROM employee_liability_settlement r WHERE r.tenant_id=s.tenant_id AND r.reverses_settlement_id=s.id),0)::bigint::text AS reversed_minor FROM bank_payment_item i JOIN employee_liability_settlement s ON s.tenant_id=i.tenant_id AND s.allocation_id=i.allocation_id AND s.amount_minor>0 JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id WHERE i.tenant_id=$1 AND i.batch_id=$2 ORDER BY s.created_at,s.id",vec![tenant.into(),batch.into()])).await?;
    let returned=tx.query_all(stmt("SELECT r.id,r.reverses_settlement_id,(-r.amount_minor)::text AS amount_minor,p.external_reference,p.evidence,r.created_at FROM bank_payment_item i JOIN employee_liability_settlement r ON r.tenant_id=i.tenant_id AND r.allocation_id=i.allocation_id AND r.amount_minor<0 JOIN employee_liability_payment p ON p.tenant_id=r.tenant_id AND p.id=r.payment_id WHERE i.tenant_id=$1 AND i.batch_id=$2 ORDER BY r.created_at,r.id",vec![tenant.into(),batch.into()])).await?;
    let mut returns: std::collections::HashMap<Uuid, Vec<Value>> = std::collections::HashMap::new();
    for entry in returned {
        returns.entry(entry.try_get("", "reverses_settlement_id")?).or_default().push(json!({"id":entry.try_get::<Uuid>("","id")?,"amountMinor":entry.try_get::<String>("","amount_minor")?,"externalReference":entry.try_get::<String>("","external_reference")?,"evidence":entry.try_get::<Value>("","evidence")?,"createdAt":entry.try_get::<chrono::DateTime<chrono::Utc>>("","created_at")?}));
    }
    let mut by_item: std::collections::HashMap<Uuid, Vec<Value>> = std::collections::HashMap::new();
    for entry in cash {
        let id: Uuid = entry.try_get("", "id")?;
        by_item.entry(entry.try_get("", "item_id")?).or_default().push(json!({"id":id,"amountMinor":entry.try_get::<String>("","amount_minor")?,"reversedMinor":entry.try_get::<String>("","reversed_minor")?,"externalReference":entry.try_get::<String>("","external_reference")?,"returns":returns.remove(&id).unwrap_or_default()}));
    }
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let snapshot: Value = row.try_get("", "beneficiary_snapshot")?;
        let item_id: Uuid = row.try_get("", "id")?;
        let settlements = by_item.remove(&item_id).unwrap_or_default();
        items.push(json!({"id":item_id,"amountMinor":row.try_get::<String>("","amount_minor")?,"settledMinor":row.try_get::<String>("","settled_minor")?,"reversedMinor":row.try_get::<String>("","reversed_minor")?,"state":row.try_get::<String>("","state")?,"settlements":settlements,"employeeCode":snapshot["employeeCode"],"beneficiaryName":snapshot["beneficiaryName"],"ifsc":snapshot["ifsc"],"maskedAccount":masked(snapshot["accountNumber"].as_str().unwrap_or(""))}));
    }
    Ok(
        json!({"id":batch,"month":header.try_get::<i32>("","month")?,"year":header.try_get::<i32>("","year")?,"valueDate":header.try_get::<chrono::NaiveDate>("","value_date")?,"status":header.try_get::<String>("","status")?,"totalMinor":header.try_get::<String>("","total_minor")?,"count":header.try_get::<i32>("","control_count")?,"checksum":header.try_get::<String>("","checksum")?,"createdAt":header.try_get::<chrono::DateTime<chrono::Utc>>("","created_at")?,"exportedAt":header.try_get::<Option<chrono::DateTime<chrono::Utc>>>("","exported_at")?,"items":items}),
    )
}

pub async fn list(
    db: &DatabaseConnection,
    actor: &BankActor,
    month: i32,
    year: i32,
    after: Option<&str>,
) -> KabiPayResult<Value> {
    require_salary_read(actor)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let (time, id) = match after {
        Some(raw) => {
            let (time, id) = raw
                .split_once('|')
                .ok_or_else(|| KabiPayError::Validation("Invalid bank batch page".into()))?;
            (
                Some(
                    chrono::DateTime::parse_from_rfc3339(time)
                        .map_err(|_| {
                            KabiPayError::Validation("Invalid bank batch page time".into())
                        })?
                        .with_timezone(&chrono::Utc),
                ),
                Some(Uuid::parse_str(id).map_err(|_| {
                    KabiPayError::Validation("Invalid bank batch page identifier".into())
                })?),
            )
        }
        None => (None, None),
    };
    let rows=tx.query_all(stmt("SELECT id,status,month,year,value_date,total_minor::text AS total_minor,control_count,checksum,created_at,exported_at FROM bank_payment_batch WHERE tenant_id=$1 AND month=$2 AND year=$3 AND ($4::timestamptz IS NULL OR (created_at,id)<($4,$5)) ORDER BY created_at DESC,id DESC LIMIT 21",vec![actor.tenant().into(),month.into(),year.into(),time.into(),id.into()])).await?;
    let next = if rows.len() > 20 {
        Some(format!(
            "{}|{}",
            rows[19]
                .try_get::<chrono::DateTime<chrono::Utc>>("", "created_at")?
                .to_rfc3339(),
            rows[19].try_get::<Uuid>("", "id")?
        ))
    } else {
        None
    };
    let mut batches = Vec::new();
    for row in rows.into_iter().take(20) {
        batches.push(json!({"id":row.try_get::<Uuid>("","id")?,"status":row.try_get::<String>("","status")?,"month":row.try_get::<i32>("","month")?,"year":row.try_get::<i32>("","year")?,"valueDate":row.try_get::<chrono::NaiveDate>("","value_date")?,"totalMinor":row.try_get::<String>("","total_minor")?,"count":row.try_get::<i32>("","control_count")?,"checksum":row.try_get::<String>("","checksum")?,"createdAt":row.try_get::<chrono::DateTime<chrono::Utc>>("","created_at")?,"exportedAt":row.try_get::<Option<chrono::DateTime<chrono::Utc>>>("","exported_at")?}));
    }
    tx.commit().await?;
    Ok(json!({"items":batches,"next":next}))
}

pub async fn read(db: &DatabaseConnection, actor: &BankActor, batch: Uuid) -> KabiPayResult<Value> {
    require_salary_read(actor)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let result = detail(&tx, actor.tenant(), batch).await?;
    tx.commit().await?;
    Ok(result)
}

fn require_salary_read(actor: &BankActor) -> KabiPayResult<()> {
    if [
        BankPermission::Prepare,
        BankPermission::Export,
        BankPermission::Reconcile,
    ]
    .into_iter()
    .any(|permission| actor.require(permission).is_ok())
    {
        Ok(())
    } else {
        Err(KabiPayError::Forbidden(
            "Salary bank batch access requires bank preparation, export or reconciliation authority".into(),
        ))
    }
}
