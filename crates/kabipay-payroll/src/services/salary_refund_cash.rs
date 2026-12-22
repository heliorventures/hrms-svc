//! Evidence-bound cash payment and return of a salary prepayment correction refund.
use crate::services::{
    bank_authority::{BankActor, BankPermission},
    bank_templates::{reason, stmt},
};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Owner, OwnerKind, PaymentAmount, Selection};
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[cfg(test)]
#[path = "salary_refund_cash_tests.rs"]
mod tests;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefundInput {
    correction_id: Uuid,
    employee_id: Uuid,
    amount: String,
    value_date: chrono::NaiveDate,
    account_reference: String,
    external_reference: String,
    evidence_reference: String,
    reason: String,
    command_key: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefundReturnInput {
    correction_id: Uuid,
    employee_id: Uuid,
    settlement_id: Uuid,
    amount: String,
    value_date: chrono::NaiveDate,
    external_reference: String,
    evidence_reference: String,
    reason: String,
    command_key: String,
}

fn validate(amount: &str, date: chrono::NaiveDate, business_date: chrono::NaiveDate, evidence: &str, reason_text: &str, key: &str) -> KabiPayResult<i64> {
    reason(reason_text)?;
    if date > business_date || !(3..=500).contains(&evidence.trim().chars().count())
        || evidence.chars().any(char::is_control) || key.trim() != key
        || !(1..=100).contains(&key.len()) {
        return Err(KabiPayError::Validation("Record the actual return date, evidence and command key".into()));
    }
    let decimal = amount.parse().map_err(|_| KabiPayError::Validation("Invalid refund amount".into()))?;
    let value = kabipay_payables::minor(decimal)?;
    if value <= 0 { return Err(KabiPayError::Validation("Refund amount must be positive".into())); }
    Ok(value)
}

async fn source(tx: &DatabaseTransaction, actor: &BankActor, employee: Uuid, correction: Uuid) -> KabiPayResult<(Uuid, String, chrono::NaiveDate)> {
    let row = tx.query_one(stmt("SELECT l.id,l.source_version,c.value_date FROM employee_salary_prepayment_correction c JOIN employee_liability l ON l.tenant_id=c.tenant_id AND l.id=c.refund_liability_id AND l.employee_id=c.employee_id AND l.source_id=c.id AND l.source_kind='SALARY_PAYMENT_REFUND' AND l.direction='PAYABLE' AND l.amount_minor=c.consumed_refund_minor AND l.status='APPROVED' WHERE c.tenant_id=$1 AND c.id=$2 AND c.employee_id=$3 AND c.consumed_refund_minor>0",vec![actor.tenant().into(),correction.into(),employee.into()])).await?
        .ok_or_else(|| KabiPayError::Forbidden("Linked salary correction refund is unavailable".into()))?;
    Ok((row.try_get("", "id")?, row.try_get("", "source_version")?, row.try_get("", "value_date")?))
}

pub async fn candidates(db: &DatabaseConnection, actor: &BankActor, after: Option<Uuid>, first: i32) -> KabiPayResult<Value> {
    actor.require(BankPermission::SalaryPaymentRefund)?;
    if !(1..=100).contains(&first) { return Err(KabiPayError::Validation("Choose a page size from 1 to 100".into())); }
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let rows = tx.query_all(stmt("SELECT c.id AS correction_id,l.id AS liability_id,l.employee_id,e.employee_code,concat_ws(' ',e.first_name,e.last_name) AS employee_name,l.amount_minor,b.outstanding_minor,b.available_minor,COALESCE((SELECT jsonb_agg(jsonb_build_object('settlementId',s.id,'amountMinor',s.amount_minor::text,'reversedMinor',COALESCE((SELECT -SUM(r.amount_minor) FROM employee_liability_settlement r WHERE r.tenant_id=s.tenant_id AND r.reverses_settlement_id=s.id),0)::text,'paymentReference',p.external_reference) ORDER BY s.id) FROM employee_liability_allocation a JOIN employee_liability_settlement s ON s.tenant_id=a.tenant_id AND s.allocation_id=a.id AND s.amount_minor>0 JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id WHERE a.tenant_id=l.tenant_id AND a.liability_id=l.id AND a.owner_kind='SALARY_PAYMENT_REFUND' AND a.owner_id=c.id AND a.owner_revision=1),'[]'::jsonb) AS settlements FROM employee_salary_prepayment_correction c JOIN employee_liability l ON l.tenant_id=c.tenant_id AND l.id=c.refund_liability_id AND l.employee_id=c.employee_id AND l.source_id=c.id AND l.source_kind='SALARY_PAYMENT_REFUND' AND l.direction='PAYABLE' AND l.amount_minor=c.consumed_refund_minor AND l.status='APPROVED' JOIN employee e ON e.tenant_id=l.tenant_id AND e.id=l.employee_id CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE c.tenant_id=$1 AND c.consumed_refund_minor>0 AND ($2::uuid IS NULL OR c.id>$2) ORDER BY c.id LIMIT $3",vec![actor.tenant().into(),after.into(),i64::from(first+1).into()])).await?;
    let mut items = Vec::new();
    for row in rows.iter().take(first as usize) {
        items.push(json!({"correctionId":row.try_get::<Uuid>("","correction_id")?,"liabilityId":row.try_get::<Uuid>("","liability_id")?,"employeeId":row.try_get::<Uuid>("","employee_id")?,"employeeCode":row.try_get::<String>("","employee_code")?,"employeeName":row.try_get::<String>("","employee_name")?,"amountMinor":row.try_get::<i64>("","amount_minor")?.to_string(),"outstandingMinor":row.try_get::<i64>("","outstanding_minor")?.to_string(),"availableMinor":row.try_get::<i64>("","available_minor")?.to_string(),"settlements":row.try_get::<Value>("","settlements")?}));
    }
    let next = if rows.len() > first as usize { items.last().map(|i| i["correctionId"].clone()) } else { None };
    tx.commit().await?;
    Ok(json!({"items":items,"next":next}))
}

pub async fn settle(db: &DatabaseConnection, actor: &BankActor, input: RefundInput, business_date: chrono::NaiveDate) -> KabiPayResult<Value> {
    actor.require(BankPermission::SalaryPaymentRefund)?;
    let amount = validate(&input.amount, input.value_date, business_date, &input.evidence_reference, &input.reason, &input.command_key)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let (liability, version, correction_date) = source(&tx, actor, input.employee_id, input.correction_id).await?;
    if input.value_date < correction_date {
        return Err(KabiPayError::Validation("Refund payment date cannot precede the salary correction".into()));
    }
    let authority = actor.payable()?;
    let owner = Owner { kind: OwnerKind::SalaryPaymentRefund, id: input.correction_id, revision: 1 };
    let key = format!("salary-refund:{}", input.command_key);
    let reserved = kabipay_payables::reserve(&tx, &authority, &owner, &[Selection { liability_id: liability, employee_id: input.employee_id, source_version: version, amount_minor: amount }], &format!("{key}:reserve")).await?;
    let ids = kabipay_payables::settle_payment(&tx, &authority, &owner, &[PaymentAmount { allocation_id: reserved[0].id, amount_minor: amount }], &input.account_reference, &input.external_reference, json!({"valueDate":input.value_date,"evidenceReference":input.evidence_reference,"reason":input.reason,"correctionId":input.correction_id}), &format!("{key}:settle")).await?;
    let outstanding = kabipay_payables::remaining(&tx, actor.tenant(), input.employee_id, liability).await?;
    let available = kabipay_payables::available(&tx, actor.tenant(), input.employee_id, liability).await?;
    tx.commit().await?;
    Ok(json!({"settlementId":ids[0],"outstandingMinor":outstanding.to_string(),"availableMinor":available.to_string()}))
}

pub async fn return_refund(db: &DatabaseConnection, actor: &BankActor, input: RefundReturnInput, business_date: chrono::NaiveDate) -> KabiPayResult<Value> {
    actor.require(BankPermission::SalaryPaymentRefund)?;
    let amount = validate(&input.amount, input.value_date, business_date, &input.evidence_reference, &input.reason, &input.command_key)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let (liability, _, _) = source(&tx, actor, input.employee_id, input.correction_id).await?;
    let linked = tx.query_one(stmt("SELECT p.evidence FROM employee_liability_settlement s JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id AND p.kind='CASH' JOIN employee_liability_allocation a ON a.tenant_id=s.tenant_id AND a.id=s.allocation_id WHERE s.tenant_id=$1 AND s.id=$2 AND s.amount_minor>0 AND a.liability_id=$3 AND a.employee_id=$4 AND a.owner_kind='SALARY_PAYMENT_REFUND' AND a.owner_id=$5 AND a.owner_revision=1 AND a.state IN ('SETTLED','RELEASED')",vec![actor.tenant().into(),input.settlement_id.into(),liability.into(),input.employee_id.into(),input.correction_id.into()])).await?
        .ok_or_else(|| KabiPayError::Forbidden("Original refund settlement is unavailable".into()))?;
    super::cash_dates::validate_return(&linked.try_get::<Value>("", "evidence")?, input.value_date)?;
    let reversal = kabipay_payables::reverse_settlement(&tx, &actor.payable()?, input.settlement_id, amount, &input.external_reference, &input.reason, json!({"valueDate":input.value_date,"evidenceReference":input.evidence_reference,"correctionId":input.correction_id}), &format!("salary-refund-return:{}",input.command_key)).await?;
    let outstanding = kabipay_payables::remaining(&tx, actor.tenant(), input.employee_id, liability).await?;
    let available = kabipay_payables::available(&tx, actor.tenant(), input.employee_id, liability).await?;
    tx.commit().await?;
    Ok(json!({"reversalId":reversal,"outstandingMinor":outstanding.to_string(),"availableMinor":available.to_string()}))
}
