//! Observed FNF cash and later returns of completed salary payments.
use crate::services::{
    bank_authority::{BankActor, BankPermission},
    bank_batch_read,
    bank_templates::{reason, stmt},
};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Owner, OwnerKind, PaymentAmount, Selection};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(test)]
#[path = "bank_cash_tests.rs"]
mod tests;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FnfCashInput {
    request_id: Uuid,
    fnf_id: Uuid,
    employee_id: Uuid,
    liability_id: Uuid,
    source_version: String,
    revision: i32,
    fingerprint: String,
    amount: String,
    account_reference: String,
    external_reference: String,
    value_date: chrono::NaiveDate,
    reason: String,
    evidence: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReturnInput {
    request_id: Uuid,
    batch_id: Uuid,
    item_id: Uuid,
    settlement_id: Uuid,
    amount: String,
    external_reference: String,
    reason: String,
    evidence: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FnfReturnInput {
    request_id: Uuid,
    fnf_id: Uuid,
    employee_id: Uuid,
    liability_id: Uuid,
    source_version: String,
    revision: i32,
    fingerprint: String,
    settlement_id: Uuid,
    amount: String,
    value_date: chrono::NaiveDate,
    external_reference: String,
    reason: String,
    evidence: String,
}

pub async fn fnf_return_candidates(
    db: &DatabaseConnection,
    actor: &BankActor,
    after: Option<Uuid>,
    first: i32,
    fnf_id: Option<Uuid>,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::FnfCash)?;
    if !(1..=100).contains(&first) {
        return Err(KabiPayError::Validation("Choose a page size from 1 to 100".into()));
    }
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let rows = tx.query_all(stmt("SELECT s.id AS settlement_id,l.id AS liability_id,l.employee_id,l.source_id AS fnf_id,l.source_version,f.revision,f.fingerprint,e.employee_code,concat_ws(' ',e.first_name,e.last_name) AS employee_name,p.external_reference,s.amount_minor,COALESCE((SELECT -SUM(r.amount_minor) FROM employee_liability_settlement r WHERE r.tenant_id=s.tenant_id AND r.reverses_settlement_id=s.id),0)::bigint AS reversed_minor FROM employee_liability_settlement s JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id JOIN employee_liability_allocation a ON a.tenant_id=s.tenant_id AND a.id=s.allocation_id JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id AND l.employee_id=a.employee_id JOIN fnf_statement f ON f.tenant_id=l.tenant_id AND f.fnf_id=l.source_id JOIN fnf_review_stage v ON v.tenant_id=f.tenant_id AND v.fnf_id=f.fnf_id AND v.revision=f.revision AND v.fingerprint=f.fingerprint AND v.employee_id=l.employee_id AND v.status='GENERATED' JOIN employee e ON e.tenant_id=l.tenant_id AND e.id=l.employee_id WHERE s.tenant_id=$1 AND s.amount_minor>0 AND p.kind='CASH' AND a.owner_kind='FNF_CASH' AND a.owner_id=f.fnf_id AND a.owner_revision=f.revision AND l.source_kind='FNF' AND l.direction='PAYABLE' AND l.evidence->>'revision'=f.revision::text AND l.evidence->>'fingerprint'=f.fingerprint AND ($2::uuid IS NULL OR s.id>$2) AND ($4::uuid IS NULL OR f.fnf_id=$4) ORDER BY s.id LIMIT $3",vec![actor.tenant().into(),after.into(),i64::from(first+1).into(),fnf_id.into()])).await?;
    let has_next = rows.len() > first as usize;
    let mut items = Vec::new();
    for row in rows.iter().take(first as usize) {
        items.push(json!({"settlementId":row.try_get::<Uuid>("","settlement_id")?,"liabilityId":row.try_get::<Uuid>("","liability_id")?,"employeeId":row.try_get::<Uuid>("","employee_id")?,"fnfId":row.try_get::<Uuid>("","fnf_id")?,"sourceVersion":row.try_get::<String>("","source_version")?,"revision":row.try_get::<i64>("","revision")?,"fingerprint":row.try_get::<String>("","fingerprint")?,"employeeCode":row.try_get::<String>("","employee_code")?,"employeeName":row.try_get::<String>("","employee_name")?,"paymentReference":row.try_get::<String>("","external_reference")?,"amountMinor":row.try_get::<i64>("","amount_minor")?.to_string(),"reversedMinor":row.try_get::<i64>("","reversed_minor")?.to_string()}));
    }
    let next = if has_next { items.last().map(|item| item["settlementId"].clone()) } else { None };
    tx.commit().await?;
    Ok(json!({"items":items,"next":next}))
}

pub async fn return_fnf_cash(
    db: &DatabaseConnection,
    actor: &BankActor,
    input: FnfReturnInput,
    business_date: chrono::NaiveDate,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::FnfCash)?;
    reason(&input.reason)?;
    evidence(&input.evidence)?;
    if input.request_id.is_nil() || input.value_date > business_date {
        return Err(KabiPayError::Validation("Provide a request and an actual non-future return date".into()));
    }
    let amount = money(&input.amount)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let linked = tx.query_one(stmt("SELECT p.evidence FROM employee_liability_settlement s JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id JOIN employee_liability_allocation a ON a.tenant_id=s.tenant_id AND a.id=s.allocation_id JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id AND l.employee_id=a.employee_id JOIN fnf_statement f ON f.tenant_id=l.tenant_id AND f.fnf_id=l.source_id JOIN fnf_review_stage r ON r.tenant_id=f.tenant_id AND r.fnf_id=f.fnf_id AND r.revision=f.revision AND r.fingerprint=f.fingerprint AND r.employee_id=l.employee_id AND r.status='GENERATED' WHERE s.tenant_id=$1 AND s.id=$2 AND s.amount_minor>0 AND p.kind='CASH' AND a.owner_kind='FNF_CASH' AND a.owner_id=$3 AND a.owner_revision=$4 AND a.state IN ('SETTLED','RELEASED') AND l.id=$5 AND l.employee_id=$6 AND l.source_kind='FNF' AND l.direction='PAYABLE' AND l.source_version=$7 AND f.fnf_id=$3 AND f.revision=$4::integer AND f.fingerprint=$8 AND l.evidence->>'revision'=f.revision::text AND l.evidence->>'fingerprint'=f.fingerprint",vec![actor.tenant().into(),input.settlement_id.into(),input.fnf_id.into(),input.revision.into(),input.liability_id.into(),input.employee_id.into(),input.source_version.clone().into(),input.fingerprint.clone().into()])).await?
        .ok_or_else(|| KabiPayError::Forbidden("Original issued FNF cash settlement is unavailable".into()))?;
    super::cash_dates::validate_return(&linked.try_get::<Value>("", "evidence")?, input.value_date)?;
    let reversal = kabipay_payables::reverse_settlement(&tx, &actor.payable()?, input.settlement_id, amount,
        &input.external_reference, &input.reason,
        json!({"valueDate":input.value_date,"evidenceReference":input.evidence,"fnfId":input.fnf_id,"liabilityId":input.liability_id,"revision":input.revision,"fingerprint":input.fingerprint}),
        &format!("fnf-return:{}",input.request_id)).await?;
    let outstanding = kabipay_payables::remaining(&tx, actor.tenant(), input.employee_id, input.liability_id).await?;
    let available = kabipay_payables::available(&tx, actor.tenant(), input.employee_id, input.liability_id).await?;
    tx.commit().await?;
    Ok(json!({"reversalId":reversal,"outstandingMinor":outstanding.to_string(),"availableMinor":available.to_string()}))
}

