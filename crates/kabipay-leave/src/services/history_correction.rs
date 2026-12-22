//! Reviewed employee-specific forward correction of posted probation accrual.
use super::{
    history_correction_plan::{self as plan, field, invalid, sql},
    policy_history,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use serde_json::Value;
use uuid::Uuid;

pub struct Review<'a> {
    pub employee: Uuid,
    pub leave_type: Uuid,
    pub policy_corrections: &'a [Uuid],
}

pub async fn preview(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: Review<'_>,
) -> KabiPayResult<Value> {
    let tx = db.begin().await?;
    plan::require_admin(&tx, tenant, actor).await?;
    let result = serde_json::to_value(plan::build(&tx, tenant, &input).await?)?;
    tx.rollback().await?;
    Ok(result)
}

pub async fn apply(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    request: Uuid,
    input: Review<'_>,
    reason: &str,
    reviewed: &Value,
) -> KabiPayResult<Uuid> {
    let reason = reason.trim();
    if request.is_nil() || reason.is_empty() || reason.chars().count() > 500 {
        return Err(invalid("a request ID and review reason are required"));
    }
    let tx = db.begin().await?;
    plan::require_admin(&tx, tenant, actor).await?;
    let mut requested = input.policy_corrections.to_vec();
    requested.sort_unstable();
    if reviewed["requestedPolicyCorrections"] != serde_json::json!(requested) {
        return Err(KabiPayError::Conflict(
            "policy selection differs from its reviewed command".into(),
        ));
    }
    // Serialize retries before checking the immutable command receipt.
    tx.query_one(sql(
        "SELECT id FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE",
        vec![tenant.into(), input.employee.into()],
    ))
    .await?
    .ok_or_else(|| invalid("employee requires review"))?;
    if let Some(existing)=tx.query_one(sql("SELECT actor_user_id,employee_id,leave_type_id,reason,reviewed FROM leave_history_correction WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),request.into()])).await? {
        if existing.try_get::<Uuid>("","actor_user_id")?!=actor || existing.try_get::<Uuid>("","employee_id")?!=input.employee || existing.try_get::<Uuid>("","leave_type_id")?!=input.leave_type || existing.try_get::<String>("","reason")?!=reason || existing.try_get::<Value>("","reviewed")?!=*reviewed {
            return Err(KabiPayError::Conflict("correction request was reused with different evidence".into()));
        }
        tx.commit().await?;
        return Ok(request);
    }
    let snapshot = plan::build(&tx, tenant, &input).await?;
    if serde_json::to_value(&snapshot)? != *reviewed {
        return Err(KabiPayError::Conflict(
            "historical correction evidence changed; refresh every year".into(),
        ));
    }
    let first = snapshot
        .years
        .first()
        .ok_or_else(|| invalid("historical years are missing"))?
        .year;
    let last = snapshot
        .years
        .last()
        .ok_or_else(|| invalid("historical years are missing"))?
        .year;
    tx.execute(sql("INSERT INTO leave_history_correction(id,tenant_id,employee_id,leave_type_id,case_revision_id,confirmation_revision,first_year,last_year,actor_user_id,reason,reviewed) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",vec![request.into(),tenant.into(),input.employee.into(),input.leave_type.into(),snapshot.case_id.into(),snapshot.confirmation_revision.into(),first.into(),last.into(),actor.into(),reason.into(),reviewed.clone().into()])).await?;
    for policy in &snapshot.policies {
        tx.execute(sql("INSERT INTO leave_history_correction_policy(tenant_id,correction_id,original_version_id,corrected_policy_id) VALUES($1,$2,$3,$4)",vec![tenant.into(),request.into(),policy.original.into(),policy.correction.into()])).await?;
    }
    for year in &snapshot.years {
        for period in &year.periods {
            if period.source == "POSTED" {
                policy_history::append_period_correction(
                    &tx,
                    tenant,
                    actor,
                    request,
                    input.employee,
                    input.leave_type,
                    period.start,
                    period.policy,
                    period.correction,
                    period.before,
                    period.after,
                    snapshot.confirmation_revision,
                    reason,
                )
                .await?;
            }
        }
        let reconciliation = Uuid::new_v4();
        let prior_revision: i32 = field(&year.reconciliation, "revision")?;
        let revision = prior_revision
            .checked_add(1)
            .ok_or_else(|| invalid("reconciliation revision exhausted"))?;
        tx.execute(sql("INSERT INTO probation_release_reconciliation(id,tenant_id,employee_id,case_revision_id,leave_type_id,earning_year,confirmation_revision,revision,supersedes_id,earned,expired,carried,released,expiry_mode,as_of,correction_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",vec![reconciliation.into(),tenant.into(),input.employee.into(),snapshot.case_id.into(),input.leave_type.into(),year.year.into(),snapshot.confirmation_revision.into(),revision.into(),field::<Uuid>(&year.reconciliation,"id")?.into(),year.earned.into(),year.expired.into(),year.carried.into(),year.released.into(),year.expiry_mode.clone().into(),year.as_of.into(),request.into()])).await?;
        if let Some(close) = &year.close {
            let revision = field::<i32>(close, "revision")?
                .checked_add(1)
                .ok_or_else(|| invalid("close revision exhausted"))?;
            tx.execute(sql("INSERT INTO leave_accrual_year_close_evidence(id,tenant_id,employee_id,leave_type_id,earning_year,policy_version_id,corrected_policy_id,revision,supersedes_id,opening_carry,used,reserved,encashed,reviewed_by,review_reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",vec![Uuid::new_v4().into(),tenant.into(),input.employee.into(),input.leave_type.into(),year.year.into(),year.policy.into(),year.correction.into(),revision.into(),field::<Uuid>(close,"id")?.into(),year.incoming_carry.into(),field::<rust_decimal::Decimal>(close,"used")?.into(),field::<rust_decimal::Decimal>(close,"reserved")?.into(),field::<rust_decimal::Decimal>(close,"encashed")?.into(),actor.into(),reason.into()])).await?;
            let previous=tx.query_one(sql("SELECT automated_days FROM leave_carry_transfer WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND source_year=$4 FOR UPDATE",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.year.into()])).await?.ok_or_else(||invalid("existing carry attribution requires review"))?.try_get::<rust_decimal::Decimal>("","automated_days")?;
            tx.execute(sql("UPDATE leave_carry_transfer SET automated_days=$5,updated_at=NOW() WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND source_year=$4",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.year.into(),year.released.into()])).await?;
            tx.execute(sql("INSERT INTO leave_carry_transfer_event(id,tenant_id,employee_id,leave_type_id,source_year,delta,target_days,baseline_days,correction_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",vec![Uuid::new_v4().into(),tenant.into(),input.employee.into(),input.leave_type.into(),year.year.into(),(year.released-previous).into(),year.carried.into(),(year.carried-year.released).into(),request.into()])).await?;
        }
        let balance: Uuid = field(&year.before_balance, "id")?;
        tx.execute(sql("UPDATE leave_balance SET entitled_days=$3,carried_forward_days=$4,balance_days=$5,updated_at=NOW() WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),balance.into(),field::<rust_decimal::Decimal>(&year.after_balance,"entitled_days")?.into(),field::<rust_decimal::Decimal>(&year.after_balance,"carried_forward_days")?.into(),field::<rust_decimal::Decimal>(&year.after_balance,"balance_days")?.into()])).await?;
        tx.execute(sql("INSERT INTO leave_history_balance_movement(id,tenant_id,correction_id,employee_id,leave_type_id,balance_id,earning_year,reconciliation_id,entitlement_delta,carry_delta,before_state,after_state) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",vec![Uuid::new_v4().into(),tenant.into(),request.into(),input.employee.into(),input.leave_type.into(),balance.into(),year.year.into(),reconciliation.into(),year.entitlement_delta.into(),year.carry_delta.into(),year.before_balance.clone().into(),year.after_balance.clone().into()])).await?;
    }
    tx.commit().await?;
    Ok(request)
}
