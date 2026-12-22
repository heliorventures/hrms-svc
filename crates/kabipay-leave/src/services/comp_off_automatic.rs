//! Reconcile an attendance evidence snapshot into the comp-off credit ledger.
use super::comp_off;
use chrono::{Duration, NaiveDate, Utc};
use kabipay_common::{tenant_business_clock::TenantBusinessClock, KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::d0078_comp_off::{
    comp_off_allocation, comp_off_claim, comp_off_credit,
};
use rust_decimal::Decimal;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection,
    DatabaseTransaction, DbBackend, EntityTrait, QueryFilter, QuerySelect, Statement,
    TransactionTrait,
};
use uuid::Uuid;

pub(super) const CLOSED_CALENDAR_REVIEW: &str = "calendar review closed without credit";

pub async fn pending_units(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    employee: Uuid,
) -> KabiPayResult<Decimal> {
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT COALESCE(SUM(pending_units),0) AS units FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2 AND status='PENDING_APPROVAL'",
        [tenant.into(), employee.into()])).await?.ok_or_else(|| KabiPayError::Internal("pending comp-off aggregate unavailable".into()))?;
    Ok(row.try_get("", "units")?)
}
#[cfg(test)]
#[path = "comp_off_automatic_tests.rs"]
mod tests;

fn review_matches(
    status: &str,
    version: i64,
    snapshot: &serde_json::Value,
    expected_version: i64,
    expected_snapshot: &serde_json::Value,
    has_credit: bool,
) -> bool {
    status == "HR_REVIEW"
        && version == expected_version
        && snapshot == expected_snapshot
        && has_credit
}
fn accepted_evidence(
    accepted: Option<&serde_json::Value>,
    current: &serde_json::Value,
) -> Option<bool> {
    accepted.map(|value| evidence_equal(value, current))
}
fn evidence_equal(left: &serde_json::Value, right: &serde_json::Value) -> bool {
    fn normalized(value: &serde_json::Value) -> serde_json::Value {
        let mut value = value.clone();
        if let Some(object) = value.as_object_mut() {
            // The profile revision is tenant-wide, not evidence for this day.
            object.remove("calendarRevision");
            object.remove("calendarReviewClosed");
        }
        if value
            .get("earningApprovalMode")
            .and_then(serde_json::Value::as_str)
            == Some("AUTO_CREDIT")
        {
            if let Some(object) = value.as_object_mut() {
                object.remove("earningApprovalMode");
            }
        }
        value
    }
    normalized(left) == normalized(right)
}

pub async fn reconcile_evidence_in_transaction(
    txn: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    date: NaiveDate,
    today: NaiveDate,
    clock: TenantBusinessClock,
    half_units: Option<u8>,
    review_required: bool,
    snapshot: serde_json::Value,
) -> KabiPayResult<()> {
    reconcile_reviewed_evidence(
        txn,
        tenant,
        employee,
        date,
        today,
        clock,
        half_units,
        review_required,
        snapshot,
        None,
    )
    .await
}
fn within_activation(date: NaiveDate, start: NaiveDate, has_credit: bool) -> bool {
    has_credit || date >= start
}
async fn active_manual_units(
    txn: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    date: NaiveDate,
) -> KabiPayResult<Decimal> {
    Ok(comp_off_claim::Entity::find()
        .select_only()
        .column(comp_off_claim::Column::Units)
        .filter(comp_off_claim::Column::TenantId.eq(tenant))
        .filter(comp_off_claim::Column::EmployeeId.eq(employee))
        .filter(comp_off_claim::Column::WorkedDate.eq(date))
        .filter(comp_off_claim::Column::Status.is_in(["PENDING", "APPROVED"]))
        .into_tuple::<Decimal>()
        .all(txn)
        .await?
        .into_iter()
        .sum())
}
fn automatic_target(eligible: Decimal, manual: Decimal) -> Decimal {
    (eligible - manual).max(Decimal::ZERO)
}
fn correction(
    current: Decimal,
    reserved: Decimal,
    used: Decimal,
    target: Decimal,
) -> Option<Decimal> {
    (target >= reserved + used).then_some(target - current)
}