fn money(value: &str) -> KabiPayResult<i64> {
    let value = value
        .parse()
        .map_err(|_| KabiPayError::Validation("Enter a valid cash amount".into()))?;
    let amount = kabipay_payables::minor(value)?;
    if amount <= 0 {
        return Err(KabiPayError::Validation(
            "Cash amount must be positive".into(),
        ));
    }
    Ok(amount)
}

fn evidence(value: &str) -> KabiPayResult<()> {
    if !(3..=500).contains(&value.trim().chars().count()) || value.chars().any(char::is_control) {
        return Err(KabiPayError::Validation(
            "Record an evidence reference of 3 to 500 characters".into(),
        ));
    }
    Ok(())
}

pub async fn candidates(
    db: &DatabaseConnection,
    actor: &BankActor,
    after: Option<Uuid>,
    first: i32,
    fnf_id: Option<Uuid>,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::FnfCash)?;
    if !(1..=100).contains(&first) {
        return Err(KabiPayError::Validation(
            "Choose a page size from 1 to 100".into(),
        ));
    }
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let rows = tx.query_all(stmt("SELECT l.id,l.employee_id,l.source_version,l.amount_minor,l.source_id,s.revision,s.fingerprint,e.employee_code,concat_ws(' ',e.first_name,e.last_name) AS employee_name,b.outstanding_minor,b.available_minor FROM employee_liability l JOIN fnf_statement s ON s.tenant_id=l.tenant_id AND s.fnf_id=l.source_id JOIN fnf_settlement f ON f.tenant_id=s.tenant_id AND f.id=s.fnf_id AND f.status='PROCESSED' JOIN fnf_review_stage r ON r.tenant_id=s.tenant_id AND r.fnf_id=s.fnf_id AND r.revision=s.revision AND r.fingerprint=s.fingerprint AND r.status='GENERATED' AND r.employee_id=l.employee_id JOIN employee e ON e.tenant_id=l.tenant_id AND e.id=l.employee_id CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=$1 AND l.source_kind='FNF' AND l.direction='PAYABLE' AND l.status='APPROVED' AND l.amount_minor>0 AND l.evidence->>'revision'=s.revision::text AND l.evidence->>'fingerprint'=s.fingerprint AND b.outstanding_minor>0 AND ($2::uuid IS NULL OR l.id>$2) AND ($4::uuid IS NULL OR l.source_id=$4) ORDER BY l.id LIMIT $3",vec![actor.tenant().into(),after.into(),i64::from(first+1).into(),fnf_id.into()])).await?;
    let has_next = rows.len() > first as usize;
    let mut items = Vec::new();
    for row in rows.iter().take(first as usize) {
        items.push(json!({"fnfId":row.try_get::<Uuid>("","source_id")?,"employeeId":row.try_get::<Uuid>("","employee_id")?,"liabilityId":row.try_get::<Uuid>("","id")?,"sourceVersion":row.try_get::<String>("","source_version")?,"revision":row.try_get::<i64>("","revision")?,"fingerprint":row.try_get::<String>("","fingerprint")?,"employeeCode":row.try_get::<String>("","employee_code")?,"employeeName":row.try_get::<String>("","employee_name")?,"issuedMinor":row.try_get::<i64>("","amount_minor")?.to_string(),"outstandingMinor":row.try_get::<i64>("","outstanding_minor")?.to_string(),"availableMinor":row.try_get::<i64>("","available_minor")?.to_string()}));
    }
    let next = if has_next {
        items.last().map(|item| item["liabilityId"].clone())
    } else {
        None
    };
    tx.commit().await?;
    Ok(json!({"items":items,"next":next}))
}

