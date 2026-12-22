//! Exact-revision independent financial review.
use super::{draft, model::FinancialReview, statement_prepare, statement_sources};
use kabipay_common::{
    KabiPayError, KabiPayResult, context::ClientClaims, entitlements::Entitlements,
    finance_contract::ExitSubject,
};
use kabipay_loans::LoanPermission;
use kabipay_payables::{Action, PayableAuthority};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stage {
    pub fnf_id: Uuid,
    pub revision: i64,
    pub fingerprint: String,
    pub status: String,
    pub prepared_by: Uuid,
    pub approved_by: Option<Uuid>,
    pub reason: String,
}
pub async fn load(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    fnf: Uuid,
    lock: bool,
) -> KabiPayResult<Option<Stage>> {
    let sql = if lock {
        "SELECT to_jsonb(s) AS snapshot FROM fnf_review_stage s WHERE tenant_id=$1 AND fnf_id=$2 FOR UPDATE"
    } else {
        "SELECT to_jsonb(s) AS snapshot FROM fnf_review_stage s WHERE tenant_id=$1 AND fnf_id=$2"
    };
    db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [tenant.into(), fnf.into()],
    ))
    .await?
    .map(|row| {
        serde_json::from_value(row.try_get("", "snapshot")?)
            .map_err(|_| KabiPayError::Internal("stored FNF review requires reconciliation".into()))
    })
    .transpose()
}
pub async fn prepared(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    subject: &ExitSubject,
    fnf: Uuid,
    revision: i64,
    fingerprint: &str,
    reason: &str,
) -> KabiPayResult<()> {
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO fnf_review_stage(tenant_id,fnf_id,employee_id,separation_id,revision,fingerprint,status,prepared_by,reason) VALUES($1,$2,$3,$4,$5,$6,'PREPARED',$7,$8) ON CONFLICT(tenant_id,fnf_id) DO UPDATE SET revision=EXCLUDED.revision,fingerprint=EXCLUDED.fingerprint,status='PREPARED',prepared_by=EXCLUDED.prepared_by,approved_by=NULL,reason=EXCLUDED.reason,updated_at=NOW()",
        [actor.tenant().into(),fnf.into(),subject.employee_id.into(),subject.separation_id.into(),revision.into(),fingerprint.into(),actor.require_local_user()?.into(),reason.trim().into()])).await?;
    event(
        tx,
        actor,
        fnf,
        revision,
        "PREPARED",
        serde_json::json!({"fingerprint":fingerprint,"reason":reason}),
    )
    .await
}
async fn event(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    fnf: Uuid,
    revision: i64,
    status: &str,
    evidence: serde_json::Value,
) -> KabiPayResult<()> {
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO fnf_review_event(tenant_id,id,fnf_id,revision,status,actor_id,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7)",[actor.tenant().into(),Uuid::new_v4().into(),fnf.into(),revision.into(),status.into(),actor.require_local_user()?.into(),evidence.into()])).await?;
    Ok(())
}
pub async fn current_reviewer(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    user: Uuid,
    permission: &str,
) -> KabiPayResult<()> {
    kabipay_payables::lock_current_identity(tx, tenant, user).await?;
    crate::services::payroll_approval::require_current(tx, tenant, user, permission).await
}
pub async fn verify(
    tx: &DatabaseTransaction,
    claims: &ClientClaims,
    context: &Entitlements,
    subject: &ExitSubject,
    review: &FinancialReview,
    actor: &PayableAuthority,
    permission: LoanPermission,
) -> KabiPayResult<()> {
    statement_sources::verify(tx, actor, context, subject, review).await?;
    let frozen = review.snapshot.authoritative.as_ref().ok_or_else(|| {
        KabiPayError::Validation("legacy FNF draft must be prepared from actual sources".into())
    })?;
    let fresh = statement_prepare::calculate(
        tx,
        claims,
        context,
        subject,
        review.fnf_id,
        review.revision,
        &review.snapshot.input,
        frozen.sources.clone(),
        frozen.policy.clone(),
        frozen.request_fingerprint.clone(),
        permission,
    )
    .await?;
    if fresh.separation_fingerprint != review.snapshot.separation_fingerprint
        || fresh.loan_state_fingerprint != review.snapshot.loan_state_fingerprint
        || serde_json::to_value(&fresh.exposure)?
            != serde_json::to_value(&review.snapshot.exposure)?
        || serde_json::to_value(&fresh.recovery_quote)?
            != serde_json::to_value(&review.snapshot.recovery_quote)?
        || fresh.employee_payout != review.snapshot.employee_payout
        || fresh.residual_loan_receivable != review.snapshot.residual_loan_receivable
    {
        return Err(KabiPayError::Conflict("current Loan exposure or recovery capacity changed; reprepare and review the statement".into()));
    }
    Ok(())
}
pub async fn transition(
    db: &DatabaseConnection,
    tenant: Uuid,
    claims: &ClientClaims,
    context: &Entitlements,
    subject: &ExitSubject,
    fnf: Uuid,
    revision: i64,
    fingerprint: &str,
    command: &str,
    reason: &str,
) -> KabiPayResult<Stage> {
    super::policy::evidence(reason)?;
    let (action, permission, target) = match command {
        "SUBMIT" => (
            Action::FnfPrepare,
            LoanPermission::FnfPreparation,
            "SUBMITTED",
        ),
        "APPROVE" => (
            Action::FnfApprove,
            LoanPermission::FnfReview,
            "APPROVED_LOCKED",
        ),
        "REJECT" => (Action::FnfApprove, LoanPermission::FnfReview, "REJECTED"),
        _ => {
            return Err(KabiPayError::Validation(
                "unsupported FNF review action".into(),
            ));
        }
    };
    let actor = PayableAuthority::local(claims, tenant, action)?;
    let tx = db.begin().await?;
    super::valuation_facts::lock_subject(&tx, &actor, subject).await?;
    crate::services::loan_recovery::lock(&tx, tenant).await?;
    crate::services::payroll_fingerprint::lock_inputs(&tx, tenant).await?;
    kabipay_payables::lock(&tx, tenant).await?;
    let review = draft::load(&tx, tenant, fnf, true)
        .await?
        .ok_or_else(|| KabiPayError::Validation("prepare the statement before review".into()))?;
    let stage = load(&tx, tenant, fnf, true).await?.ok_or_else(|| {
        KabiPayError::Validation("prepare the authoritative statement before review".into())
    })?;
    if review.revision != revision
        || review.fingerprint != fingerprint
        || stage.revision != revision
        || stage.fingerprint != fingerprint
        || review.snapshot.input.separation_id != subject.separation_id
    {
        return Err(KabiPayError::Conflict(
            "FNF review changed; review its current exact revision".into(),
        ));
    }
    if stage.status == target {
        tx.commit().await?;
        return Ok(stage);
    }
    if (command == "SUBMIT" && stage.status != "PREPARED")
        || (command == "APPROVE" && stage.status != "SUBMITTED")
        || (command == "REJECT"
            && !matches!(stage.status.as_str(), "SUBMITTED" | "APPROVED_LOCKED"))
        || (command != "SUBMIT" && stage.prepared_by == claims.sub)
    {
        return Err(KabiPayError::Forbidden(
            "a distinct authorized checker must decide the submitted exact financial revision"
                .into(),
        ));
    }
    if command != "REJECT" {
        verify(&tx, claims, context, subject, &review, &actor, permission).await?;
        current_reviewer(&tx, tenant, stage.prepared_by, "payroll:fnf_prepare").await?;
    }
    let approved = if command == "APPROVE" {
        Some(claims.sub)
    } else {
        None
    };
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE fnf_review_stage SET status=$3,approved_by=$4,reason=$5,updated_at=NOW() WHERE tenant_id=$1 AND fnf_id=$2",[tenant.into(),fnf.into(),target.into(),approved.into(),reason.trim().into()])).await?;
    event(
        &tx,
        &actor,
        fnf,
        revision,
        target,
        serde_json::json!({"fingerprint":fingerprint,"reason":reason,"prior_status":stage.status}),
    )
    .await?;
    let result = load(&tx, tenant, fnf, false)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    tx.commit().await?;
    Ok(result)
}
pub async fn generated(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    review: &FinancialReview,
) -> KabiPayResult<()> {
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE fnf_review_stage SET status='GENERATED',updated_at=NOW() WHERE tenant_id=$1 AND fnf_id=$2 AND revision=$3 AND fingerprint=$4 AND status='APPROVED_LOCKED'",[actor.tenant().into(),review.fnf_id.into(),review.revision.into(),review.fingerprint.clone().into()])).await?;
    event(
        tx,
        actor,
        review.fnf_id,
        review.revision,
        "GENERATED",
        serde_json::json!({"fingerprint":review.fingerprint,"cash_settled":false}),
    )
    .await
}