/// Acquire the same employee lock used by manual claims before collecting evidence.
pub async fn lock_employee_for_reconciliation(
    txn: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
) -> KabiPayResult<()> {
    comp_off::lock_employee(txn, tenant, employee).await
}
/// Apply a source snapshot in the company database. Caller obtains evidence from
/// attendance in the same repeatable-read transaction; the caller owns commit and rollback.
/// Later periodic scans must revisit every affected employee/date,
/// including deleted source rows and calendar revisions.
pub(crate) async fn reconcile_reviewed_evidence(
    txn: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    date: NaiveDate,
    today: NaiveDate,
    clock: TenantBusinessClock,
    half_units: Option<u8>,
    review_required: bool,
    mut snapshot: serde_json::Value,
    approval: Option<(Uuid, &str)>,
) -> KabiPayResult<()> {
    if half_units.is_some_and(|value| value > 2) {
        return Err(KabiPayError::Validation(
            "invalid comp-off evidence units".into(),
        ));
    }
    let old = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id, snapshot, status, detail, accepted_snapshot, rejected_snapshot, pending_units FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2 AND worked_date=$3 FOR UPDATE", [tenant.into(), employee.into(), date.into()])).await?;
    let previous = old
        .as_ref()
        .map(
            |row| -> KabiPayResult<(serde_json::Value, String, Option<String>)> {
                Ok((
                    row.try_get("", "snapshot")?,
                    row.try_get("", "status")?,
                    row.try_get("", "detail")?,
                ))
            },
        )
        .transpose()?;
    let accepted: Option<serde_json::Value> = old
        .as_ref()
        .map(|row| row.try_get("", "accepted_snapshot"))
        .transpose()?
        .flatten();
    let rejected: Option<serde_json::Value> = old
        .as_ref()
        .map(|row| row.try_get("", "rejected_snapshot"))
        .transpose()?
        .flatten();
    let old_pending: Decimal = old
        .as_ref()
        .map(|row| row.try_get("", "pending_units"))
        .transpose()?
        .unwrap_or(Decimal::ZERO);
    let source_id = match old {
        Some(row) => row.try_get::<Uuid>("", "id")?,
        None => {
            let id = Uuid::new_v4();
            txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO comp_off_auto_source(id,tenant_id,employee_id,worked_date,snapshot,status) VALUES($1,$2,$3,$4,$5,'RETRY')", [id.into(),tenant.into(),employee.into(),date.into(),snapshot.clone().into()])).await?;
            id
        }
    };
    let mut status = "APPLIED";
    let mut detail: Option<&str> = None;
    let mut delta = Decimal::ZERO;
    let mut pending = Decimal::ZERO;
    let policy = comp_off::resolved_policy(txn, tenant, employee).await?;
    if let Some(policy) = &policy {
        snapshot["compOffPolicy"] = serde_json::json!({"id": policy.id, "updatedAt": policy.updated_at, "activatedAt": policy.auto_activated_at});
    }
    let mode = previous
        .as_ref()
        .and_then(|(old, _, _)| {
            old.get("earningApprovalMode")
                .and_then(serde_json::Value::as_str)
                .or_else(|| old.get("compOffPolicy").map(|_| "AUTO_CREDIT"))
        })
        .map(str::to_owned)
        .or_else(|| policy.as_ref().map(|p| p.earning_approval_mode.clone()))
        .unwrap_or_else(|| "AUTO_CREDIT".into());
    let mode = super::comp_off_earning_mode::CompOffEarningMode::parse(&mode)?;
    snapshot["earningApprovalMode"] = mode.stored().into();
    let manual_evidence =
        if mode == super::comp_off_earning_mode::CompOffEarningMode::DiscoverThenHrApprove {
            let units = active_manual_units(txn, tenant, employee, date).await?;
            snapshot["manualClaimUnits"] = units.to_string().into();
            Some(units)
        } else {
            None
        };
    let mut credit = comp_off_credit::Entity::find()
        .filter(comp_off_credit::Column::TenantId.eq(tenant))
        .filter(comp_off_credit::Column::AutoSourceId.eq(source_id))
        .lock_exclusive()
        .one(txn)
        .await?;
    let policy_changed = credit.is_some()
        && previous
            .as_ref()
            .is_some_and(|(old, _, _)| old.get("compOffPolicy") != snapshot.get("compOffPolicy"));
    if policy_changed {
        let observed = snapshot
            .get("compOffPolicy")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let original = previous
            .as_ref()
            .and_then(|(old, _, _)| old.get("compOffPolicy"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        snapshot["compOffPolicy"] = original;
        snapshot["observedCompOffPolicy"] = observed;
    }
    let before_activation = policy.as_ref().is_some_and(|p| {
        !within_activation(
            date,
            clock.business_date(p.auto_activated_at),
            credit.is_some(),
        )
    });
    if let Some(same) = accepted_evidence(accepted.as_ref(), &snapshot) {
        if same
            && previous
                .as_ref()
                .is_none_or(|(_, old_status, _)| old_status != "HR_REVIEW")
        {
            detail = Some("credit retained after HR review");
        } else {
            status = "HR_REVIEW";
            detail = Some("attendance or policy evidence changed after HR review");
        }
    } else if rejected
        .as_ref()
        .is_some_and(|value| evidence_equal(value, &snapshot))
    {
        status = "REJECTED";
        detail = Some(if rejected.as_ref().and_then(|value| value.get("calendarReviewClosed")) == Some(&serde_json::Value::Bool(true)) {
            CLOSED_CALENDAR_REVIEW
        } else {
            "earning rejected for this evidence"
        });
    } else if rejected.as_ref().and_then(|value| value.get("calendarReviewClosed")) == Some(&serde_json::Value::Bool(true)) {
        status = "HR_REVIEW";
        detail = Some("evidence changed after calendar review closure");
    } else if policy_changed {
        status = "HR_REVIEW";
        detail = Some("resolved comp-off policy changed; existing credit retained");
    } else if before_activation {
        detail = Some("worked date precedes policy activation");
    } else if review_required {
        status = "HR_REVIEW";
        detail = Some("authoritative calendar or shift unavailable");
    } else if let (Some(units), Some(policy)) = (half_units, policy) {
        let manual = match manual_evidence {
            Some(units) => units,
            None => active_manual_units(txn, tenant, employee, date).await?,
        };
        let target = automatic_target(
            Decimal::new(i64::from(units), 1) * Decimal::new(5, 0),
            manual,
        );
        let (current, reserved, used) = credit
            .as_ref()
            .map(|c| (c.earned_units, c.reserved_units, c.used_units))
            .unwrap_or((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
        if let Some(change) = correction(current, reserved, used, target) {
            if change > Decimal::ZERO
                && credit
                    .as_ref()
                    .is_some_and(|c| !comp_off::same_earning_month(c.approval_business_date, today))
            {
                status = "HR_REVIEW";
                detail = Some("increase crosses an earning period and requires HR review");
            }
            if change > Decimal::ZERO && status == "APPLIED" {
                let credits = comp_off_credit::Entity::find()
                    .filter(comp_off_credit::Column::TenantId.eq(tenant))
                    .filter(comp_off_credit::Column::EmployeeId.eq(employee))
                    .all(txn)
                    .await?;
                let monthly = credits
                    .iter()
                    .filter(|c| comp_off::same_earning_month(c.approval_business_date, today))
                    .map(|c| c.earned_units)
                    .sum();
                let yearly = credits
                    .iter()
                    .filter(|c| comp_off::same_earning_year(c.approval_business_date, today))
                    .map(|c| c.earned_units)
                    .sum();
                let active_ids: Vec<_> = credits
                    .iter()
                    .filter(|c| c.expires_at > today)
                    .map(|c| c.id)
                    .collect();
                let future: Decimal = if active_ids.is_empty() {
                    Decimal::ZERO
                } else {
                    comp_off_allocation::Entity::find()
                        .select_only()
                        .column(comp_off_allocation::Column::Units)
                        .filter(comp_off_allocation::Column::TenantId.eq(tenant))
                        .filter(comp_off_allocation::Column::CreditId.is_in(active_ids))
                        .filter(comp_off_allocation::Column::Status.eq("USED"))
                        .filter(comp_off_allocation::Column::LeaveDate.gt(today))
                        .into_tuple::<Decimal>()
                        .all(txn)
                        .await?
                        .into_iter()
                        .sum()
                };
                let unused = comp_off::unused_with_future_approved(
                    credits
                        .iter()
                        .filter(|c| c.expires_at > today)
                        .map(|c| c.earned_units)
                        .sum(),
                    credits
                        .iter()
                        .filter(|c| c.expires_at > today)
                        .map(|c| c.used_units)
                        .sum(),
                    future,
                );
                if comp_off::validate_earning_limits(
                    change,
                    monthly,
                    yearly,
                    unused,
                    policy.monthly_earning_limit,
                    policy.yearly_earning_limit,
                    policy.max_unused_balance,
                )
                .is_err()
                {
                    status = "RETRY";
                    detail = Some("earning limit reached");
                }
            }
            if status == "APPLIED"
                && target > Decimal::ZERO
                && super::comp_off_earning_mode::requires_earning_approval(
                    mode,
                    credit.is_some(),
                    approval.is_some(),
                )
            {
                if date
                    .checked_add_signed(Duration::days(i64::from(policy.validity_days)))
                    .is_none_or(|expiry| expiry <= today)
                {
                    status = "RETRY";
                    detail = Some("earning validity has expired");
                } else {
                    status = "PENDING_APPROVAL";
                    pending = target;
                    detail = Some("attendance earning requires HR approval");
                }
            }
            if status == "APPLIED" && change != Decimal::ZERO {
                let now = Utc::now();
                if let Some(existing) = credit.take() {
                    let mut active: comp_off_credit::ActiveModel = existing.into();
                    active.earned_units = Set(target);
                    active.updated_at = Set(now);
                    active.update(txn).await?;
                } else {
                    let expiry = date
                        .checked_add_signed(Duration::days(i64::from(policy.validity_days)))
                        .ok_or_else(|| {
                            KabiPayError::Validation(
                                "comp-off expiry exceeds supported date range".into(),
                            )
                        })?;
                    comp_off_credit::ActiveModel {
                        id: Set(Uuid::new_v4()),
                        tenant_id: Set(tenant),
                        employee_id: Set(employee),
                        claim_id: Set(None),
                        auto_source_id: Set(Some(source_id)),
                        earned_units: Set(target),
                        reserved_units: Set(Decimal::ZERO),
                        used_units: Set(Decimal::ZERO),
                        approved_at: Set(now),
                        approval_business_date: Set(today),
                        expires_at: Set(expiry),
                        created_at: Set(now),
                        updated_at: Set(now),
                    }
                    .insert(txn)
                    .await?;
                }
                delta = change;
            }
        } else {
            status = "HR_REVIEW";
            detail = Some("correction would reduce reserved or used credit");
        }
    } else {
        status = "RETRY";
        detail = Some("attendance evidence or enabled policy unavailable");
    }
    if delta == Decimal::ZERO
        && previous
            .as_ref()
            .is_some_and(|(old_snapshot, old_status, old_detail)| {
                evidence_equal(old_snapshot, &snapshot)
                    && old_status == status
                    && old_detail.as_deref() == detail
                    && old_pending == pending
            })
    {
        return Ok(());
    }
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE comp_off_auto_source SET snapshot=$2,status=$3,detail=$4,pending_units=$5,version=version+1,updated_at=NOW() WHERE id=$1", [source_id.into(),snapshot.clone().into(),status.into(),detail.map(str::to_owned).into(),pending.into()])).await?;
    let mut event_values = vec![
        Uuid::new_v4().into(),
        source_id.into(),
        tenant.into(),
        employee.into(),
        date.into(),
        snapshot.into(),
        delta.into(),
        status.into(),
        detail.map(str::to_owned).into(),
    ];
    let event = match approval {
        // Unattended callers never need INSERT authority on human attribution.
        None => Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO comp_off_auto_event(id,source_id,tenant_id,employee_id,worked_date,snapshot,delta_units,status,detail) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",event_values),
        Some((actor, reason)) => {
            event_values.extend([actor.into(),reason.to_owned().into()]);
            Statement::from_sql_and_values(DbBackend::Postgres,
                "INSERT INTO comp_off_auto_event(id,source_id,tenant_id,employee_id,worked_date,snapshot,delta_units,status,detail,actor_user_id,review_reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",event_values)
        }
    };
    txn.execute(event).await?;
    Ok(())
}

/// Establish the activation date once and discover bounded work dates. Existing
/// source rows remain candidates even if every attendance segment is deleted.
/// Historical dates require an explicit, reviewed activation-date adjustment.
pub async fn seed_candidates(
    db: &DatabaseConnection,
    tenant: Uuid,
    today: NaiveDate,
    clock: TenantBusinessClock,
    limit: u64,
) -> KabiPayResult<u64> {
    let txn = db.begin().await?;
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO comp_off_auto_activation(tenant_id,start_date) SELECT $1,MIN((auto_activated_at AT TIME ZONE $2)::date) FROM comp_off_policy WHERE tenant_id=$1 AND enabled HAVING count(*) > 0 ON CONFLICT (tenant_id) DO NOTHING", [tenant.into(),clock.timezone_name().to_owned().into()])).await?;
    let result = txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO comp_off_auto_source(id,tenant_id,employee_id,worked_date,snapshot,status,detail) SELECT gen_random_uuid(),$1,c.employee_id,c.work_date,'{}'::jsonb,'RETRY','awaiting attendance evidence' FROM (SELECT DISTINCT a.employee_id,a.work_date FROM attendance a JOIN comp_off_auto_activation activation ON activation.tenant_id=a.tenant_id JOIN working_calendar_profile calendar ON calendar.tenant_id=a.tenant_id AND a.work_date>=calendar.activation_date WHERE a.tenant_id=$1 AND a.work_date BETWEEN activation.start_date AND $2 AND NOT EXISTS (SELECT 1 FROM comp_off_auto_source s WHERE s.tenant_id=a.tenant_id AND s.employee_id=a.employee_id AND s.worked_date=a.work_date) ORDER BY a.work_date,a.employee_id LIMIT $3) c ON CONFLICT (tenant_id,employee_id,worked_date) DO NOTHING",
        [tenant.into(), today.into(), (limit.clamp(1, 500) as i64).into()])).await?;
    txn.commit().await?;
    Ok(result.rows_affected())
}

/// Read the bounded HR review queue with tenant and admin checks at the resolver.
pub async fn review_queue(
    db: &DatabaseConnection,
    tenant: Uuid,
    offset: u64,
) -> KabiPayResult<serde_json::Value> {
    let rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT s.id,s.employee_id,s.worked_date,s.detail,s.snapshot,s.version,s.status,s.pending_units,e.employee_code,e.first_name,e.last_name,EXISTS (SELECT 1 FROM comp_off_credit c WHERE c.tenant_id=s.tenant_id AND c.employee_id=s.employee_id AND c.auto_source_id=s.id AND c.earned_units > 0) AND s.detail IS DISTINCT FROM 'attendance evidence could not be collected' AS has_credit, s.status='HR_REVIEW' AND COALESCE((s.snapshot->'calendarDay'->'activated'='false'::jsonb OR s.rejected_snapshot->'calendarReviewClosed'='true'::jsonb),false) AND NOT EXISTS (SELECT 1 FROM comp_off_credit c WHERE c.tenant_id=s.tenant_id AND c.auto_source_id=s.id) AS can_close FROM comp_off_auto_source s JOIN employee e ON e.id=s.employee_id AND e.tenant_id=s.tenant_id WHERE s.tenant_id=$1 AND s.status IN ('HR_REVIEW','PENDING_APPROVAL') ORDER BY s.worked_date DESC,s.id LIMIT 50 OFFSET $2",
        [tenant.into(), (offset.min(i64::MAX as u64) as i64).into()])).await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let first: String = row.try_get("", "first_name")?;
        let last: String = row.try_get("", "last_name")?;
        result.push(serde_json::json!({"status": row.try_get::<String>("", "status")?, "pendingUnits": row.try_get::<Decimal>("", "pending_units")?.to_string(), "id": row.try_get::<Uuid>("", "id")?, "employeeId": row.try_get::<Uuid>("", "employee_id")?, "version": row.try_get::<i64>("", "version")?, "hasCredit": row.try_get::<bool>("", "has_credit")?, "canClose": row.try_get::<bool>("", "can_close")?, "employeeName": format!("{} {}", first, last).trim(), "employeeCode": row.try_get::<String>("", "employee_code")?, "workedDate": row.try_get::<NaiveDate>("", "worked_date")?, "detail": row.try_get::<Option<String>>("", "detail")?, "snapshot": row.try_get::<serde_json::Value>("", "snapshot")?}));
    }
    Ok(result.into())
}

