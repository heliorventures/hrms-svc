//! F&F-owned independently approved valuation source factory. Cash remains separate.
use crate::{Action, Liability, PayableAuthority, store};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::Value;
use uuid::Uuid;

/// Caller must also revalidate the frozen Employee/Payroll/Leave valuation facts
/// before its financial approval/finalization. This factory proves owned approval.
pub async fn register_valuation(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    id: Uuid,
) -> KabiPayResult<Liability> {
    actor.require(&[Action::FnfPrepare])?;
    actor.revalidate(tx).await?;
    store::lock(tx, actor.tenant()).await?;
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT to_jsonb(v) AS valuation,to_jsonb(a) AS approval FROM fnf_valuation v JOIN fnf_valuation_approval a ON a.tenant_id=v.tenant_id AND a.valuation_id=v.id AND a.decision='APPROVED' AND a.source_version=v.source_version AND a.reviewed_by<>v.created_by WHERE v.tenant_id=$1 AND v.id=$2 AND NOT EXISTS(SELECT 1 FROM fnf_valuation later JOIN fnf_valuation_approval decision ON decision.tenant_id=later.tenant_id AND decision.valuation_id=later.id AND decision.decision='APPROVED' WHERE later.tenant_id=v.tenant_id AND later.identity_id=v.identity_id AND later.revision>v.revision)",
        [actor.tenant().into(),id.into()])).await?.ok_or_else(||KabiPayError::Validation("current independently approved FNF valuation is required".into()))?;
    let value: Value = row.try_get("", "valuation")?;
    let approval: Value = row.try_get("", "approval")?;
    let employee = serde_json::from_value(value["employee_id"].clone())
        .map_err(|_| KabiPayError::Internal("stored valuation employee is invalid".into()))?;
    let kind = value["kind"].as_str().ok_or(KabiPayError::Unauthorised)?;
    let recovery = matches!(kind, "NOTICE_RECOVERY" | "OTHER_RECOVERY");
    let read = |key: &str| {
        value[key]
            .as_i64()
            .ok_or_else(|| KabiPayError::Internal("stored valuation money is invalid".into()))
    };
    let gross = read("gross_minor")?;
    let paid = read("already_paid_minor")?;
    let withholding = read("withholding_minor")?;
    let face = if recovery {
        gross
    } else {
        gross
            .checked_sub(paid)
            .and_then(|v| v.checked_sub(withholding))
            .filter(|v| *v >= 0)
            .ok_or_else(|| {
                KabiPayError::Validation(
                    "valuation settlement deductions exceed its approved gross".into(),
                )
            })?
    };
    let version = value["source_version"]
        .as_str()
        .ok_or(KabiPayError::Unauthorised)?
        .to_owned();
    store::insert_source(
        tx,
        actor.tenant(),
        employee,
        "FNF_VALUATION",
        id,
        &version,
        if recovery { "RECEIVABLE" } else { "PAYABLE" },
        face,
        "INR",
        serde_json::json!({"valuation":value,"approval":approval}),
        actor,
    )
    .await
}
