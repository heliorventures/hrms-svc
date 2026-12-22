//! Direct payment is an immutable payable settlement, never mutable PAID bookkeeping.
use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult, context::ClientClaims};
use kabipay_db_entities::tenant::d0015_expense::expense;
use kabipay_payables::{Action, PayableAuthority};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend,EntityTrait, QueryFilter, Set,Statement,
    TransactionTrait,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaymentEvidence {
    pub value_date: NaiveDate,
    pub amount: String,
    pub evidence_reference: String,
}

pub async fn reverse_payment(db:&DatabaseConnection,tenant:Uuid,claims:&ClientClaims,expense_id:Uuid,settlement:Uuid,amount_minor:i64,reference:&str,reason:&str,proof:serde_json::Value,key:&str)->KabiPayResult<Uuid>{
    let authority=PayableAuthority::local(claims,tenant,Action::ExpensePay)?;let tx=db.begin().await?;authority.revalidate(&tx).await?;kabipay_payables::lock(&tx,tenant).await?;
    if tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT s.id FROM employee_liability_settlement s JOIN employee_liability_allocation a ON a.tenant_id=s.tenant_id AND a.id=s.allocation_id JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id WHERE s.tenant_id=$1 AND s.id=$2 AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=$3 AND a.owner_kind='EXPENSE_DIRECT'",[tenant.into(),settlement.into(),expense_id.into()])).await?.is_none(){return Err(KabiPayError::Forbidden("direct expense settlement is unavailable in this source scope".into()));}
    let result=kabipay_payables::reverse_settlement(&tx,&authority,settlement,amount_minor,reference,reason,proof,key).await?;
    let summary = kabipay_payables::expense::summary(&tx, tenant, expense_id).await?;
    let outstanding = summary["outstanding_minor"].as_i64().ok_or_else(|| KabiPayError::Internal("claim ledger balance unavailable".into()))?;
    let transferred = summary["transferred_minor"].as_i64().ok_or_else(|| KabiPayError::Internal("claim transfer balance unavailable".into()))?;
    let fully_paid = outstanding == 0 && transferred == 0;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE expense SET payment_status=CASE WHEN $3 THEN 'PAID' ELSE 'PENDING_PAYMENT' END,paid_at=CASE WHEN $3 THEN COALESCE(paid_at,NOW()) ELSE NULL END,updated_at=NOW() WHERE tenant_id=$1 AND id=$2",[tenant.into(),expense_id.into(),fully_paid.into()])).await?;tx.commit().await?;Ok(result)
}

pub async fn mark_payment_status(
    db: &DatabaseConnection,
    tenant: Uuid,
    claims: &ClientClaims,
    id: Uuid,
    status: &str,
    reference: Option<&str>,
    evidence: Option<serde_json::Value>,
) -> KabiPayResult<expense::Model> {
    let authority = PayableAuthority::local(claims, tenant, Action::ExpensePay)?;
    let status = super::expense_service::normalize_expense_payment_status_wire(status)?;
    let tx = db.begin().await?;
    authority.revalidate(&tx).await?;
    kabipay_payables::lock(&tx, tenant).await?;
    let model = expense::Entity::find()
        .filter(expense::Column::TenantId.eq(tenant))
        .filter(expense::Column::Id.eq(id))
        .filter(expense::Column::IsDeleted.eq(false))
        .one(&tx)
        .await?
        .ok_or_else(|| KabiPayError::NotFound {
            entity: "expense",
            id: id.to_string(),
        })?;
    if !matches!(model.status.as_str(), "APPROVED" | "PARTIAL_APPROVED") {
        return Err(KabiPayError::Validation(
            "only financially approved actual claims can be settled".into(),
        ));
    }
    let mut active: expense::ActiveModel = model.clone().into();
    if status == super::expense_service::PAYMENT_STATUS_PAID {
        let evidence: PaymentEvidence = serde_json::from_value(evidence.ok_or_else(|| {
            KabiPayError::Validation(
                "record actual payment amount, value date and evidence reference".into(),
            )
        })?)
        .map_err(|_| KabiPayError::Validation("invalid actual payment evidence".into()))?;
        let reference =
            kabipay_payables::settlement::normalize_reference(reference.unwrap_or_default())?;
        let paid = rust_decimal::Decimal::from_str_exact(&evidence.amount).map_err(|_| {
            KabiPayError::Validation("payment amount must be an exact decimal".into())
        })?;
        let paid = kabipay_payables::minor(paid)?;
        let key = format!("expense:{id}:{reference}");
        kabipay_payables::expense::settle_actual(
            &tx,
            &authority,
            id,
            paid,
            &reference,
            evidence.value_date,
            serde_json::json!({"evidence_reference":evidence.evidence_reference}),
            &key,
        )
        .await?;
        let summary = kabipay_payables::expense::summary(&tx, tenant, id).await?;
        let fully_paid = summary["outstanding_minor"].as_i64() == Some(0)
            && summary["transferred_minor"].as_i64() == Some(0);
        active.payment_status = Set(if fully_paid {
            "PAID"
        } else {
            "PENDING_PAYMENT"
        }
        .into());
        active.paid_at = Set(fully_paid.then(chrono::Utc::now));
        active.payment_reference = Set(Some(reference));
    } else {
        if model.payment_status == "PAID" {
            return Err(KabiPayError::Conflict(
                "paid expense cannot reopen through a status edit; record a reviewed cash reversal"
                    .into(),
            ));
        }
        let summary = kabipay_payables::expense::summary(&tx, tenant, id).await?;
        if summary["transferred_minor"].as_i64().unwrap_or(0) > 0 {
            return Err(KabiPayError::Conflict(
                "this claim transferred to a generated employee payable; reconcile that payable"
                    .into(),
            ));
        }
        active.payment_status = Set(status.into());
    }
    active.updated_at = Set(chrono::Utc::now());
    active.update(&tx).await?;
    tx.commit().await?;
    expense::Entity::find()
        .filter(expense::Column::TenantId.eq(tenant))
        .filter(expense::Column::Id.eq(id))
        .one(db)
        .await?
        .ok_or(KabiPayError::Unauthorised)
}
