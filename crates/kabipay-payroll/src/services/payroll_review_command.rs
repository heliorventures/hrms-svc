//! Authorized submission and review transitions never perform financial posting.
use super::payroll_approval::{
    event, load, lock_cycle, register_fingerprint, require_claims, require_current,
    validate_preparer, ReviewState, APPROVE, SUBMIT,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use uuid::Uuid;

pub async fn change(
    db: &DatabaseConnection,
    tenant: Uuid,
    claims: &kabipay_common::context::ClientClaims,
    entitlements: &kabipay_common::entitlements::Entitlements,
    cycle: Uuid,
    revision: i32,
    fingerprint: &str,
    action: &str,
    reason: &str,
    acknowledgement: super::payroll_draft::FinalizeAcknowledgement,
) -> KabiPayResult<super::payroll_draft::PayrollDraft> {
    let permission = match action {
        "SUBMIT" => SUBMIT,
        "APPROVE" | "REJECT" => APPROVE,
        _ => {
            return Err(KabiPayError::Validation(
                "unsupported payroll review action".into(),
            ));
        }
    };
    require_claims(claims, tenant, permission)?;
    super::payroll_review_policy::validate_reason(reason)?;
    entitlements.require_tenant(tenant)?;
    if claims.iss != kabipay_common::context::CLIENT_JWT_ISSUER || claims.sub.is_nil() {
        return Err(KabiPayError::Unauthorised);
    }
    let tx = db.begin().await?;
    kabipay_payables::lock_current_identity(&tx, tenant, claims.sub).await?;
    super::loan_recovery::lock(&tx, tenant).await?;
    super::payroll_fingerprint::lock_inputs(&tx, tenant).await?;
    kabipay_payables::lock(&tx, tenant).await?;
    lock_cycle(&tx, tenant, cycle).await?;
    super::payroll_review_policy::lock(&tx, tenant).await?;
    require_current(&tx, tenant, claims.sub, permission).await?;
    super::payroll_draft::ensure_draft(
        &super::payroll_draft::cycle(&tx, tenant, cycle)
            .await?
            .status,
    )?;
    let mut draft =
        super::payroll_draft::find_with_date(&tx, tenant, cycle, entitlements.business_date())
            .await?
            .ok_or_else(|| KabiPayError::Validation("calculate payroll before reviewing".into()))?;
    if draft.revision != revision || draft.fingerprint != fingerprint {
        return Err(KabiPayError::Conflict(
            "payroll revision changed; reload the stored muster".into(),
        ));
    }
    let prior = load(&tx, tenant, cycle, revision).await?;
    let mut state = if action == "SUBMIT" {
        if prior.is_some() {
            return Err(KabiPayError::Conflict(
                "payroll revision was already submitted; reload its state".into(),
            ));
        }
        ready(&tx, tenant, entitlements, &draft, &acknowledgement).await?;
        submit(
            &tx,
            tenant,
            cycle,
            &draft,
            claims.sub,
            reason,
            acknowledgement,
        )
        .await?
    } else {
        let mut state = prior.ok_or_else(|| {
            KabiPayError::Validation("submit payroll before a review decision".into())
        })?;
        if !matches!(state.status.as_str(), "SUBMITTED" | "APPROVED_LOCKED")
            || (action == "APPROVE" && state.status != "SUBMITTED")
        {
            return Err(KabiPayError::Conflict(
                "payroll review decision changed; reload".into(),
            ));
        }
        if action == "APPROVE" {
            ready(&tx, tenant, entitlements, &draft, &acknowledgement).await?;
            if state.register_fingerprint != register_fingerprint(&draft)?
                || state.policy_revision
                    != super::payroll_review_policy::load(&tx, tenant)
                        .await?
                        .revision
            {
                return Err(KabiPayError::Conflict(
                    "submitted evidence or approval policy changed; reject and recalculate".into(),
                ));
            }
            validate_preparer(tenant, &state, claims.sub, reason).await?;
            state.approved_by = Some(claims.sub);
        }
        state.status = if action == "APPROVE" {
            "APPROVED_LOCKED"
        } else {
            "REJECTED"
        }
        .into();
        state.reason = reason.trim().into();
        let result = tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE payroll_review_state SET status=$4,approved_by=$5,reason=$6,updated_at=NOW() WHERE tenant_id=$1 AND cycle_id=$2 AND revision=$3 AND status=$7",
            [tenant.into(), cycle.into(), revision.into(), state.status.clone().into(), state.approved_by.into(), state.reason.clone().into(), if action == "APPROVE" { "SUBMITTED" } else { draft.review.as_ref().map(|r| r.status.as_str()).unwrap_or("SUBMITTED") }.into()])).await?;
        if result.rows_affected() != 1 {
            return Err(KabiPayError::Conflict(
                "payroll review changed; reload".into(),
            ));
        }
        state
    };
    event(&tx, tenant, cycle, Some(claims.sub), None, &state).await?;
    if action == "REJECT" {
        draft.revision = draft
            .revision
            .checked_add(1)
            .ok_or_else(|| KabiPayError::Validation("payroll revision limit reached".into()))?;
        draft.review = None;
        draft.register = None;
        draft.recalculation_required = true;
        draft.can_finalize = false;
        let snapshot = serde_json::to_value(&draft)
            .map_err(|_| KabiPayError::Internal("payroll draft serialization failed".into()))?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE payroll_draft_calculation SET revision=$3,snapshot=$4 WHERE tenant_id=$1 AND cycle_id=$2 AND revision=$5",
            [tenant.into(), cycle.into(), draft.revision.into(), snapshot.into(), revision.into()])).await?;
    } else {
        draft.review = Some(std::mem::take(&mut state));
    }
    tx.commit().await?;
    super::payroll_draft::find_with_date(db, tenant, cycle, entitlements.business_date())
        .await?
        .ok_or(KabiPayError::Unauthorised)
}