pub async fn settle(
    db: &DatabaseConnection,
    actor: &BankActor,
    input: FnfCashInput,
    business_date: chrono::NaiveDate,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::FnfCash)?;
    reason(&input.reason)?;
    evidence(&input.evidence)?;
    if input.request_id.is_nil() || input.value_date > business_date {
        return Err(KabiPayError::Validation(
            "Provide a request and an actual non-future cash value date".into(),
        ));
    }
    let amount = money(&input.amount)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let row=tx.query_one(stmt("SELECT l.id FROM employee_liability l JOIN fnf_statement s ON s.tenant_id=l.tenant_id AND s.fnf_id=l.source_id JOIN fnf_review_stage r ON r.tenant_id=s.tenant_id AND r.fnf_id=s.fnf_id AND r.employee_id=l.employee_id AND r.revision=s.revision AND r.fingerprint=s.fingerprint AND r.status='GENERATED' WHERE l.tenant_id=$1 AND l.id=$2 AND l.employee_id=$3 AND l.source_kind='FNF' AND l.source_id=$4 AND l.source_version=$5 AND l.status='APPROVED' AND l.direction='PAYABLE' AND s.revision=$6::integer AND s.fingerprint=$7",vec![actor.tenant().into(),input.liability_id.into(),input.employee_id.into(),input.fnf_id.into(),input.source_version.clone().into(),input.revision.into(),input.fingerprint.clone().into()])).await?;
    if row.is_none() {
        return Err(KabiPayError::Conflict(
            "Issued FNF payable identity or revision changed".into(),
        ));
    }
    let authority = actor.payable()?;
    let owner = Owner {
        kind: OwnerKind::FnfCash,
        id: input.fnf_id,
        revision: input.revision,
    };
    let key = format!("fnf-cash:{}", input.request_id);
    let reserved = kabipay_payables::reserve(
        &tx,
        &authority,
        &owner,
        &[Selection {
            liability_id: input.liability_id,
            employee_id: input.employee_id,
            source_version: input.source_version,
            amount_minor: amount,
        }],
        &format!("{key}:reserve"),
    )
    .await?;
    let ids=kabipay_payables::settle_payment(&tx,&authority,&owner,&[PaymentAmount { allocation_id:reserved[0].id,amount_minor:amount }],&input.account_reference,&input.external_reference,json!({"valueDate":input.value_date,"reason":input.reason,"evidenceReference":input.evidence,"fingerprint":input.fingerprint}),&format!("{key}:settle")).await?;
    let outstanding =
        kabipay_payables::remaining(&tx, actor.tenant(), input.employee_id, input.liability_id)
            .await?;
    let available =
        kabipay_payables::available(&tx, actor.tenant(), input.employee_id, input.liability_id)
            .await?;
    tx.commit().await?;
    Ok(
        json!({"settlementId":ids[0],"outstandingMinor":outstanding.to_string(),"availableMinor":available.to_string()}),
    )
}