/// Persist an evidence collection failure without exposing database errors to HR.
/// The scheduler may retry the source on future scans.
pub async fn record_evidence_failure(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    date: NaiveDate,
) -> KabiPayResult<()> {
    let txn = db.begin().await?;
    comp_off::lock_employee(&txn, tenant, employee).await?;
    let row = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,snapshot,status,detail FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2 AND worked_date=$3 FOR UPDATE", [tenant.into(),employee.into(),date.into()])).await?;
    let Some(row) = row else {
        return Err(KabiPayError::Validation(
            "comp-off source is unavailable".into(),
        ));
    };
    let id: Uuid = row.try_get("", "id")?;
    let snapshot: serde_json::Value = row.try_get("", "snapshot")?;
    let status: String = row.try_get("", "status")?;
    let detail: Option<String> = row.try_get("", "detail")?;
    let reason = "attendance evidence could not be collected";
    if status != "HR_REVIEW" || detail.as_deref() != Some(reason) {
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE comp_off_auto_source SET status='HR_REVIEW',pending_units=0,detail=$2,version=version+1,updated_at=NOW() WHERE id=$1", [id.into(),reason.into()])).await?;
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO comp_off_auto_event(id,source_id,tenant_id,employee_id,worked_date,snapshot,delta_units,status,detail) VALUES($1,$2,$3,$4,$5,$6,0,'HR_REVIEW',$7)", [Uuid::new_v4().into(),id.into(),tenant.into(),employee.into(),date.into(),snapshot.into(),reason.into()])).await?;
    }
    txn.commit().await?;
    Ok(())
}

