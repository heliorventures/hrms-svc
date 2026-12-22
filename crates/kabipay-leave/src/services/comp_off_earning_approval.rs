//! HR earning decisions bind a reviewed source to freshly collected attendance.
use super::{comp_off, comp_off_automatic as automatic};
use chrono::{NaiveDate, Utc};
use kabipay_common::{tenant_business_clock::TenantBusinessClock, KabiPayError, KabiPayResult};
use sea_orm::{
    AccessMode, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend,
    IsolationLevel, Statement, TransactionTrait,
};
use serde_json::Value;
use uuid::Uuid;

pub struct EarningDecision<'a> {
    pub source_id: Uuid,
    pub actor: Uuid,
    pub expected_version: i64,
    pub expected_snapshot: &'a Value,
    pub approve: bool,
    pub reason: &'a str,
}

pub struct CalendarReviewClosure<'a> {
    pub source_id: Uuid,
    pub actor: Uuid,
    pub expected_version: i64,
    pub expected_snapshot: &'a Value,
    pub reason: &'a str,
}

pub async fn close_calendar_review(
    db: &DatabaseConnection,
    tenant: Uuid,
    clock: TenantBusinessClock,
    input: CalendarReviewClosure<'_>,
) -> KabiPayResult<()> {
    let reason = input.reason.trim();
    if reason.is_empty() || reason.chars().count() > 2000 {
        return Err(KabiPayError::Validation("review reason must contain 1 to 2000 characters".into()));
    }
    let tx = db.begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadWrite)).await?;
    kabipay_payables::lock_current_identity(&tx, tenant, input.actor).await?;
    super::history_correction_plan::require_admin(&tx, tenant, input.actor).await?;
    let initial = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT employee_id FROM comp_off_auto_source WHERE tenant_id=$1 AND id=$2",
        [tenant.into(), input.source_id.into()])).await?.ok_or_else(stale)?;
    let employee: Uuid = initial.try_get("", "employee_id")?;
    comp_off::lock_employee(&tx, tenant, employee).await?;
    let row = source(&tx, tenant, input.source_id).await?;
    let date: NaiveDate = row.try_get("", "worked_date")?;
    let snapshot: Value = row.try_get("", "snapshot")?;
    let rejected: Option<Value> = row.try_get("", "rejected_snapshot")?;
    let version: i64 = row.try_get("", "version")?;
    let status: String = row.try_get("", "status")?;
    let pre_calendar = snapshot.get("calendarDay").and_then(|day| day.get("activated")) == Some(&Value::Bool(false));
    let previously_closed = rejected.as_ref().and_then(|value| value.get("calendarReviewClosed")) == Some(&Value::Bool(true));
    if status != "HR_REVIEW" || version != input.expected_version || snapshot != *input.expected_snapshot || !(pre_calendar || previously_closed) {
        return Err(stale());
    }
    let credit = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT EXISTS(SELECT 1 FROM comp_off_credit WHERE tenant_id=$1 AND auto_source_id=$2) AS present",
        [tenant.into(), input.source_id.into()])).await?.ok_or_else(stale)?;
    if credit.try_get::<bool>("", "present")? {
        return Err(stale());
    }
    let evidence = kabipay_attendance::comp_off_evidence::read_evidence(&tx, tenant, employee, date, clock, Utc::now()).await?;
    automatic::reconcile_evidence_in_transaction(&tx, tenant, employee, date, clock.now_date(), clock,
        evidence.half_units, evidence.review_required, evidence.snapshot).await?;
    let refreshed = source(&tx, tenant, input.source_id).await?;
    let fresh_snapshot: Value = refreshed.try_get("", "snapshot")?;
    if refreshed.try_get::<i64>("", "version")? != version || fresh_snapshot != snapshot ||
        refreshed.try_get::<String>("", "status")? != "HR_REVIEW" ||
        fresh_snapshot.get("calendarDay").and_then(|day| day.get("activated")).and_then(Value::as_bool).is_none() {
        return Err(stale());
    }
    let mut closed_snapshot = fresh_snapshot.clone();
    closed_snapshot["calendarReviewClosed"] = Value::Bool(true);
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE comp_off_auto_source SET rejected_snapshot=$3,status='REJECTED',pending_units=0,detail=$4,version=version+1,updated_at=NOW() WHERE tenant_id=$1 AND id=$2",
        [tenant.into(),input.source_id.into(),closed_snapshot.into(),automatic::CLOSED_CALENDAR_REVIEW.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO comp_off_auto_event(id,source_id,tenant_id,employee_id,worked_date,snapshot,delta_units,status,detail,actor_user_id,review_reason) VALUES($1,$2,$3,$4,$5,$6,0,'REJECTED',$7,$8,$9)",
        [Uuid::new_v4().into(),input.source_id.into(),tenant.into(),employee.into(),date.into(),fresh_snapshot.into(),automatic::CLOSED_CALENDAR_REVIEW.into(),input.actor.into(),reason.to_owned().into()])).await?;
    tx.commit().await?;
    Ok(())
}

