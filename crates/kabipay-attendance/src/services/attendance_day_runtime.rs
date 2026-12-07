//! Attendance-only expiry and transaction locking; never manufacture a checkout.
use chrono::{DateTime, NaiveDate, Utc};
use kabipay_common::{tenant_business_clock::TenantBusinessClock, KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::d0010_time_shift_roster::attendance;
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, EntityTrait, QueryFilter, Statement, TransactionTrait};
use uuid::Uuid;
use super::{attendance_day::{self, AttendanceDayWindow}, attendance_regularization_service::lock_employee_dates};

pub(crate) fn derive_expiry(
    row: &mut attendance::Model, window: &AttendanceDayWindow, now: DateTime<Utc>,
) -> bool {
    if row.work_date != window.work_date || now < window.ends_at
        || row.status.as_deref() != Some("OPEN")
        || row.check_out_at.is_some() || row.check_out_time.is_some()
    { return false; }
    row.status = Some("INCOMPLETE".into());
    row.regularization_status = Some("MISSED_PUNCH_OUT".into());
    true
}

/// Project effective status without changing revision or persisting any row.
pub(crate) async fn project_rows<C: ConnectionTrait>(
    db: &C, tenant_id: Uuid, clock: TenantBusinessClock,
    rows: &mut [attendance::Model], now: DateTime<Utc>,
) -> KabiPayResult<()> {
    let mut windows = std::collections::HashMap::new();
    for row in rows.iter_mut().filter(|r| r.status.as_deref() == Some("OPEN")) {
        if row.tenant_id != tenant_id { return Err(KabiPayError::Forbidden("attendance tenant mismatch".into())); }
        if !windows.contains_key(&row.work_date) {
            windows.insert(row.work_date, attendance_day::window_for_date(db, tenant_id, clock, row.work_date, now).await?);
        }
        if let Some(window) = windows.get(&row.work_date) { derive_expiry(row, window, now); }
    }
    Ok(())
}

/// Policy serialization precedes every employee lock. Resample after locks and
/// add any newly current date before making a punch decision.
pub(crate) async fn lock_current_window(
    txn: &DatabaseTransaction, tenant_id: Uuid, employee_id: Uuid,
    clock: TenantBusinessClock, now: &mut impl FnMut() -> DateTime<Utc>,
) -> KabiPayResult<(AttendanceDayWindow, DateTime<Utc>)> {
    attendance_day::lock_policy(txn, tenant_id).await?;
    let open = open_rows(txn, tenant_id, Some(employee_id)).all(txn).await?;
    let mut dates: Vec<NaiveDate> = open.iter().map(|r| r.work_date).collect();
    for _ in 0..3 {
        let candidate = attendance_day::current_window(txn, tenant_id, clock, now()).await?;
        dates.push(candidate.work_date);
        lock_employee_dates(txn, tenant_id, employee_id, &dates).await?;
        let locked_now = now();
        let current = attendance_day::current_window(txn, tenant_id, clock, locked_now).await?;
        if dates.contains(&current.work_date) {
            let frozen = attendance_day::ensure_window(txn, tenant_id, clock, current.work_date, locked_now).await?;
            return Ok((frozen, locked_now));
        }
        // All writers need our policy lock, so taking the extended sorted set
        // cannot invert ordering against another employee/day writer.
        dates.push(current.work_date);
    }
    Err(KabiPayError::Conflict("attendance day changed while acquiring locks; retry".into()))
}

fn open_rows<C: ConnectionTrait>(
    _db: &C, tenant_id: Uuid, employee_id: Option<Uuid>,
) -> sea_orm::Select<attendance::Entity> {
    let query = attendance::Entity::find()
        .filter(attendance::Column::TenantId.eq(tenant_id))
        .filter(attendance::Column::Status.eq("OPEN"))
        .filter(attendance::Column::CheckOutAt.is_null())
        .filter(attendance::Column::CheckOutTime.is_null());
    match employee_id { Some(id) => query.filter(attendance::Column::EmployeeId.eq(id)), None => query }
}

