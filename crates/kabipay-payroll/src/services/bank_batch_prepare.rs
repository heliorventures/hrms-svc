use super::{
    bank_authority::{BankActor, BankPermission},
    bank_csv::{self, Recipient},
    bank_templates::{self, hash, reason, stmt},
    bank_types::{BatchSelection, PrepareBatch},
};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Owner, OwnerKind, Selection};
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, TransactionTrait};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

async fn recipient(
    tx: &DatabaseTransaction,
    actor: &BankActor,
    input: &PrepareBatch,
    selection: &BatchSelection,
    reference: Uuid,
    debit: &str,
) -> KabiPayResult<Recipient> {
    let source = kabipay_payables::store::load(
        tx,
        actor.tenant(),
        selection.employee_id,
        selection.liability_id,
    )
    .await?;
    if source.source_kind != "PAYROLL"
        || source.direction != "PAYABLE"
        || source.source_version != selection.source_version
        || source.currency != "INR"
    {
        return Err(KabiPayError::Conflict(
            "Select a current generated salary payable from this employee".into(),
        ));
    }
    let period=tx.query_one(stmt("SELECT 1 AS valid FROM payslip p JOIN payroll_cycle c ON c.tenant_id=p.tenant_id AND c.id=p.payroll_cycle_id WHERE p.tenant_id=$1 AND p.id=$2 AND p.employee_id=$3 AND c.month=$4 AND c.year=$5 AND c.status='PROCESSED'",vec![actor.tenant().into(),source.source_id.into(),source.employee_id.into(),input.month.into(),input.year.into()])).await?;
    if period.is_none() {
        return Err(KabiPayError::Conflict(
            "Salary payable is not generated for the selected period".into(),
        ));
    }
    let banks=tx.query_all(stmt("SELECT id,account_number,ifsc_code,bank_name,is_verified,updated_at FROM employee_bank WHERE tenant_id=$1 AND employee_id=$2 AND is_primary ORDER BY id FOR SHARE",vec![actor.tenant().into(),source.employee_id.into()])).await?;
    if banks.len() != 1 {
        return Err(KabiPayError::Validation(
            "Review duplicate or missing primary bank accounts before freezing payments".into(),
        ));
    }
    let bank = &banks[0];
    if bank.try_get::<Uuid>("", "id")? != selection.bank_id
        || bank.try_get::<chrono::DateTime<chrono::Utc>>("", "updated_at")?
            != selection.bank_updated_at
        || !bank.try_get::<bool>("", "is_verified")?
    {
        return Err(KabiPayError::Conflict(
            "Primary bank details changed or require verification; reload and review".into(),
        ));
    }
    let employee = tx
        .query_one(stmt(
            "SELECT employee_code FROM employee WHERE tenant_id=$1 AND id=$2 FOR SHARE",
            vec![actor.tenant().into(), source.employee_id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Validation("Employee bank owner is unavailable".into()))?;
    let amount_minor = kabipay_payables::minor(selection.amount.parse().map_err(|_| {
        KabiPayError::Validation("Enter a valid two-decimal payment amount".into())
    })?)?;
    Ok(Recipient {
        employee_code: employee.try_get("", "employee_code")?,
        beneficiary_name: selection.beneficiary_name.trim().into(),
        bank_name: bank.try_get("", "bank_name")?,
        account_number: bank.try_get("", "account_number")?,
        ifsc: bank.try_get("", "ifsc_code")?,
        amount_minor,
        currency: "INR".into(),
        value_date: input.value_date.to_string(),
        reference: format!("SAL{}", reference.simple()),
        narration: format!("Salary {:04}-{:02}", input.year, input.month),
        debit_account: debit.into(),
    })
}

pub async fn prepare(
    db: &DatabaseConnection,
    actor: &BankActor,
    input: PrepareBatch,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::Prepare)?;
    reason(&input.reason)?;
    if input.request_id.is_nil()
        || !(1..=12).contains(&input.month)
        || !(1900..=2200).contains(&input.year)
        || input.selections.is_empty()
        || input.selections.len() > 2000
    {
        return Err(KabiPayError::Validation("Select a valid salary period and 1 to 2000 payment sources; larger rosters require explicit batches".into()));
    }
    let fingerprint = hash(&input)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    if let Some(row)=tx.query_one(stmt("SELECT id,payload_hash,created_by FROM bank_payment_batch WHERE tenant_id=$1 AND request_id=$2",vec![actor.tenant().into(),input.request_id.into()])).await? {
        if row.try_get::<String>("","payload_hash")?!=fingerprint || row.try_get::<Uuid>("","created_by")?!=actor.user() {return Err(KabiPayError::Conflict("Bank preparation request ID already identifies another payload".into()));}
        let result=super::bank_batch_read::detail(&tx,actor.tenant(),row.try_get("","id")?).await?;tx.commit().await?;return Ok(result);
    }
    let template = bank_templates::load(&tx, actor.tenant(), input.template_id).await?;
    if template.revision != input.template_revision || !template.enabled {
        return Err(KabiPayError::Conflict(
            "Bank template changed or is disabled; review the latest version".into(),
        ));
    }
    let batch = Uuid::new_v4();
    let owner = Owner {
        kind: OwnerKind::BankBatch,
        id: batch,
        revision: 1,
    };
    let mut rows = Vec::new();
    let mut snapshots = Vec::new();
    let mut selections = Vec::new();
    let mut total = 0_i64;
    for selection in &input.selections {
        let item = Uuid::new_v4();
        let row = recipient(
            &tx,
            actor,
            &input,
            selection,
            item,
            &template.definition.debit_account,
        )
        .await?;
        total = total.checked_add(row.amount_minor).ok_or_else(|| {
            KabiPayError::Validation("Bank total exceeds the supported range".into())
        })?;
        selections.push(Selection {
            liability_id: selection.liability_id,
            employee_id: selection.employee_id,
            source_version: selection.source_version.clone(),
            amount_minor: row.amount_minor,
        });
        snapshots.push((item,json!({"employeeCode":row.employee_code,"beneficiaryName":row.beneficiary_name,"accountNumber":row.account_number,"ifsc":row.ifsc,"bankName":row.bank_name,"bankId":selection.bank_id,"bankUpdatedAt":selection.bank_updated_at,"reference":row.reference,"narration":row.narration})));
        rows.push(row);
    }
    let bytes = bank_csv::serialize(&template.definition.template()?, &rows)
        .map_err(|error| KabiPayError::Validation(error.to_string()))?;
    let checksum = hex::encode(Sha256::digest(&bytes));
    let content = String::from_utf8(bytes)
        .map_err(|_| KabiPayError::Validation("Bank CSV encoding failed".into()))?;
    tx.execute(stmt("INSERT INTO bank_payment_batch(tenant_id,id,month,year,value_date,template_id,template_revision,template_snapshot,reason,csv_content,checksum,control_count,total_minor,request_id,payload_hash,created_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",vec![actor.tenant().into(),batch.into(),input.month.into(),input.year.into(),input.value_date.into(),template.id.into(),template.revision.into(),json!(template).into(),input.reason.trim().into(),content.into(),checksum.into(),(rows.len() as i32).into(),total.into(),input.request_id.into(),fingerprint.into(),actor.user().into()])).await?;
    let authority = actor.payable()?;
    let reservations = kabipay_payables::reserve_payment(
        &tx,
        &authority,
        &owner,
        &selections,
        &format!("bank-prepare:{}", input.request_id),
    )
    .await?;
    if reservations.len() != snapshots.len() {
        return Err(KabiPayError::Internal(
            "Bank reservation did not cover every selected item".into(),
        ));
    }
    for ((item, snapshot), reservation) in snapshots.into_iter().zip(reservations) {
        tx.execute(stmt("INSERT INTO bank_payment_item(tenant_id,id,batch_id,employee_id,allocation_id,liability_id,amount_minor,beneficiary_snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",vec![actor.tenant().into(),item.into(),batch.into(),reservation.employee_id.into(),reservation.id.into(),reservation.liability_id.into(),reservation.amount_minor.into(),snapshot.into()])).await?;
    }
    let result = super::bank_batch_read::detail(&tx, actor.tenant(), batch).await?;
    tx.commit().await?;
    Ok(result)
}
