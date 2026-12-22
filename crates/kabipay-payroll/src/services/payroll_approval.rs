//! Revision-bound review gate; approval never performs financial posting.
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const PREPARE: &str = "payroll:prepare";
pub const SUBMIT: &str = "payroll:submit";
pub const APPROVE: &str = "payroll:approve";
pub const GENERATE: &str = "payroll:generate";
pub const EXPORT: &str = "payroll:register_export";
pub const CONFIGURE: &str = "payroll:review_configure";

pub async fn lock_cycle(db: &DatabaseTransaction, tenant: Uuid, cycle: Uuid) -> KabiPayResult<()> {
    db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("payroll-review:{tenant}:{cycle}").into()],
    ))
    .await?;
    Ok(())
}

pub fn read_permission(
    claims: &kabipay_common::context::ClientClaims,
    tenant: Uuid,
) -> KabiPayResult<&'static str> {
    [PREPARE, SUBMIT, APPROVE, GENERATE, EXPORT, "payroll:manage"]
        .into_iter()
        .find(|permission| require_claims(claims, tenant, permission).is_ok())
        .ok_or_else(|| {
            KabiPayError::Forbidden(
                "payroll review requires an explicit ALL-scoped capability".into(),
            )
        })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReviewState {
    pub status: String,
    pub revision: i32,
    pub fingerprint: String,
    #[serde(default)]
    pub register_fingerprint: String,
    pub prepared_by: Option<Uuid>,
    #[serde(default)]
    pub prepared_by_principal_id: Option<Uuid>,
    #[serde(default)]
    pub submitted_by: Uuid,
    pub approved_by: Option<Uuid>,
    pub policy_revision: i32,
    pub single_operator: bool,
    pub reason: String,
    #[serde(default)]
    pub acknowledgement: super::payroll_draft::FinalizeAcknowledgement,
}

pub fn require_generation(
    review: Option<&ReviewState>,
    revision: i32,
    fingerprint: &str,
) -> KabiPayResult<()> {
    if review.is_none_or(|r| {
        r.status != "APPROVED_LOCKED"
            || r.revision != revision
            || r.fingerprint != fingerprint
            || r.approved_by.is_none()
    }) {
        return Err(KabiPayError::Validation(
            "submit and approve this exact payroll revision before generating payslips".into(),
        ));
    }
    Ok(())
}
pub fn validate_checker(
    maker: Uuid,
    checker: Uuid,
    single: bool,
    reason: &str,
) -> KabiPayResult<()> {
    validate_identity_distinct(maker == checker, single, reason)
}

pub(crate) fn validate_identity_distinct(same_identity: bool, single: bool, reason: &str) -> KabiPayResult<()> {
    if same_identity && (!single || reason.trim().chars().count() < 5) {
        return Err(KabiPayError::Forbidden("a different authorized approver must review payroll; single-operator approval requires explicit tenant policy and an audit reason".into()));
    }
    Ok(())
}

pub(crate) async fn validate_preparer(tenant: Uuid, state: &ReviewState, checker: Uuid, reason: &str) -> KabiPayResult<()> {
    match (state.prepared_by, state.prepared_by_principal_id) {
        (Some(maker), None) => validate_checker(maker, checker, state.single_operator, reason)?,
        (None, Some(principal)) => {
            let same = kabipay_organization_tenant::payroll_checker_same_identity(tenant, principal, checker).await?;
            validate_identity_distinct(same, state.single_operator, reason)?;
        }
        _ => return Err(KabiPayError::Forbidden("current unambiguous preparer identity is required for payroll review".into())),
    }
    validate_checker(state.submitted_by, checker, state.single_operator, reason)
}

/// Exact capability and ALL scope are mandatory even when payroll:manage is present.
pub fn require_claims(
    claims: &kabipay_common::context::ClientClaims,
    tenant: Uuid,
    permission: &str,
) -> KabiPayResult<()> {
    if claims.tenant_id != tenant
        || claims.sub.is_nil()
        || claims.iss != kabipay_common::context::CLIENT_JWT_ISSUER
        || kabipay_common::client_data_scope::data_scope_from_claims(Some(claims), permission)?
            != kabipay_common::context::ScopeType::All
    {
        return Err(KabiPayError::Forbidden(format!(
            "{permission} requires current ALL scope"
        )));
    }
    Ok(())
}

/// Recheck database authority at execution; stored token/reviewer snapshots do not grant access.
pub async fn require_current(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    user: Uuid,
    permission: &str,
) -> KabiPayResult<()> {
    if kabipay_common::important_email::current_email_permission_scope(db, tenant, user, permission)
        .await?
        != Some(kabipay_common::context::ScopeType::All)
    {
        return Err(KabiPayError::Forbidden(format!(
            "{permission} requires current ALL scope"
        )));
    }
    Ok(())
}