/// Record HR's decision to retain an existing credit for the exact reviewed
/// source state. This records no new worked evidence and changes no credit.
pub async fn retain_reviewed_credit(
    db: &DatabaseConnection,
    tenant: Uuid,
    source_id: Uuid,
    actor: Uuid,
    expected_version: i64,
    expected_snapshot: &serde_json::Value,
    reason: &str,
) -> KabiPayResult<()> {
    let reason = reason.trim();
    if reason.is_empty() || reason.len() > 2000 {
        return Err(KabiPayError::Validation(
            "review reason must contain 1 to 2000 characters".into(),
        ));
    }
    let txn = db.begin().await?;
    let initial = txn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT employee_id FROM comp_off_auto_source WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), source_id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Conflict("comp-off review is unavailable".into()))?;
    let employee: Uuid = initial.try_get("", "employee_id")?;
    comp_off::lock_employee(&txn, tenant, employee).await?;
    let row = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT worked_date,status,version,snapshot,detail FROM comp_off_auto_source WHERE tenant_id=$1 AND id=$2 FOR UPDATE", [tenant.into(), source_id.into()])).await?.ok_or_else(|| KabiPayError::Conflict("comp-off review is unavailable".into()))?;
    let date: NaiveDate = row.try_get("", "worked_date")?;
    let status: String = row.try_get("", "status")?;
    let version: i64 = row.try_get("", "version")?;
    let snapshot: serde_json::Value = row.try_get("", "snapshot")?;
    let detail: Option<String> = row.try_get("", "detail")?;
    let has_credit = comp_off_credit::Entity::find()
        .filter(comp_off_credit::Column::TenantId.eq(tenant))
        .filter(comp_off_credit::Column::EmployeeId.eq(employee))
        .filter(comp_off_credit::Column::AutoSourceId.eq(source_id))
        .filter(comp_off_credit::Column::EarnedUnits.gt(Decimal::ZERO))
        .lock_exclusive()
        .one(&txn)
        .await?
        .is_some();
    if detail.as_deref() == Some("attendance evidence could not be collected")
        || !review_matches(
            &status,
            version,
            &snapshot,
            expected_version,
            expected_snapshot,
            has_credit,
        )
    {
        return Err(KabiPayError::Conflict(
            "comp-off review changed or has no existing credit; refresh before retrying".into(),
        ));
    }
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE comp_off_auto_source SET accepted_snapshot=snapshot,status='APPLIED',detail='credit retained after HR review',version=version+1,updated_at=NOW() WHERE id=$1 AND tenant_id=$2", [source_id.into(),tenant.into()])).await?;
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO comp_off_auto_event(id,source_id,tenant_id,employee_id,worked_date,snapshot,delta_units,status,detail,actor_user_id,review_reason) VALUES($1,$2,$3,$4,$5,$6,0,'APPLIED','credit retained after HR review',$7,$8)", [Uuid::new_v4().into(),source_id.into(),tenant.into(),employee.into(),date.into(),snapshot.into(),actor.into(),reason.to_owned().into()])).await?;
    txn.commit().await?;
    Ok(())
}
