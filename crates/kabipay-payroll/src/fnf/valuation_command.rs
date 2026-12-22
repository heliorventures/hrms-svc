//! Immutable maker proposals and independent approval of actual valuation facts.
use super::{
    valuation_facts,
    valuation_model::{self, Amounts, Request, Valuation},
};
use kabipay_common::{
    KabiPayError, KabiPayResult, entitlements::Entitlements, finance_contract::ExitSubject,
};
use kabipay_payables::{Action, Owner, PayableAuthority};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preview {
    pub amounts: Amounts,
    pub policy_revision: i32,
    pub source_version: String,
}
pub async fn preview(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    subject: &ExitSubject,
    request: &Request,
    exclude: Option<&Owner>,
) -> KabiPayResult<Preview> {
    if !matches!(
        actor.action(),
        Action::FnfPrepare | Action::FnfApprove | Action::FnfRecovery
    ) {
        return Err(KabiPayError::Forbidden(
            "FNF financial authority is required".into(),
        ));
    }
    if request.separation_id != subject.separation_id {
        return Err(KabiPayError::Forbidden(
            "valuation separation binding does not match".into(),
        ));
    }
    let (facts, policy) = valuation_facts::load(
        tx,
        actor,
        context,
        subject,
        request.basis_date,
        request.salary_payslip_id,
        request.leave_type_id,
        exclude,
    )
    .await?;
    let amounts = valuation_model::calculate(request, &facts, &policy)?;
    let source_version = kabipay_loans::command_hash(&(request, &facts, &amounts))
        .map_err(super::coordination::financial_error)?;
    Ok(Preview {
        amounts,
        policy_revision: policy.revision,
        source_version,
    })
}
pub async fn load(db: &impl ConnectionTrait, tenant: Uuid, id: Uuid) -> KabiPayResult<Valuation> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT to_jsonb(v) AS snapshot FROM fnf_valuation v WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), id.into()],
        ))
        .await?
        .ok_or_else(|| {
            KabiPayError::Validation("owned FNF valuation proposal is unavailable".into())
        })?;
    serde_json::from_value(row.try_get("", "snapshot")?)
        .map_err(|_| KabiPayError::Internal("stored FNF valuation requires reconciliation".into()))
}
pub async fn propose(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    subject: &ExitSubject,
    request: &Request,
    expected_revision: i32,
) -> KabiPayResult<Valuation> {
    if actor.action() != Action::FnfPrepare {
        return Err(KabiPayError::Forbidden(
            "FNF preparation authority is required".into(),
        ));
    }
    let quote = preview(tx, actor, context, subject, request, None).await?;
    let key = request.key()?;
    let identity = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO fnf_valuation_identity(tenant_id,id,employee_id,separation_id,kind,source_key,created_by) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(tenant_id,employee_id,separation_id,kind,source_key) DO NOTHING",
        [actor.tenant().into(),identity.into(),subject.employee_id.into(),subject.separation_id.into(),request.kind.wire().into(),key.clone().into(),actor.require_local_user()?.into()])).await?;
    let identity:Uuid=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM fnf_valuation_identity WHERE tenant_id=$1 AND employee_id=$2 AND separation_id=$3 AND kind=$4 AND source_key=$5",[actor.tenant().into(),subject.employee_id.into(),subject.separation_id.into(),request.kind.wire().into(),key.into()])).await?.ok_or(KabiPayError::Unauthorised)?.try_get("","id")?;
    let previous=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id,revision,source_version,created_by FROM fnf_valuation WHERE tenant_id=$1 AND identity_id=$2 ORDER BY revision DESC LIMIT 1",[actor.tenant().into(),identity.into()])).await?;
    if let Some(prior) = &previous {
        if prior.try_get::<String>("", "source_version")? == quote.source_version
            && prior.try_get::<Uuid>("", "created_by")? == actor.require_local_user()?
        {
            return load(tx, actor.tenant(), prior.try_get("", "id")?).await;
        }
    }
    let current = previous
        .map(|row| row.try_get::<i32>("", "revision"))
        .transpose()?
        .unwrap_or(0);
    if current != expected_revision {
        return Err(KabiPayError::Conflict(
            "valuation proposal changed; reload its current revision before replacing it".into(),
        ));
    }
    if tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT p.id FROM fnf_valuation v JOIN fnf_payout_source p ON p.tenant_id=v.tenant_id AND p.source_id=v.id JOIN fnf_review_stage r ON r.tenant_id=p.tenant_id AND r.fnf_id=p.fnf_id WHERE v.tenant_id=$1 AND v.identity_id=$2 AND r.status IN ('SUBMITTED','APPROVED_LOCKED','GENERATED') LIMIT 1",[actor.tenant().into(),identity.into()])).await?.is_some(){return Err(KabiPayError::Conflict("submitted or issued valuation needs explicit rejection or linked financial correction before replacement".into()));}
    let revision = current
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("valuation revision exhausted".into()))?;
    let valuation = Valuation {
        tenant_id: actor.tenant(),
        id: Uuid::new_v4(),
        employee_id: subject.employee_id,
        separation_id: subject.separation_id,
        identity_id: identity,
        revision,
        kind: request.kind,
        policy_revision: quote.policy_revision,
        basis_date: request.basis_date,
        currency: "INR".into(),
        source_version: quote.source_version,
        amounts: quote.amounts,
        reason: request.reason.trim().into(),
        created_by: actor.require_local_user()?,
    };
    let a = &valuation.amounts;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO fnf_valuation(tenant_id,id,employee_id,separation_id,identity_id,revision,kind,policy_revision,basis_date,currency,source_version,gross_minor,taxable_minor,exempt_minor,withholding_minor,already_paid_minor,other_setoff,loan_setoff,basis,tax_evidence,reason,created_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22)",
        [valuation.tenant_id.into(),valuation.id.into(),valuation.employee_id.into(),valuation.separation_id.into(),identity.into(),revision.into(),valuation.kind.wire().into(),valuation.policy_revision.into(),valuation.basis_date.into(),valuation.currency.clone().into(),valuation.source_version.clone().into(),a.gross_minor.into(),a.taxable_minor.into(),a.exempt_minor.into(),a.withholding_minor.into(),a.already_paid_minor.into(),a.other_setoff.into(),a.loan_setoff.into(),a.basis.clone().into(),a.tax_evidence.clone().into(),valuation.reason.clone().into(),actor.require_local_user()?.into()])).await?;
    Ok(valuation)
}