pub async fn return_salary(
    db: &DatabaseConnection,
    actor: &BankActor,
    input: ReturnInput,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::Reconcile)?;
    reason(&input.reason)?;
    evidence(&input.evidence)?;
    if input.request_id.is_nil() {
        return Err(KabiPayError::Validation(
            "Return request identifier is required".into(),
        ));
    }
    let amount = money(&input.amount)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let linked=tx.query_one(stmt("SELECT s.id FROM bank_payment_item i JOIN employee_liability_allocation a ON a.tenant_id=i.tenant_id AND a.id=i.allocation_id AND a.liability_id=i.liability_id AND a.employee_id=i.employee_id JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id AND l.employee_id=a.employee_id AND l.source_kind='PAYROLL' AND l.direction='PAYABLE' JOIN employee_liability_settlement s ON s.tenant_id=a.tenant_id AND s.allocation_id=a.id AND s.amount_minor>0 WHERE i.tenant_id=$1 AND i.batch_id=$2 AND i.id=$3 AND s.id=$4 AND a.owner_kind='BANK_BATCH' AND a.owner_id=i.batch_id AND a.owner_revision=1 AND a.state IN ('PAYMENT_HELD','SETTLED','RELEASED')",vec![actor.tenant().into(),input.batch_id.into(),input.item_id.into(),input.settlement_id.into()])).await?;
    if linked.is_none() {
        return Err(KabiPayError::Forbidden(
            "Original recorded salary settlement is unavailable for this batch item".into(),
        ));
    }
    let reversal = kabipay_payables::reverse_settlement(
        &tx,
        &actor.payable()?,
        input.settlement_id,
        amount,
        &input.external_reference,
        &input.reason,
        json!({"evidenceReference":input.evidence,"batchId":input.batch_id,"itemId":input.item_id}),
        &format!("bank-return:{}", input.request_id),
    )
    .await?;
    let batch = bank_batch_read::detail(&tx, actor.tenant(), input.batch_id).await?;
    tx.commit().await?;
    Ok(json!({"reversalId":reversal,"batch":batch}))
}