pub async fn require_actor(
    db: &DatabaseTransaction,
    actor: &super::payroll_actor::PayrollActor,
    permission: &str,
) -> KabiPayResult<()> {
    let authority = actor.payables()?;
    let exact = match authority.action() {
        kabipay_payables::Action::PayrollPrepare => PREPARE,
        kabipay_payables::Action::PayrollGenerate => GENERATE,
        _ => return Err(KabiPayError::Unauthorised),
    };
    if permission != exact { return Err(KabiPayError::Forbidden("payroll authority is bound to its exact operation".into())); }
    authority.revalidate(db).await
}

pub fn register_fingerprint(draft: &super::payroll_draft::PayrollDraft) -> KabiPayResult<String> {
    let value = serde_json::to_vec(&(
        draft.cycle_id,
        draft.year,
        draft.month,
        draft.revision,
        &draft.fingerprint,
        &draft.employees,
    ))
    .map_err(|_| {
        KabiPayError::Internal("payroll register fingerprint serialization failed".into())
    })?;
    Ok(hex::encode(Sha256::digest(value)))
}

pub async fn load(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    cycle: Uuid,
    revision: i32,
) -> KabiPayResult<Option<ReviewState>> {
    db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT to_jsonb(r) AS snapshot FROM payroll_review_state r WHERE tenant_id=$1 AND cycle_id=$2 AND revision=$3",
        [tenant.into(), cycle.into(), revision.into()])).await?
        .map(|row| serde_json::from_value(row.try_get::<serde_json::Value>("", "snapshot")?).map_err(|_| KabiPayError::Internal("stored payroll approval is invalid".into())))
        .transpose()
}

pub async fn ensure_editable(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    draft: &super::payroll_draft::PayrollDraft,
) -> KabiPayResult<()> {
    if load(db, tenant, draft.cycle_id, draft.revision)
        .await?
        .is_some_and(|r| r.status != "REJECTED")
    {
        return Err(KabiPayError::Conflict(
            "submitted payroll revision is locked; reject for correction before recalculating"
                .into(),
        ));
    }
    Ok(())
}

pub(crate) async fn event(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    cycle: Uuid,
    actor_id: Option<Uuid>,
    actor_principal_id: Option<Uuid>,
    review: &ReviewState,
) -> KabiPayResult<()> {
    let snapshot = serde_json::to_value(review)
        .map_err(|_| KabiPayError::Internal("payroll review event serialization failed".into()))?;
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO payroll_review_event(id,tenant_id,cycle_id,revision,status,actor_id,actor_principal_id,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        [Uuid::new_v4().into(), tenant.into(), cycle.into(), review.revision.into(), review.status.clone().into(), actor_id.into(), actor_principal_id.into(), snapshot.into()])).await?;
    Ok(())
}

pub async fn verify_for_generation(
    db: &DatabaseTransaction,
    tenant: Uuid,
    actor: &super::payroll_actor::PayrollActor,
    draft: &super::payroll_draft::PayrollDraft,
    acknowledgement: &super::payroll_draft::FinalizeAcknowledgement,
) -> KabiPayResult<()> {
    super::payroll_review_policy::lock(db, tenant).await?;
    require_actor(db, actor, GENERATE).await?;
    let review = load(db, tenant, draft.cycle_id, draft.revision).await?;
    require_generation(review.as_ref(), draft.revision, &draft.fingerprint)?;
    let review =
        review.ok_or_else(|| KabiPayError::Validation("payroll approval is missing".into()))?;
    let mut approved_tax = review.acknowledgement.provisional_tax_employees.clone();
    let mut generated_tax = acknowledgement.provisional_tax_employees.clone();
    approved_tax.sort_unstable();
    generated_tax.sort_unstable();
    if review.register_fingerprint != register_fingerprint(draft)?
        || review.policy_revision
            != super::payroll_review_policy::load(db, tenant)
                .await?
                .revision
        || approved_tax != generated_tax
    {
        return Err(KabiPayError::Conflict(
            "approved payroll evidence or policy changed; reject, recalculate and approve again"
                .into(),
        ));
    }
    let approver = review.approved_by.ok_or(KabiPayError::Unauthorised)?;
    validate_preparer(tenant, &review, approver, &review.reason).await?;
    require_current(
        db,
        tenant,
        approver,
        APPROVE,
    )
    .await
}

pub async fn mark_generated(
    db: &DatabaseTransaction,
    tenant: Uuid,
    actor: &super::payroll_actor::PayrollActor,
    draft: &super::payroll_draft::PayrollDraft,
) -> KabiPayResult<()> {
    let mut review = load(db, tenant, draft.cycle_id, draft.revision)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    let result = db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE payroll_review_state SET status='GENERATED',updated_at=NOW() WHERE tenant_id=$1 AND cycle_id=$2 AND revision=$3 AND status='APPROVED_LOCKED'",
        [tenant.into(), draft.cycle_id.into(), draft.revision.into()])).await?;
    if result.rows_affected() != 1 {
        return Err(KabiPayError::Conflict(
            "payroll approval already consumed or changed".into(),
        ));
    }
    review.status = "GENERATED".into();
    event(
        db,
        tenant,
        draft.cycle_id,
        actor.local_user,
        actor.principal,
        &review,
    )
    .await
}

pub use super::payroll_review_command::change;

#[cfg(test)]
#[path = "payroll_approval_tests.rs"]
mod tests;