#[allow(clippy::too_many_arguments)]
pub async fn decide(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    subject: &ExitSubject,
    id: Uuid,
    expected_version: &str,
    approve: bool,
    reason: &str,
    evidence: Value,
) -> KabiPayResult<Value> {
    if actor.action() != Action::FnfApprove {
        return Err(KabiPayError::Forbidden(
            "independent FNF approval authority is required".into(),
        ));
    }
    actor.revalidate(tx).await?;
    super::policy::evidence(reason)?;
    if !evidence.is_object() || evidence.as_object().is_none_or(|v| v.is_empty()) {
        return Err(KabiPayError::Validation(
            "record the independent valuation and tax assessment evidence".into(),
        ));
    }
    let valuation = load(tx, actor.tenant(), id).await?;
    if valuation.created_by == actor.require_local_user()?
        || valuation.separation_id != subject.separation_id
        || valuation.employee_id != subject.employee_id
        || valuation.source_version != expected_version
    {
        return Err(KabiPayError::Forbidden(
            "a distinct reviewer must approve the exact owned valuation revision".into(),
        ));
    }
    if approve {
        let request: Request = serde_json::from_value(valuation.amounts.basis["request"].clone())
            .map_err(|_| {
            KabiPayError::Internal("valuation source request requires reconciliation".into())
        })?;
        if preview(tx, actor, context, subject, &request, None)
            .await?
            .source_version
            != valuation.source_version
        {
            return Err(KabiPayError::Conflict("contract, salary, leave, tax or effective policy changed; propose and review a fresh valuation".into()));
        }
    } else {
        kabipay_payables::lock(tx, actor.tenant()).await?;
    }
    let decision = if approve { "APPROVED" } else { "REJECTED" };
    if let Some(row)=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(a) AS snapshot FROM fnf_valuation_approval a WHERE tenant_id=$1 AND valuation_id=$2",[actor.tenant().into(),id.into()])).await?{
        let previous:Value=row.try_get("","snapshot")?;
        if previous["decision"]==decision&&previous["source_version"]==expected_version&&previous["reviewed_by"]==serde_json::json!(actor.require_local_user()?)&&previous["reason"]==reason.trim()&&previous["evidence"]==evidence{return Ok(previous);}
        return Err(KabiPayError::Conflict("this valuation already has an immutable independent decision".into()));
    }
    let approval = Uuid::new_v4();
    if approve {
        cancel_prior_unused_sources(tx, actor, &valuation, approval, reason).await?;
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO fnf_valuation_approval(tenant_id,id,valuation_id,decision,source_version,reason,evidence,reviewed_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",[actor.tenant().into(),approval.into(),id.into(),decision.into(),expected_version.into(),reason.trim().into(),evidence.into(),actor.require_local_user()?.into()])).await?;
    Ok(
        serde_json::json!({"id":approval,"valuation_id":id,"decision":decision,"source_version":expected_version,"reviewed_by":actor.require_local_user()?}),
    )
}

async fn cancel_prior_unused_sources(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    valuation: &Valuation,
    approval: Uuid,
    reason: &str,
) -> KabiPayResult<()> {
    let blocked=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT l.id FROM employee_liability l JOIN fnf_valuation v ON v.tenant_id=l.tenant_id AND v.id=l.source_id JOIN employee_liability_allocation a ON a.tenant_id=l.tenant_id AND a.liability_id=l.id WHERE l.tenant_id=$1 AND l.source_kind='FNF_VALUATION' AND v.identity_id=$2 AND v.id<>$3 AND (a.state IN ('TRANSFERRED','PAYMENT_HELD') OR a.settled_minor>0 OR (a.state='RESERVED' AND a.expires_at>NOW())) LIMIT 1",[actor.tenant().into(),valuation.identity_id.into(),valuation.id.into()])).await?;
    if blocked.is_some() {
        return Err(KabiPayError::Conflict("release or reject the prior draft allocation before replacing its approved valuation; issued sources require a linked adjustment".into()));
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE employee_liability l SET status='CANCELLED',cancellation_evidence=$4 FROM fnf_valuation v WHERE l.tenant_id=$1 AND v.tenant_id=l.tenant_id AND v.id=l.source_id AND l.source_kind='FNF_VALUATION' AND v.identity_id=$2 AND v.id<>$3 AND l.status='APPROVED'",[actor.tenant().into(),valuation.identity_id.into(),valuation.id.into(),serde_json::json!({"replacement_valuation":valuation.id,"approval":approval,"reason":reason,"reviewed_by":actor.require_local_user()?}).into()])).await?;
    Ok(())
}