async fn ready(
    db: &DatabaseTransaction,
    tenant: Uuid,
    entitlements: &kabipay_common::entitlements::Entitlements,
    draft: &super::payroll_draft::PayrollDraft,
    acknowledgement: &super::payroll_draft::FinalizeAcknowledgement,
) -> KabiPayResult<()> {
    if !draft.can_finalize || draft.recalculation_required {
        return Err(KabiPayError::Validation(
            draft.finalization_block_reason.clone().unwrap_or_else(|| {
                "resolve review items and recalculate before submission or approval".into()
            }),
        ));
    }
    if super::loan_recovery::fingerprint(db, tenant, entitlements, draft).await?
        != draft.fingerprint
    {
        return Err(KabiPayError::Conflict(
            "payroll sources changed; reject if submitted, recalculate and review again".into(),
        ));
    }
    let cycle = super::payroll_draft::cycle(db, tenant, draft.cycle_id).await?;
    for employee in &draft.employees {
        if let Some(prepared) = &employee.prepared {
            super::employee_liability::verify(
                db,
                tenant,
                draft.cycle_id,
                draft.revision,
                employee.employee_id,
                prepared,
            )
            .await?;
            super::loan_recovery::validate_calculation(
                prepared,
                &cycle,
                employee.employee_id,
                draft.revision,
                entitlements.allows("LOANS"),
            )?;
        }
    }
    if draft
        .employees
        .iter()
        .filter_map(|employee| employee.prepared.as_ref())
        .any(|prepared| {
            super::canonical_components::COMPONENTS
                .iter()
                .any(|(code, _)| !prepared.calculation.components.contains_key(*code))
        })
    {
        return Err(KabiPayError::Validation("recalculate this draft to store all three canonical bonus and incentive rows before submission".into()));
    }
    let required = draft
        .employees
        .iter()
        .filter(|e| {
            e.prepared
                .as_ref()
                .is_some_and(|p| p.requires_tax_acknowledgement)
        })
        .map(|e| e.employee_id)
        .collect::<Vec<_>>();
    super::payroll_draft::validate_acknowledgement(&required, acknowledgement)
}

async fn submit(
    db: &DatabaseTransaction,
    tenant: Uuid,
    cycle: Uuid,
    draft: &super::payroll_draft::PayrollDraft,
    user: Uuid,
    reason: &str,
    acknowledgement: super::payroll_draft::FinalizeAcknowledgement,
) -> KabiPayResult<ReviewState> {
    let maker = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT calculated_by,calculated_by_principal_id FROM payroll_draft_calculation WHERE tenant_id=$1 AND cycle_id=$2 AND revision=$3", [tenant.into(), cycle.into(), draft.revision.into()])).await?.ok_or(KabiPayError::Unauthorised)?;
    let policy = super::payroll_review_policy::load(db, tenant).await?;
    let state = ReviewState {
        status: "SUBMITTED".into(),
        revision: draft.revision,
        fingerprint: draft.fingerprint.clone(),
        register_fingerprint: register_fingerprint(draft)?,
        prepared_by: maker.try_get("", "calculated_by")?,
        prepared_by_principal_id: maker.try_get("", "calculated_by_principal_id")?,
        submitted_by: user,
        approved_by: None,
        policy_revision: policy.revision,
        single_operator: policy.allow_single_operator,
        reason: reason.trim().into(),
        acknowledgement,
    };
    let ack = serde_json::to_value(&state.acknowledgement).map_err(|_| {
        KabiPayError::Internal("payroll acknowledgment serialization failed".into())
    })?;
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO payroll_review_state(tenant_id,cycle_id,revision,fingerprint,register_fingerprint,status,prepared_by,prepared_by_principal_id,submitted_by,policy_revision,single_operator,reason,acknowledgement) VALUES($1,$2,$3,$4,$5,'SUBMITTED',$6,$7,$8,$9,$10,$11,$12)",
        [tenant.into(),cycle.into(),state.revision.into(),state.fingerprint.clone().into(),state.register_fingerprint.clone().into(),state.prepared_by.into(),state.prepared_by_principal_id.into(),user.into(),state.policy_revision.into(),state.single_operator.into(),state.reason.clone().into(),ack.into()])).await?;
    Ok(state)
}