/// Called only after policy and employee/day locks; re-read rows under those locks.
pub(crate) async fn expire_employee(
    txn: &DatabaseTransaction, tenant_id: Uuid, employee_id: Uuid,
    clock: TenantBusinessClock, now: DateTime<Utc>,
) -> KabiPayResult<u64> {
    let rows = open_rows(txn, tenant_id, Some(employee_id)).all(txn).await?;
    let mut expired = 0;
    for mut row in rows {
        let prior_reason = row.regularization_status.clone();
        let window = attendance_day::window_for_date(txn, tenant_id, clock, row.work_date, now).await?;
        if !derive_expiry(&mut row, &window, now) { continue; }
        attendance_day::ensure_window(txn, tenant_id, clock, row.work_date, now).await?;
        let result = txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE attendance SET status = 'INCOMPLETE', regularization_status = 'MISSED_PUNCH_OUT', updated_at = $4 WHERE tenant_id = $1 AND employee_id = $2 AND id = $3 AND status = 'OPEN' AND check_out_at IS NULL AND check_out_time IS NULL",
            vec![tenant_id.into(), employee_id.into(), row.id.into(), now.into()],
        )).await?;
        if result.rows_affected() != 1 { continue; }
        kabipay_common::private_events::append_audit(txn, &kabipay_common::private_events::AuditRecordInput {
            id: Uuid::new_v4(), tenant_id, user_id: None,
            entity_type: "ATTENDANCE".into(), entity_id: Some(row.id), action: "EXPIRE".into(),
            before_state: Some(serde_json::json!({"status":"OPEN","regularization_status":prior_reason})),
            after_state: Some(serde_json::json!({"status":"INCOMPLETE","reason":"MISSED_PUNCH_OUT","work_date":row.work_date,"ends_at":window.ends_at})),
            ip_address: None, user_agent: None, created_at: now,
        }).await?;
        emit_missed_punch_email(txn,tenant_id,employee_id,row.id,window.ends_at,now).await?;
        expired += 1;
    }
    Ok(expired)
}

#[derive(Debug, Default)]
pub struct ExpirySweepResult { pub expired: u64, pub failed: u64, pub permanent_failure: bool, pub next_cursor: Option<Uuid> }

/// Bounded, retryable worker sweep. Caller must hold ATTENDANCE entitlement.
pub async fn sweep_expired_attendance(
    db: &DatabaseConnection, tenant_id: Uuid, clock: TenantBusinessClock, limit: u64,
) -> KabiPayResult<ExpirySweepResult> {
    sweep_expired_attendance_batch(db,tenant_id,clock,limit,None).await
}

pub async fn sweep_expired_attendance_batch(
    db:&DatabaseConnection,tenant_id:Uuid,clock:TenantBusinessClock,limit:u64,cursor:Option<Uuid>,
)->KabiPayResult<ExpirySweepResult> {
    sweep_batch_with_clock(db,tenant_id,clock,limit,cursor,Utc::now).await
}

#[cfg(test)]
async fn sweep_with_clock(
    db: &DatabaseConnection, tenant_id: Uuid, clock: TenantBusinessClock, limit: u64,
    now: impl FnMut() -> DateTime<Utc>,
) -> KabiPayResult<ExpirySweepResult> {
    sweep_batch_with_clock(db,tenant_id,clock,limit,None,now).await
}

