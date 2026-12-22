//! Authoritative attendance evidence for automatic comp-off reconciliation.
use chrono::{DateTime, NaiveDate, NaiveTime, Timelike, Utc};
use kabipay_common::{
    tenant_business_clock::TenantBusinessClock, working_calendar::load_calendar, KabiPayError,
    KabiPayResult,
};
use kabipay_db_entities::tenant::d0010_time_shift_roster::{
    attendance, attendance_regularization, employee_shift, roster_slot, shift,
};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, EntityTrait, FromQueryResult, QueryFilter, QueryOrder,
    QuerySelect,
};
use uuid::Uuid;

#[derive(FromQueryResult)]
struct EvidenceSegment {
    id: Uuid,
    check_in_time: Option<NaiveTime>,
    check_out_time: Option<NaiveTime>,
    check_in_at: Option<DateTime<Utc>>,
    check_out_at: Option<DateTime<Utc>>,
    status: Option<String>,
    regularization_status: Option<String>,
    updated_at: DateTime<Utc>,
}
#[cfg(test)]
#[path = "comp_off_evidence_tests.rs"]
mod tests;

/// Evidence is retriable when `half_units` is absent; no credit decision may be
/// made until the attendance window closes, every segment is complete and the
/// employee's calendar and shift are known.
#[derive(Debug)]
pub struct CompOffEvidence {
    pub half_units: Option<u8>,
    pub review_required: bool,
    pub snapshot: serde_json::Value,
}

fn eligible_units(
    holiday: bool,
    off: bool,
    finalized: bool,
    incomplete: bool,
    expected: Option<i32>,
    worked: i32,
) -> Option<u8> {
    if !finalized || incomplete {
        return None;
    }
    if !holiday && !off {
        return Some(0);
    }
    let expected = expected.filter(|n| *n > 0)?;
    Some(if worked >= expected {
        2
    } else if worked >= (expected + 1) / 2 {
        1
    } else {
        0
    })
}

fn shift_minutes(row: &shift::Model) -> Option<i32> {
    if let Some(hours) = row.work_hours.filter(|hours| *hours > 0) {
        return hours.checked_mul(60);
    }
    let (start, end) = (row.start_time?, row.end_time?);
    let start = i64::from(start.num_seconds_from_midnight());
    let mut end = i64::from(end.num_seconds_from_midnight());
    if row.is_night_shift && end <= start {
        end += 86400;
    }
    let minutes = (end - start) / 60;
    i32::try_from(minutes).ok().filter(|n| *n > 0)
}

/// Read a single employee/date within the caller's repeatable-read company transaction.
/// Existing segments are share-locked; later changes are handled by reconciliation.
pub async fn read_evidence(
    db: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    date: NaiveDate,
    clock: TenantBusinessClock,
    now: DateTime<Utc>,
) -> KabiPayResult<CompOffEvidence> {
    let calendar = load_calendar(db, tenant, &[employee], date, date).await?;
    let day = calendar.day(employee, date)?;
    let window = super::attendance_day::window_for_date(db, tenant, clock, date, now).await?;
    let segments = attendance::Entity::find()
        .select_only()
        .columns([
            attendance::Column::Id,
            attendance::Column::CheckInTime,
            attendance::Column::CheckOutTime,
            attendance::Column::CheckInAt,
            attendance::Column::CheckOutAt,
            attendance::Column::Status,
            attendance::Column::RegularizationStatus,
            attendance::Column::UpdatedAt,
        ])
        .filter(attendance::Column::TenantId.eq(tenant))
        .filter(attendance::Column::EmployeeId.eq(employee))
        .filter(attendance::Column::WorkDate.eq(date))
        .order_by_asc(attendance::Column::Id)
        .lock_shared()
        .into_model::<EvidenceSegment>()
        .all(db)
        .await?;
    let ids: Vec<_> = segments.iter().map(|row| row.id).collect();
    let pending = if ids.is_empty() {
        false
    } else {
        attendance_regularization::Entity::find()
            .select_only()
            .column(attendance_regularization::Column::Id)
            .filter(attendance_regularization::Column::TenantId.eq(tenant))
            .filter(attendance_regularization::Column::AttendanceId.is_in(ids))
            .filter(attendance_regularization::Column::Status.eq("PENDING"))
            .into_tuple::<Uuid>()
            .one(db)
            .await?
            .is_some()
    };
    let slots = roster_slot::Entity::find()
        .filter(roster_slot::Column::TenantId.eq(tenant))
        .filter(roster_slot::Column::EmployeeId.eq(employee))
        .filter(roster_slot::Column::SlotDate.eq(date))
        .all(db)
        .await?;
    if slots.len() > 1 {
        return Err(KabiPayError::Validation(
            "multiple roster shifts for comp-off evidence".into(),
        ));
    }
    let assignment = employee_shift::Entity::find()
        .filter(employee_shift::Column::TenantId.eq(tenant))
        .filter(employee_shift::Column::EmployeeId.eq(employee))
        .filter(employee_shift::Column::EffectiveFrom.lte(date))
        .order_by_desc(employee_shift::Column::EffectiveFrom)
        .all(db)
        .await?
        .into_iter()
        .find(|row| row.effective_to.is_none_or(|end| end >= date));
    let shift_id = slots
        .first()
        .map(|row| row.shift_id)
        .or_else(|| assignment.as_ref().map(|row| row.shift_id));
    let shift = if let Some(id) = shift_id {
        shift::Entity::find_by_id(id)
            .filter(shift::Column::TenantId.eq(tenant))
            .one(db)
            .await?
    } else {
        None
    };
    let expected = shift.as_ref().and_then(shift_minutes);
    let mut seconds = 0i64;
    let mut incomplete = pending;
    let mut segment_snapshot = Vec::with_capacity(segments.len());
    for segment in &segments {
        let (start, end) = super::attendance_duration::canonical_values(
            date,
            segment.check_in_time,
            segment.check_out_time,
            segment.check_in_at,
            segment.check_out_at,
            clock,
        );
        match (start, end) {
            (Some(start), Some(end)) if end > start => {
                seconds = seconds.saturating_add((end - start).num_seconds())
            }
            _ => incomplete = true,
        }
        segment_snapshot.push(serde_json::json!({"id": segment.id, "updatedAt": segment.updated_at, "start": start, "end": end, "status": segment.status, "regularizationStatus": segment.regularization_status}));
    }
    let worked = i32::try_from((seconds + 30) / 60).map_err(|_| {
        KabiPayError::Validation("attendance duration exceeds supported range".into())
    })?;
    let finalized = day.activated && window.ends_at <= now;
    let units = eligible_units(
        day.holiday,
        day.weekly_off,
        finalized,
        incomplete,
        expected,
        worked,
    );
    Ok(CompOffEvidence {
        half_units: units,
        review_required: !day.activated || ((day.holiday || day.weekly_off) && expected.is_none()),
        snapshot: serde_json::json!({"tenantId": tenant, "employeeId": employee, "workDate": date, "calendarRevision": calendar.revision, "calendarDay": day, "windowEnd": window.ends_at, "shiftId": shift_id, "shiftUpdatedAt": shift.map(|s| s.updated_at), "assignmentId": assignment.map(|a| a.id), "rosterId": slots.first().map(|s| s.id), "workedMinutes": worked, "expectedMinutes": expected, "pendingRegularization": pending, "segments": segment_snapshot}),
    })
}
