//! Effective, evidenced F&F configuration. No statutory rate is inferred here.
use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Action, PayableAuthority};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Definition {
    pub salary_basis: String,
    pub divisor_days: i64,
    pub rounding: String,
    pub encashable_leave_types: Vec<Uuid>,
    pub encashment_cap_half_days: i64,
    pub notice_start: String,
    pub recovery_order: String,
    pub allow_other_setoff: bool,
    pub allow_loan_setoff: bool,
}
impl Definition {
    pub fn validate(&self) -> KabiPayResult<()> {
        let unique = self
            .encashable_leave_types
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        if self.salary_basis != "FROZEN_LWP_BASIS"
            || !(1..=366).contains(&self.divisor_days)
            || self.rounding != "HALF_UP"
            || self.encashable_leave_types.len() > 100
            || unique.len() != self.encashable_leave_types.len()
            || unique.iter().any(Uuid::is_nil)
            || !(0..=200_000).contains(&self.encashment_cap_half_days)
            || !matches!(
                self.notice_start.as_str(),
                "RESIGNATION_DATE" | "DAY_AFTER_RESIGNATION"
            )
            || self.recovery_order != "OTHER_THEN_LOANS"
        {
            return Err(KabiPayError::Validation("Review supported FNF salary basis, exact day divisor/rounding, leave eligibility, notice basis and recovery priority".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    pub tenant_id: Uuid,
    pub revision: i32,
    pub effective_from: NaiveDate,
    pub definition: Definition,
    pub policy_reference: String,
    pub legal_reference: String,
    pub reason: String,
}
pub async fn effective(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    date: NaiveDate,
) -> KabiPayResult<Version> {
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT to_jsonb(p)-'actor_id'-'created_at' AS snapshot FROM fnf_policy_version p WHERE tenant_id=$1 AND effective_from<=$2 ORDER BY effective_from DESC,revision DESC LIMIT 1",
        [tenant.into(),date.into()])).await?.ok_or_else(||KabiPayError::Validation("Publish and review an effective FNF policy before valuing financial sources".into()))?;
    let policy: Version = serde_json::from_value(row.try_get("", "snapshot")?)
        .map_err(|_| KabiPayError::Internal("stored FNF policy requires reconciliation".into()))?;
    policy.definition.validate()?;
    Ok(policy)
}
pub fn evidence(value: &str) -> KabiPayResult<()> {
    if !(5..=2000).contains(&value.trim().chars().count()) {
        return Err(KabiPayError::Validation(
            "Record a financial evidence reference or reason between 5 and 2000 characters".into(),
        ));
    }
    Ok(())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publish {
    pub expected_revision: i32,
    pub effective_from: NaiveDate,
    pub definition: Definition,
    pub policy_reference: String,
    pub legal_reference: String,
    pub reason: String,
}
pub async fn publish(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    input: &Publish,
) -> KabiPayResult<Version> {
    if actor.action() != Action::FnfConfigure {
        return Err(KabiPayError::Forbidden(
            "FNF policy configuration authority is required".into(),
        ));
    }
    actor.revalidate(tx).await?;
    kabipay_payables::lock(tx, actor.tenant()).await?;
    input.definition.validate()?;
    for value in [
        &input.policy_reference,
        &input.legal_reference,
        &input.reason,
    ] {
        evidence(value)?;
    }
    let current=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT COALESCE(MAX(revision),0)::integer AS revision FROM fnf_policy_version WHERE tenant_id=$1",
        [actor.tenant().into()])).await?.ok_or(KabiPayError::Unauthorised)?.try_get::<i32>("","revision")?;
    if current != input.expected_revision {
        return Err(KabiPayError::Conflict(
            "FNF policy changed; review the current version before publishing".into(),
        ));
    }
    let revision = current
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("FNF policy revision exhausted".into()))?;
    let policy = Version {
        tenant_id: actor.tenant(),
        revision,
        effective_from: input.effective_from,
        definition: input.definition.clone(),
        policy_reference: input.policy_reference.trim().into(),
        legal_reference: input.legal_reference.trim().into(),
        reason: input.reason.trim().into(),
    };
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO fnf_policy_version(tenant_id,revision,effective_from,definition,policy_reference,legal_reference,reason,actor_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        [actor.tenant().into(),revision.into(),input.effective_from.into(),serde_json::to_value(&input.definition)?.into(),policy.policy_reference.clone().into(),policy.legal_reference.clone().into(),policy.reason.clone().into(),actor.require_local_user()?.into()])).await?;
    Ok(policy)
}