async fn sweep_batch_with_clock(
    db:&DatabaseConnection,tenant_id:Uuid,clock:TenantBusinessClock,limit:u64,cursor:Option<Uuid>,
    mut now:impl FnMut()->DateTime<Utc>,
)->KabiPayResult<ExpirySweepResult> {
    let limit=limit.clamp(1,100);
    let candidates=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT a.id,a.employee_id FROM attendance a LEFT JOIN attendance_day_window w ON w.tenant_id=a.tenant_id AND w.work_date=a.work_date WHERE a.tenant_id=$1 AND a.status='OPEN' AND a.check_out_at IS NULL AND a.check_out_time IS NULL AND ($2::uuid IS NULL OR a.id>$2) AND (w.ends_at IS NULL OR w.ends_at<=$3) ORDER BY a.id LIMIT $4",
        vec![tenant_id.into(),cursor.into(),now().into(),limit.into()])).await?;
    let mut result = ExpirySweepResult::default();
    let full=candidates.len() as u64==limit;
    for candidate in candidates {
        let id:Uuid=candidate.try_get("","id")?;
        let employee_id:Uuid=candidate.try_get("","employee_id")?;
        if full {result.next_cursor=Some(id);}
        let txn = db.begin().await?;
        let attempt = async {
            attendance_day::lock_policy(&txn, tenant_id).await?;
            // Re-read all OPEN dates while serialized with punches/corrections.
            let rows = open_rows(&txn, tenant_id, Some(employee_id)).all(&txn).await?;
            let dates: Vec<_> = rows.iter().map(|r| r.work_date).collect();
            lock_employee_dates(&txn, tenant_id, employee_id, &dates).await?;
            expire_employee(&txn, tenant_id, employee_id, clock, now()).await
        }.await;
        match attempt {
            Ok(count) => { txn.commit().await?; result.expired += count; }
            Err(error) => {
                txn.rollback().await?;
                result.failed += 1;
                result.permanent_failure |= kabipay_common::maintenance_failure::permanent_database_fault(&error);
                tracing::warn!(code = error.code(), "attendance expiry will retry");
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    pub(super) fn utc(value: &str) -> DateTime<Utc> { value.parse().unwrap() }
    pub(super) fn window() -> AttendanceDayWindow {
        AttendanceDayWindow {
            work_date: "2026-09-11".parse().unwrap(),
            starts_at: utc("2026-09-10T23:30:00Z"),
            ends_at: utc("2026-09-11T23:30:00Z"),
            timezone: "Asia/Kolkata".into(), boundary_minutes: 300,
            policy_version_id: Uuid::from_u128(3),
        }
    }
    pub(super) fn row() -> attendance::Model {
        attendance::Model {
            id: Uuid::from_u128(1), tenant_id: Uuid::from_u128(2), employee_id: Uuid::from_u128(4),
            shift_id: None, work_date: "2026-09-11".parse().unwrap(),
            check_in_time: Some("23:00:00".parse().unwrap()), check_out_time: None,
            check_in_at: Some(utc("2026-09-11T17:30:00Z")), check_out_at: None,
            check_in_lat: None, check_in_lng: None, check_out_lat: None, check_out_lng: None,
            source: Some("WEB".into()), status: Some("OPEN".into()), regularization_status: None,
            biometric_ref: None, overtime_hours: None, late_minutes: None, early_exit_minutes: None,
            created_at: utc("2026-09-11T17:30:00Z"), updated_at: utc("2026-09-11T17:30:00Z"),
        }
    }
    #[test]
    fn attendance_day_expiry_at_exact_end_preserves_null_checkout_and_original_identity() {
        let mut row = row();
        assert!(!derive_expiry(&mut row, &window(), utc("2026-09-11T23:29:59Z")));
        assert!(derive_expiry(&mut row, &window(), utc("2026-09-11T23:30:00Z")));
        assert_eq!(row.status.as_deref(), Some("INCOMPLETE"));
        assert_eq!(row.regularization_status.as_deref(), Some("MISSED_PUNCH_OUT"));
        assert_eq!(row.id, Uuid::from_u128(1));
        assert!(row.check_out_time.is_none() && row.check_out_at.is_none());
        assert_eq!(row.updated_at, utc("2026-09-11T17:30:00Z"), "read projection must retain persisted revision");
        assert!(!derive_expiry(&mut row, &window(), utc("2026-09-12T10:00:00Z")));
    }
    #[test]
    fn attendance_day_expiry_never_overwrites_a_corrected_or_completed_record() {
        let mut row = row();
        row.status = Some("COMPLETE".into());
        row.check_out_at = Some(utc("2026-09-11T22:30:00Z"));
        row.check_out_time = Some("04:00:00".parse().unwrap());
        let before = row.clone();
        assert!(!derive_expiry(&mut row, &window(), utc("2026-09-12T10:00:00Z")));
        assert_eq!(row, before);
    }
}

#[cfg(test)]
#[path = "attendance_day_runtime_tests.rs"]
mod integration_tests;

fn missed_punch_transition(tenant:Uuid,id:Uuid,expired_at:DateTime<Utc>,written_at:DateTime<Utc>)->kabipay_common::important_email::EmailTransition {
 use kabipay_common::important_email::*;
 EmailTransition{tenant_id:tenant,resource_type:EmailResourceType::Attendance,resource_id:id,
 resource_version:email_timestamp_version("MISSED_PUNCH_OUT",written_at),occurred_at:expired_at,actor_ref:None,actor_target_user_ids:vec![]}
}
async fn emit_missed_punch_email(tx:&DatabaseTransaction,tenant:Uuid,employee:Uuid,id:Uuid,expired_at:DateTime<Utc>,written_at:DateTime<Utc>)->KabiPayResult<usize>{
 use kabipay_common::important_email::*;
 let transition=missed_punch_transition(tenant,id,expired_at,written_at);
 let key=transition.resource_version.clone();
 kabipay_organization_tenant::email_emission::emit_employee_event(tx,transition,employee,key,EmailEventKind::MissedPunchOut).await
}

#[cfg(test)]
mod email_moment_tests {
    use super::*;
    use kabipay_common::important_email::*;
    #[test]
    fn delayed_expiry_does_not_turn_an_old_missed_window_into_a_fresh_alert() {
        let expired:DateTime<Utc>="2026-03-08T10:00:00Z".parse().unwrap();
        let written=expired+chrono::Duration::days(14);
        let transition=missed_punch_transition(Uuid::new_v4(),Uuid::new_v4(),expired,written);
        let reviewer=local_transition_reviewer(&transition,Uuid::new_v4(),"missed_punch_out");
        let event=transition.event(EmailEventKind::MissedPunchOut,reviewer).unwrap().unwrap();
        assert_eq!(event.occurred_at,expired);
        assert!(event.expires_at<written);
        assert_eq!(event.resource_version,email_timestamp_version("MISSED_PUNCH_OUT",written));
    }
}
