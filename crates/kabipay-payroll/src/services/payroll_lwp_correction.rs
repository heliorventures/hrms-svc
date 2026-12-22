//! Frozen original salary remains intact; late approved LWP produces a signed source once.
use super::{
    automatic_payroll::PreparedEmployeePayroll,
    payroll_liability_model::ReviewedAdjustment,
    payroll_rules::{amount, money},
};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Action, Owner, OwnerKind, PayableAuthority, Selection};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub revision: i32,
    pub effective_from: chrono::NaiveDate,
    pub protected_salary_minor: i64,
    pub recovery_basis_points: i32,
    pub recovery_order: String,
    pub cutoff_days: i32,
    pub policy_reference: String,
    pub legal_reference: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyState {
    pub effective: Option<Policy>,
    pub latest_revision: i32,
    pub scheduled: Vec<Policy>,
}

/// Read the effective policy and concurrency metadata from one database snapshot.
pub async fn policy_state(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    date: chrono::NaiveDate,
) -> KabiPayResult<PolicyState> {
    let row = db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT jsonb_build_object('effective',(SELECT to_jsonb(p)-'tenant_id'-'actor_id'-'created_at' FROM payroll_liability_policy p WHERE p.tenant_id=$1 AND p.effective_from<=$2 ORDER BY p.effective_from DESC,p.revision DESC LIMIT 1),'latestRevision',(SELECT COALESCE(MAX(p.revision),0)::integer FROM payroll_liability_policy p WHERE p.tenant_id=$1),'scheduled',(SELECT COALESCE(jsonb_agg(s.snapshot ORDER BY s.effective_from,s.revision),'[]'::jsonb) FROM (SELECT p.effective_from,p.revision,to_jsonb(p)-'tenant_id'-'actor_id'-'created_at' AS snapshot FROM payroll_liability_policy p WHERE p.tenant_id=$1 AND p.effective_from>$2 ORDER BY p.effective_from,p.revision LIMIT 1001) s)) AS snapshot",
        [tenant.into(), date.into()],
    )).await?.ok_or_else(|| KabiPayError::Internal("liability policy state unavailable".into()))?;
    let state: PolicyState = serde_json::from_value(row.try_get("", "snapshot")?)
        .map_err(|_| KabiPayError::Internal("liability policy state invalid".into()))?;
    if state.scheduled.len() > 1000 {
        return Err(KabiPayError::Validation(
            "scheduled policy limit exceeded; reconcile policy history".into(),
        ));
    }
    Ok(state)
}
pub async fn policy(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    date: chrono::NaiveDate,
) -> KabiPayResult<Option<Policy>> {
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(p)-'tenant_id'-'actor_id'-'created_at' AS snapshot FROM payroll_liability_policy p WHERE tenant_id=$1 AND effective_from<=$2 ORDER BY effective_from DESC,revision DESC LIMIT 1",[tenant.into(),date.into()])).await?;
    row.map(|r| {
        serde_json::from_value(r.try_get("", "snapshot")?)
            .map_err(|_| KabiPayError::Internal("liability policy invalid".into()))
    })
    .transpose()
}
pub async fn save_policy(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    input: Policy,
    expected: i32,
) -> KabiPayResult<Policy> {
    if authority.action() != Action::PayrollConfigure {
        return Err(KabiPayError::Unauthorised);
    }
    authority.revalidate(tx).await?;
    kabipay_payables::lock(tx, authority.tenant()).await?;
    for text in [
        &input.policy_reference,
        &input.legal_reference,
        &input.reason,
    ] {
        if !(5..=2000).contains(&text.trim().len()) {
            return Err(KabiPayError::Validation(
                "record policy, legal assessment and reason references".into(),
            ));
        }
    }
    if input.protected_salary_minor < 0
        || input.protected_salary_minor > 100_000_000_000_000
        || !(0..=10000).contains(&input.recovery_basis_points)
        || !(0..=3660).contains(&input.cutoff_days)
        || !matches!(
            input.recovery_order.as_str(),
            "LWP_THEN_LOANS" | "LOANS_THEN_LWP"
        )
    {
        return Err(KabiPayError::Validation(
            "invalid reviewed recovery capacity, cutoff or order".into(),
        ));
    }
    let current=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT COALESCE(MAX(revision),0)::integer AS revision FROM payroll_liability_policy WHERE tenant_id=$1",[authority.tenant().into()])).await?.ok_or(KabiPayError::Unauthorised)?.try_get::<i32>("","revision")?;
    if current != expected
        || input.revision
            != current
                .checked_add(1)
                .ok_or_else(|| KabiPayError::Validation("policy revision exhausted".into()))?
    {
        return Err(KabiPayError::Conflict(
            "liability policy changed; reload".into(),
        ));
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO payroll_liability_policy(tenant_id,revision,effective_from,protected_salary_minor,recovery_basis_points,recovery_order,cutoff_days,policy_reference,legal_reference,reason,actor_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",[authority.tenant().into(),input.revision.into(),input.effective_from.into(),input.protected_salary_minor.into(),input.recovery_basis_points.into(),input.recovery_order.clone().into(),input.cutoff_days.into(),input.policy_reference.clone().into(),input.legal_reference.clone().into(),input.reason.clone().into(),authority.require_local_user()?.into()])).await?;
    Ok(input)
}
pub async fn preview(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    payslip: Uuid,
    date: chrono::NaiveDate,
) -> KabiPayResult<serde_json::Value> {
    kabipay_payables::lock_authority(tx, tenant).await?;
    super::loan_recovery::lock(tx, tenant).await?;
    super::payroll_fingerprint::lock_inputs(tx, tenant).await?;
    kabipay_payables::lock(tx, tenant).await?;
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT p.employee_id,c.year,c.month,s.statement FROM payslip p JOIN payroll_cycle c ON c.tenant_id=p.tenant_id AND c.id=p.payroll_cycle_id JOIN payslip_statement s ON s.tenant_id=p.tenant_id AND s.payslip_id=p.id WHERE p.tenant_id=$1 AND p.id=$2 AND c.status IN ('PROCESSED','LOCKED')",[tenant.into(),payslip.into()])).await?.ok_or_else(||KabiPayError::Validation("finalized original payslip evidence is required".into()))?;
    let employee: Uuid = row.try_get("", "employee_id")?;
    let year: i32 = row.try_get("", "year")?;
    let month: i32 = row.try_get("", "month")?;
    let statement: serde_json::Value = row.try_get("", "statement")?;
    let original_days = amount(
        statement["dated_lwp"]["days"].as_str(),
        "original dated LWP",
    )?;
    if statement["dated_lwp"]["days"].as_str().is_none() {
        return Err(KabiPayError::Validation("original payslip has no frozen dated LWP evidence; reviewed historical reconciliation is required".into()));
    }
    let current = super::imported_lwp::review(tx, tenant, employee, year, month, false).await?;
    let current_days = amount(current["days"].as_str(), "current dated LWP")?;
    let basis = amount(statement["lwp_basis_amount"].as_str(), "frozen LWP basis")?;
    let divisor = amount(statement["lwp_divisor"].as_str(), "frozen LWP divisor")?;
    if divisor <= rust_decimal::Decimal::ZERO {
        return Err(KabiPayError::Validation(
            "original LWP divisor is unresolved".into(),
        ));
    }
    let gross_delta =
        kabipay_payables::signed_minor(money((original_days - current_days) * basis / divisor))?;
    let prior=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT COALESCE(SUM(gross_signed_minor),0)::bigint AS gross FROM payroll_lwp_adjustment WHERE tenant_id=$1 AND original_payslip_id=$2",[tenant.into(),payslip.into()])).await?.ok_or(KabiPayError::Unauthorised)?.try_get::<i64>("","gross")?;
    let remaining = gross_delta
        .checked_sub(prior)
        .ok_or_else(|| KabiPayError::Validation("LWP correction overflow".into()))?;
    let policy = policy(tx, tenant, date).await?.ok_or_else(|| {
        KabiPayError::Validation("publish an effective evidenced late LWP recovery policy".into())
    })?;
    let (_, period_end) = kabipay_tax::domain::tax_year::month_bounds(year, month as u32)?;
    if date < period_end || (date - period_end).num_days() > i64::from(policy.cutoff_days) {
        return Err(KabiPayError::Validation(
            "late LWP is outside the reviewed correction cutoff".into(),
        ));
    }
    let value = serde_json::json!({"employee_id":employee,"original_payslip_id":payslip,"original":statement,"current_dated_lwp":current,"gross_signed_minor":remaining,"prior_approved_gross_minor":prior,"policy":policy});
    let hash = kabipay_loans::command_hash(&value)
        .map_err(|_| KabiPayError::Internal("LWP evidence hash failed".into()))?;
    Ok(serde_json::json!({"source_version":hash,"evidence":value}))
}

pub async fn propose(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    payslip: Uuid,
    date: chrono::NaiveDate,
    source_version: &str,
    assessment: serde_json::Value,
    reason: &str,
) -> KabiPayResult<Uuid> {
    if authority.action() != Action::PayrollPrepare {
        return Err(KabiPayError::Unauthorised);
    }
    kabipay_payables::lock_current_identity(tx, authority.tenant(), authority.require_local_user()?).await?;
    super::loan_recovery::lock(tx, authority.tenant()).await?;
    super::payroll_fingerprint::lock_inputs(tx, authority.tenant()).await?;
    authority.revalidate(tx).await?;
    kabipay_payables::lock(tx, authority.tenant()).await?;
    if !(5..=2000).contains(&reason.trim().len()) || !assessment.is_object() {
        return Err(KabiPayError::Validation(
            "record the signed correction assessment and reason".into(),
        ));
    }
    let current = preview(tx, authority.tenant(), payslip, date).await?;
    if current["source_version"] != source_version {
        return Err(KabiPayError::Conflict(
            "late LWP source changed; reload".into(),
        ));
    }
    let id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO payroll_lwp_proposal(tenant_id,id,original_payslip_id,source_version,assessment,reason,created_by) VALUES($1,$2,$3,$4,$5,$6,$7)",[authority.tenant().into(),id.into(),payslip.into(),source_version.into(),assessment.into(),reason.trim().into(),authority.require_local_user()?.into()])).await?;
    super::lwp_proposal_review::supersede_stale(tx,authority,payslip,id,source_version).await?;
    Ok(id)
}

pub async fn approve(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    proposal: Uuid,
    date: chrono::NaiveDate,
) -> KabiPayResult<Uuid> {
    if authority.action() != Action::PayrollReview {
        return Err(KabiPayError::Unauthorised);
    }
    kabipay_payables::lock_current_identity(tx, authority.tenant(), authority.require_local_user()?).await?;
    super::loan_recovery::lock(tx, authority.tenant()).await?;
    super::payroll_fingerprint::lock_inputs(tx, authority.tenant()).await?;
    authority.revalidate(tx).await?;
    kabipay_payables::lock(tx, authority.tenant()).await?;
    let source = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT * FROM payroll_lwp_proposal WHERE tenant_id=$1 AND id=$2",
            [authority.tenant().into(), proposal.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Validation("stored LWP maker proposal is required".into()))?;
    let maker: Uuid = source.try_get("", "created_by")?;
    if tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT proposal_id FROM payroll_lwp_proposal_resolution WHERE tenant_id=$1 AND proposal_id=$2",[authority.tenant().into(),proposal.into()])).await?.is_some() {
        return Err(KabiPayError::Conflict("correction was rejected or superseded; review the current source proposal".into()));
    }
    let payslip: Uuid = source.try_get("", "original_payslip_id")?;
    let source_version: String = source.try_get("", "source_version")?;
    let assessment: serde_json::Value = source.try_get("", "assessment")?;
    let reason: String = source.try_get("", "reason")?;
    if maker == authority.require_local_user()? || maker.is_nil() {
        return Err(KabiPayError::Forbidden(
            "late LWP requires an independent currently authorized reviewer".into(),
        ));
    }
    authority.revalidate(tx).await?;
    kabipay_payables::lock(tx, authority.tenant()).await?;
    if !(5..=2000).contains(&reason.trim().len())
        || assessment["assessment_reference"]
            .as_str()
            .is_none_or(|v| v.trim().len() < 5)
    {
        return Err(KabiPayError::Validation(
            "record the reviewed tax and statutory assessment and reason".into(),
        ));
    }
    // Maker identity must be a current preparer; caller cannot nominate an arbitrary identity.
    if kabipay_common::important_email::current_email_permission_scope(
        tx,
        authority.tenant(),
        maker,
        "payroll:prepare",
    )
    .await?
        != Some(kabipay_common::context::ScopeType::All)
    {
        return Err(KabiPayError::Forbidden(
            "correction preparer no longer has current ALL payroll preparation authority".into(),
        ));
    }
    let snapshot = preview(tx, authority.tenant(), payslip, date).await?;
    if snapshot["source_version"] != source_version {
        return Err(KabiPayError::Conflict(
            "late LWP sources changed; review the new signed difference".into(),
        ));
    }
    let gross = snapshot["evidence"]["gross_signed_minor"]
        .as_i64()
        .filter(|v| *v != 0)
        .ok_or_else(|| {
            KabiPayError::Validation("no unreviewed signed LWP difference remains".into())
        })?;
    let assessed_gross = assessment["gross_signed_minor"].as_i64();
    let net = assessment["net_signed_minor"].as_i64();
    let statutory = assessment["employee_statutory_signed_minor"].as_i64();
    let tds = assessment["tds_signed_minor"].as_i64();
    if assessed_gross != Some(gross)
        || gross
            .checked_sub(statutory.ok_or_else(|| {
                KabiPayError::Validation("explicit statutory assessment is required".into())
            })?)
            .and_then(|v| v.checked_sub(tds.unwrap_or(i64::MIN)))
            != net
        || tds.is_none()
        || net == Some(0)
    {
        return Err(KabiPayError::Validation(
            "gross, statutory, withholding and net signed correction assessment must reconcile"
                .into(),
        ));
    }
    // Non-zero statutory/withholding corrections require their dedicated statutory revision workflow.
    if statutory != Some(0)
        || tds != Some(0)
        || assessment["settlement_basis"] != "REVIEWED_NET_ONLY"
    {
        return Err(KabiPayError::Validation("nonzero tax or contribution correction needs a reviewed statutory revision before salary allocation; no blanket exemption is applied".into()));
    }
    let employee: Uuid = serde_json::from_value(snapshot["evidence"]["employee_id"].clone())
        .map_err(|_| KabiPayError::Internal("LWP employee invalid".into()))?;
    let policy_revision = snapshot["evidence"]["policy"]["revision"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .ok_or(KabiPayError::Unauthorised)?;
    let id = Uuid::new_v4();
    let evidence = serde_json::json!({"review":snapshot,"assessment":assessment});
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO payroll_lwp_adjustment(id,tenant_id,employee_id,original_payslip_id,source_version,policy_revision,gross_signed_minor,net_signed_minor,assessment,reason,created_by,reviewed_by,proposal_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",[id.into(),authority.tenant().into(),employee.into(),payslip.into(),source_version.into(),policy_revision.into(),gross.into(),net.into(),evidence.into(),reason.trim().into(),maker.into(),authority.require_local_user()?.into(),proposal.into()])).await?;
    Ok(id)
}

pub async fn allocate(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    cycle: &kabipay_db_entities::tenant::d0012_payroll::payroll_cycle::Model,
    revision: i32,
    employee: Uuid,
    prepared: &mut PreparedEmployeePayroll,
    after_loans: bool,
) -> KabiPayResult<()> {
    let date = cycle.payment_date.ok_or_else(|| {
        KabiPayError::Validation(
            "set an explicit salary payment date before source allocation".into(),
        )
    })?;
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id,net_signed_minor FROM payroll_lwp_adjustment WHERE tenant_id=$1 AND employee_id=$2 ORDER BY (net_signed_minor>0) DESC,created_at,id LIMIT 2001",[authority.tenant().into(),employee.into()])).await?;
    if rows.is_empty() {
        return Ok(());
    }
    if rows.len() > 2000 {
        return Err(KabiPayError::Validation(
            "LWP source limit exceeded; no truncated recovery is allowed".into(),
        ));
    }
    let policy = policy(tx, authority.tenant(), date).await?.ok_or_else(|| {
        KabiPayError::Validation("effective signed correction recovery policy is required".into())
    })?;
    let process_recovery = after_loans == (policy.recovery_order == "LOANS_THEN_LWP");
    let mut recovery_budget: Option<i64> = None;
    for row in rows {
        let id: Uuid = row.try_get("", "id")?;
        let signed: i64 = row.try_get("", "net_signed_minor")?;
        if signed < 0 && !process_recovery || signed > 0 && after_loans {
            continue;
        }
        let source = kabipay_payables::salary::register_lwp(tx, authority, id).await?;
        let remaining =
            kabipay_payables::remaining(tx, authority.tenant(), employee, source.id).await?;
        if remaining == 0 {
            continue;
        }
        if kabipay_payables::available(tx, authority.tenant(), employee, source.id).await?
            != remaining
        {
            return Err(KabiPayError::Conflict(
                "signed LWP source is reserved by another settlement route".into(),
            ));
        }
        let amount_minor = if signed > 0 {
            remaining
        } else {
            let budget = if let Some(budget) = recovery_budget {
                budget
            } else {
                super::payroll_liability_math::recovery(
                    i64::MAX,
                    kabipay_payables::minor(salary_capacity(prepared)?)?,
                    policy.protected_salary_minor,
                    policy.recovery_basis_points as u32,
                )
                .map_err(|_| KabiPayError::Validation("LWP capacity calculation invalid".into()))?
            };
            let selected = remaining.min(budget);
            recovery_budget = Some(budget - selected);
            selected
        };
        if amount_minor == 0 {
            continue;
        }
        let owner = Owner {
            kind: OwnerKind::PayrollDraft,
            id: cycle.id,
            revision,
        };
        let reservations = kabipay_payables::reserve(
            tx,
            authority,
            &owner,
            &[Selection {
                liability_id: source.id,
                employee_id: employee,
                source_version: source.source_version,
                amount_minor,
            }],
            &format!("payroll:{}:{revision}:{id}:lwp", cycle.id),
        )
        .await?;
        let snapshot = prepared
            .payables
            .as_mut()
            .ok_or_else(|| KabiPayError::Internal("salary source snapshot missing".into()))?;
        let signed_minor = if signed > 0 {
            snapshot.lwp_refund_minor = snapshot
                .lwp_refund_minor
                .checked_add(amount_minor)
                .ok_or_else(|| KabiPayError::Validation("LWP refund total overflow".into()))?;
            amount_minor
        } else {
            snapshot.lwp_recovery_minor = snapshot
                .lwp_recovery_minor
                .checked_add(amount_minor)
                .ok_or_else(|| KabiPayError::Validation("LWP recovery total overflow".into()))?;
            -amount_minor
        };
        snapshot.adjustments.push(ReviewedAdjustment {
            adjustment_id: id,
            reservation: reservations
                .into_iter()
                .next()
                .ok_or(KabiPayError::Unauthorised)?,
            signed_minor,
            evidence: source.evidence,
        });
        super::employee_liability::refresh(prepared)?;
    }
    Ok(())
}
fn salary_capacity(p: &PreparedEmployeePayroll) -> KabiPayResult<rust_decimal::Decimal> {
    super::employee_liability::salary_capacity(&p.calculation, p.payables.as_ref())
}
