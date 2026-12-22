//! Tenant-scoped, idempotent review of operational day summaries.
use super::day_transition::{transition_target, DaySummary};
use super::leave_service::{lock_leave_balance, LeaveBalanceKey};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::d0011_leave::leave_balance;
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseConnection, DbBackend, Set, Statement,
    TransactionTrait,
};
use serde_json::{json, Value};
use uuid::Uuid;

fn statement(sql: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

fn summary(balance: &leave_balance::Model) -> DaySummary {
    DaySummary {
        entitled: balance.entitled_days,
        carried: balance.carried_forward_days,
        used: balance.used_days,
        pending: balance.pending_days,
        encashed: balance.encashed_days,
        available: balance.balance_days,
    }
}

pub async fn preview<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    balance: Option<&leave_balance::Model>,
) -> KabiPayResult<Value> {
    let Some(balance) = balance else {
        return Ok(json!({"status":"NEW", "version":1}));
    };
    let active = db
        .query_one(statement(
            "SELECT id FROM leave_day_transition WHERE tenant_id=$1 AND balance_id=$2",
            vec![tenant.into(), balance.id.into()],
        ))
        .await?;
    if active.is_some() {
        return Ok(json!({"status":"ACTIVE", "version":1}));
    }
    let before = summary(balance);
    let mut result = json!({"status":"REVIEW", "version":1, "balanceId":balance.id, "updatedAt":balance.updated_at, "before":before});
    match transition_target(&before) {
        Ok(after) => {
            result["after"] = json!(after);
            result["delta"] = json!((after.available - before.available).to_string());
        }
        Err(error) => {
            result["status"] = json!("BLOCKED");
            result["reason"] = json!(error.to_string());
        }
    }
    // Historical source evidence remains exact. Carry attribution and already
    // posted periods must be reconciled before normalising the summary.
    let historical = db.query_one(statement(
        "SELECT EXISTS(SELECT 1 FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4 AND mod(baseline_prior_carry,0.5)<>0) OR EXISTS(SELECT 1 FROM leave_carry_transfer WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND source_year=$4-1 AND mod(automated_days,0.5)<>0) OR EXISTS(SELECT 1 FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND EXTRACT(YEAR FROM p.period_start)=$4 AND p.source='POSTED' AND mod(p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0),0.5)<>0) AS unresolved",
        vec![tenant.into(),balance.employee_id.into(),balance.leave_type_id.into(),balance.year.into()])).await?;
    if historical
        .map(|row| row.try_get::<bool>("", "unresolved"))
        .transpose()?
        .unwrap_or(false)
    {
        result["status"] = json!("BLOCKED");
        result["reason"] = json!("Reconcile historical posted credits and carry attribution before activating half-day summaries");
    }
    Ok(result)
}

pub async fn activate(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    employee: Uuid,
    leave_type: Uuid,
    year: i32,
    request: Uuid,
    reason: &str,
    reviewed: &Value,
) -> KabiPayResult<()> {
    let key = LeaveBalanceKey {
        tenant_id: tenant,
        employee_id: employee,
        leave_type_id: leave_type,
        year,
    };
    if reason.trim().is_empty() || reason.chars().count() > 500 {
        return Err(KabiPayError::Validation(
            "A review reason of at most 500 characters is required".into(),
        ));
    }
    let txn = db.begin().await?;
    // Match the accrual lock order so a cutover cannot race a confirmation post.
    txn.query_one(statement(
        "SELECT id FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE",
        vec![tenant.into(), key.employee_id.into()],
    ))
    .await?
    .ok_or_else(|| KabiPayError::Validation("Employee is unavailable for day transition".into()))?;
    if let Some(receipt) = txn.query_one(statement("SELECT actor_id,reason,reviewed_snapshot FROM leave_day_transition WHERE tenant_id=$1 AND request_id=$2", vec![tenant.into(),request.into()])).await? {
        if receipt.try_get::<Uuid>("","actor_id")? != actor || receipt.try_get::<String>("","reason")? != reason.trim()
            || receipt.try_get::<Value>("","reviewed_snapshot")? != *reviewed {
            return Err(KabiPayError::Conflict("Day transition request ID was already used for another review".into()));
        }
        txn.commit().await?;
        return Ok(());
    }
    let balance = lock_leave_balance(&txn, key)
        .await?
        .ok_or_else(|| KabiPayError::Validation("Existing balance is required".into()))?;
    let current = preview(&txn, tenant, Some(&balance)).await?;
    if current != *reviewed {
        return Err(KabiPayError::Conflict(
            "Day summary or historical sources changed; refresh the preview".into(),
        ));
    }
    if current["status"] != "REVIEW" {
        return Err(KabiPayError::Validation(
            "Day transition is blocked or already active; review its reason".into(),
        ));
    }
    let before = summary(&balance);
    let after = transition_target(&before)?;
    txn.execute(statement("INSERT INTO leave_day_transition(id,tenant_id,balance_id,employee_id,leave_type_id,year,request_id,actor_id,reason,before_snapshot,after_snapshot,reviewed_snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        vec![Uuid::new_v4().into(),tenant.into(),balance.id.into(),balance.employee_id.into(),balance.leave_type_id.into(),balance.year.into(),request.into(),actor.into(),reason.trim().into(),json!(before).into(),json!(after).into(),reviewed.clone().into()])).await?;
    let mut update: leave_balance::ActiveModel = balance.into();
    update.entitled_days = Set(after.entitled);
    update.carried_forward_days = Set(after.carried);
    update.balance_days = Set(after.available);
    update.updated_at = Set(chrono::Utc::now());
    update.update(&txn).await?;
    txn.commit().await?;
    Ok(())
}