fn stale() -> KabiPayError {
    KabiPayError::Conflict(
        "earning evidence or decision changed; refresh the review before retrying".into(),
    )
}

async fn source(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    id: Uuid,
) -> KabiPayResult<sea_orm::QueryResult> {
    tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT employee_id,worked_date,status,version,snapshot,pending_units,rejected_snapshot FROM comp_off_auto_source WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
        [tenant.into(),id.into()])).await?.ok_or_else(stale)
}

pub async fn decide(
    db: &DatabaseConnection,
    tenant: Uuid,
    clock: TenantBusinessClock,
    input: EarningDecision<'_>,
) -> KabiPayResult<()> {
    let reason = input.reason.trim();
    if reason.is_empty() || reason.chars().count() > 2000 {
        return Err(KabiPayError::Validation(
            "earning decision reason must contain 1 to 2000 characters".into(),
        ));
    }
    let tx = db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadWrite),
        )
        .await?;
    // Account/RBAC locks precede subject locks, so an authority change committed
    // while this decision waits cannot be authorized by stale request claims.
    kabipay_payables::lock_current_identity(&tx, tenant, input.actor).await?;
    super::history_correction_plan::require_admin(&tx, tenant, input.actor).await?;
    let initial = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT employee_id FROM comp_off_auto_source WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), input.source_id.into()],
        ))
        .await?
        .ok_or_else(stale)?;
    let employee: Uuid = initial.try_get("", "employee_id")?;
    comp_off::lock_employee(&tx, tenant, employee).await?;
    let subject = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT user_id,status FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted",
            [tenant.into(), employee.into()],
        ))
        .await?
        .ok_or_else(stale)?;
    let user: Option<Uuid> = subject.try_get("", "user_id")?;
    let status: String = subject.try_get("", "status")?;
    if user == Some(input.actor) || !kabipay_common::context::is_active_employment_status(&status) {
        return Err(KabiPayError::Forbidden(
            "earning approval requires another active employee".into(),
        ));
    }
    let row = source(&tx, tenant, input.source_id).await?;
    let date: NaiveDate = row.try_get("", "worked_date")?;
    let evidence = kabipay_attendance::comp_off_evidence::read_evidence(
        &tx,
        tenant,
        employee,
        date,
        clock,
        Utc::now(),
    )
    .await?;
    automatic::reconcile_evidence_in_transaction(
        &tx,
        tenant,
        employee,
        date,
        clock.now_date(),
        clock,
        evidence.half_units,
        evidence.review_required,
        evidence.snapshot.clone(),
    )
    .await?;
    let fresh = source(&tx, tenant, input.source_id).await?;
    let version: i64 = fresh.try_get("", "version")?;
    let snapshot: Value = fresh.try_get("", "snapshot")?;
    let status: String = fresh.try_get("", "status")?;
    if version != input.expected_version
        || snapshot != *input.expected_snapshot
        || status != "PENDING_APPROVAL"
    {
        // Keep refreshed evidence visible, while refusing the stale decision.
        tx.commit().await?;
        return Err(stale());
    }
    if input.approve {
        automatic::reconcile_reviewed_evidence(
            &tx,
            tenant,
            employee,
            date,
            clock.now_date(),
            clock,
            evidence.half_units,
            evidence.review_required,
            evidence.snapshot,
            Some((input.actor, reason)),
        )
        .await?;
        let applied = source(&tx, tenant, input.source_id).await?;
        if applied.try_get::<String>("", "status")? != "APPLIED" {
            return Err(stale());
        }
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE comp_off_auto_source SET accepted_snapshot=snapshot WHERE tenant_id=$1 AND id=$2", [tenant.into(),input.source_id.into()])).await?;
    } else {
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE comp_off_auto_source SET rejected_snapshot=snapshot,status='REJECTED',pending_units=0,detail='earning rejected for this evidence',version=version+1,updated_at=NOW() WHERE tenant_id=$1 AND id=$2", [tenant.into(),input.source_id.into()])).await?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO comp_off_auto_event(id,source_id,tenant_id,employee_id,worked_date,snapshot,delta_units,status,detail,actor_user_id,review_reason) VALUES($1,$2,$3,$4,$5,$6,0,'REJECTED','earning rejected for this evidence',$7,$8)",
            [Uuid::new_v4().into(),input.source_id.into(),tenant.into(),employee.into(),date.into(),snapshot.into(),input.actor.into(),reason.to_owned().into()])).await?;
    }
    tx.commit().await?;
    Ok(())
}
