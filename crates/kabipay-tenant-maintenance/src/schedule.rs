//! One durable admission per company, independently of domain reconciliation.
use crate::{
    maintenance_policy::{MaintenancePolicy, NONURGENT_RECONCILE_SECONDS},
    notification_failure, schedule_policy,
    schedule_store::{self, Claim},
};
use chrono::{DateTime, NaiveTime, Utc};
use kabipay_common::db::{resolve_required_tenant_db, TenantDbCache, TenantDbConfig};
use kabipay_common::entitlements::Entitlements;
use kabipay_common::tenant_business_clock::TenantBusinessClock;
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[cfg(test)]
#[path = "schedule_tests.rs"]
mod tests;

fn delivery_seconds(remaining: Option<Duration>, elapsed: Duration, interval: Duration) -> i64 {
    remaining
        .map(|remaining| {
            remaining
                .saturating_sub(elapsed)
                .as_secs()
                .min(interval.as_secs()) as i64
        })
        .unwrap_or(interval.as_secs() as i64)
}

struct Outcome {
    seconds: i64,
    failed: bool,
    disabled: bool,
    hold: bool,
    cursor: Option<Uuid>,
    domain_due: Option<DateTime<Utc>>,
}
impl Outcome {
    fn idle(seconds: i64) -> Self {
        Self {
            seconds,
            failed: false,
            disabled: false,
            hold: false,
            cursor: None,
            domain_due: None,
        }
    }
    fn page(seconds: i64, failed: bool, hold: bool, cursor: Option<Uuid>) -> Self {
        Self {
            seconds: if cursor.is_some() { 0 } else { seconds },
            failed,
            disabled: false,
            hold,
            cursor,
            domain_due: None,
        }
    }
    fn hint(mut self, hint: Option<DateTime<Utc>>) -> Self {
        self.domain_due = hint;
        self
    }
}

pub(crate) async fn run_company(
    tid: Uuid,
    discovery: DatabaseConnection,
    ops: DatabaseConnection,
    cache: TenantDbCache,
    fallback: TenantDbConfig,
    notification_interval: Duration,
    policy: Arc<MaintenancePolicy>,
) -> KabiPayResult<()> {
    let Some(claim) =
        schedule_store::claim_enabled(&discovery, tid, &policy.enabled_jobs()).await?
    else {
        return Ok(());
    };
    // The claim statement has committed before current binding/admission and
    // domain I/O. Lease expiry is recovery, never a business side-effect fence.
    let attempt = tokio::time::timeout(Duration::from_secs(35), async {
        let db = resolve_required_tenant_db(tid, &ops, &cache, &fallback).await?;
        dispatch(&db, &ops, tid, &claim, notification_interval).await
    })
    .await;
    let (seconds, outcome, hold, cursor, hint) = match attempt {
        Ok(Ok(result)) => (
            if result.failed {
                schedule_policy::retry_seconds(claim.attempts)
            } else {
                result.seconds
            },
            if result.hold {
                "HELD"
            } else if result.failed {
                "PARTIAL_FAILURE"
            } else if result.disabled {
                "DISABLED"
            } else {
                "SUCCEEDED"
            },
            result.hold,
            result.cursor,
            result.domain_due,
        ),
        Ok(Err(error)) => {
            let hold = notification_failure::permanent_database_fault(&error)
                || matches!(
                    &error,
                    KabiPayError::Validation(_) | KabiPayError::TenantNotFound(_)
                );
            tracing::error!(%tid,job=%claim.job,code=error.code(),permanent_hold=hold,"maintenance job failed");
            (
                schedule_policy::retry_seconds(claim.attempts),
                if hold { "HELD" } else { "RETRY" },
                hold,
                claim.continuation,
                None,
            )
        }
        Err(_) => (
            schedule_policy::retry_seconds(claim.attempts),
            "TIMEOUT",
            false,
            claim.continuation,
            None,
        ),
    };
    // Anchor UTC to the database admission clock plus monotonic elapsed work,
    // independent of host wall-clock skew. A successful completion schedules a
    // single future slot; exact domain deadlines and concurrent wakes win in SQL.
    let reconciliation_due = if outcome == "SUCCEEDED" && !hold && cursor.is_none() && seconds > 0 {
        policy
            .next_reconciliation(&claim.job, claim.completion_reference()?)
            .map_err(KabiPayError::Validation)?
    } else {
        None
    };
    let recorded = schedule_store::acknowledge(
        &discovery,
        tid,
        &claim,
        seconds,
        outcome,
        hold,
        cursor,
        if outcome == "SUCCEEDED" { hint } else { None },
        reconciliation_due,
    )
    .await?;
    tracing::info!(%tid,job=%claim.job,outcome,recorded,"maintenance admission completed");
    Ok(())
}

async fn due_hint(
    db: &DatabaseConnection,
    tid: Uuid,
    query: &str,
) -> KabiPayResult<Option<DateTime<Utc>>> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            query,
            [tid.into()],
        ))
        .await?;
    row.map(|row| row.try_get("", "due").map_err(KabiPayError::from))
        .transpose()
        .map(Option::flatten)
}

fn hint_seconds(hint: Option<DateTime<Utc>>, reconcile: i64) -> i64 {
    hint.map(|due| (due - Utc::now()).num_seconds().max(1).min(reconcile))
        .unwrap_or(reconcile)
}

async fn dispatch(
    db: &DatabaseConnection,
    ops: &DatabaseConnection,
    tid: Uuid,
    claim: &Claim,
    notification_interval: Duration,
) -> KabiPayResult<Outcome> {
    let job = claim.job.as_str();
    let entitled = match job {
        "attendance" => Some("ATTENDANCE"),
        "leave_accrual" | "comp_off_automatic" => Some("LEAVE"),
        "probation_reminders" => Some("EMPLOYEE"),
        "surveys" | "celebrations" | "performance_cycles" | "performance_deadlines" => {
            Some("EMPLOYEE")
        }
        _ => None,
    };
    if let Some(module) = entitled {
        if !Entitlements::load(ops, tid).await?.allows(module) {
            return Ok(Outcome {
                disabled: true,
                ..Outcome::idle(60)
            });
        }
    }
    if job == "comp_off_automatic" && !Entitlements::load(ops, tid).await?.allows("ATTENDANCE") {
        return Ok(Outcome {
            disabled: true,
            ..Outcome::idle(60)
        });
    }
    match job {
        "probation_reminders" => {
            let clock = TenantBusinessClock::load(ops, tid).await?;
            let result =
                kabipay_notification::services::probation_events::process_due_probation_batch(
                    db,
                    tid,
                    clock.now_date(),
                    claim.continuation,
                )
                .await?;
            tracing::info!(tenant_id=%tid,created=result.notifications_created,missing_dates=result.missing_dates,failed=result.failed,"Probation reminder sweep completed");
            Ok(Outcome::page(
                NONURGENT_RECONCILE_SECONDS,
                result.failed > 0,
                false,
                result.next_cursor,
            ))
        }
        "leave_accrual" => {
            let clock = TenantBusinessClock::load(ops, tid).await?;
            let today = clock.now_date();
            let release = crate::probation_release_jobs::run(db, tid, today).await?;
            let result = kabipay_leave::services::policy_accrual::run_scheduled_batch(
                db,
                tid,
                today,
                claim.continuation,
                10,
            )
            .await?;
            tracing::info!(tenant_id=%tid,year=?result.year,processed=result.scanned,updated=result.balances_updated,reviews=result.review_count,"Leave accrual sweep completed");
            Ok(Outcome::page(
                NONURGENT_RECONCILE_SECONDS,
                release.failed > 0,
                false,
                result.continuation,
            ))
        }
        "comp_off_automatic" => {
            let clock = TenantBusinessClock::load(ops, tid).await?;
            let result = crate::feedback_jobs::comp_off(db, tid, clock, claim.continuation).await?;
            Ok(Outcome::page(
                NONURGENT_RECONCILE_SECONDS,
                result.failed > 0,
                false,
                result.next_cursor,
            ))
        }
        "offboarding" => {
            let clock = TenantBusinessClock::load(ops, tid).await?;
            let result = kabipay_common::due_offboarding::process_due_separations_batch(
                db,
                tid,
                clock.now_date(),
                claim.continuation,
            )
            .await?;
            // Reconcile dates every five seconds: timezone lives in ops and is
            // deliberately not given a cross-database wake authority.
            let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                "SELECT min(last_working_date) AS due_date FROM separation WHERE tenant_id=$1 AND status='APPROVED' AND offboarded_at IS NULL",[tid.into()])).await?;
            let date: Option<chrono::NaiveDate> = row
                .map(|row| row.try_get("", "due_date"))
                .transpose()?
                .flatten();
            let hint = date
                .map(|date| {
                    if date <= clock.now_date() {
                        Ok(Utc::now())
                    } else {
                        clock.to_utc(date, NaiveTime::MIN)
                    }
                })
                .transpose()?;
            Ok(Outcome::page(
                5,
                result.failed > 0,
                result.permanent_failure,
                result.next_cursor,
            )
            .hint(hint))
        }
        "attendance" => {
            let clock = TenantBusinessClock::load(ops, tid).await?;
            let result = kabipay_attendance::sweep_expired_attendance_batch(
                db,
                tid,
                clock,
                50,
                claim.continuation,
            )
            .await?;
            let hint=due_hint(db,tid,"SELECT min(w.ends_at) AS due FROM attendance a JOIN attendance_day_window w ON w.tenant_id=a.tenant_id AND w.work_date=a.work_date WHERE a.tenant_id=$1 AND a.status='OPEN' AND a.check_out_at IS NULL AND a.check_out_time IS NULL").await?;
            Ok(Outcome::page(
                hint_seconds(hint, 60),
                result.failed > 0,
                result.permanent_failure,
                result.next_cursor,
            )
            .hint(hint))
        }
        "surveys" => {
            let result = kabipay_survey::services::survey_lifecycle::process_due_surveys_batch(
                db,
                tid,
                claim.continuation,
            )
            .await?;
            let hint=due_hint(db,tid,"SELECT min(due) AS due FROM (SELECT closes_at AS due FROM survey WHERE tenant_id=$1 AND status='PUBLISHED' AND closes_at>clock_timestamp() UNION ALL SELECT opens_at FROM survey WHERE tenant_id=$1 AND status='PUBLISHED' AND opens_at>clock_timestamp()) deadlines").await?;
            Ok(Outcome::page(
                hint_seconds(hint, 5),
                result.failed > 0,
                result.permanent_failure,
                result.next_cursor,
            )
            .hint(hint))
        }
        "celebrations" => {
            let clock = TenantBusinessClock::load(ops, tid).await?;
            let observed = Instant::now();
            let now = Utc::now();
            let result =
                kabipay_notification::services::automated_events::process_due_celebrations_batch(
                    db,
                    tid,
                    clock.business_date(now),
                    clock.local_time(now),
                    claim.continuation,
                )
                .await?;
            let seconds = delivery_seconds(
                result.time_until_delivery,
                observed.elapsed(),
                notification_interval,
            );
            Ok(
                Outcome::page(seconds, false, false, result.next_cursor).hint(
                    result
                        .time_until_delivery
                        .map(|_| Utc::now() + chrono::Duration::seconds(seconds)),
                ),
            )
        }
        "performance_cycles" | "performance_deadlines" => {
            let clock = TenantBusinessClock::load(ops, tid).await?;
            let result = if job == "performance_cycles" {
                kabipay_performance::services::performance_workflow::process_due_performance_cycles_batch(db,ops,tid,clock.now_date(),claim.continuation).await?
            } else {
                kabipay_performance::services::performance_workflow::process_due_performance_stage_deadlines_batch(db,ops,tid,clock.now_date(),claim.continuation).await?
            };
            let tomorrow = clock
                .now_date()
                .succ_opt()
                .ok_or_else(|| KabiPayError::Validation("business date out of range".into()))?;
            let midnight = clock.to_utc(tomorrow, NaiveTime::MIN)?;
            Ok(Outcome::page(
                hint_seconds(Some(midnight), NONURGENT_RECONCILE_SECONDS),
                result.failed > 0,
                result.permanent_failure,
                result.next_cursor,
            )
            .hint(Some(midnight)))
        }
        "company_upload_expiry" => {
            let count = kabipay_common::private_file_cleanup::sweep_expired_company_upload_stages(
                db, tid, 25,
            )
            .await?;
            let hint=due_hint(db,tid,"SELECT min(expires_at) AS due FROM file_upload_stage WHERE tenant_id=$1 AND purpose='COMPANY_DOCUMENT' AND claimed_at IS NULL AND cleanup_blocked_at IS NULL").await?;
            Ok(Outcome::idle(if count >= 25 {
                0
            } else {
                hint_seconds(hint, NONURGENT_RECONCILE_SECONDS)
            })
            .hint(hint))
        }
        "video_upload_expiry" => {
            kabipay_notification::services::announcement_video::sweep_expired(db, tid, 25).await?;
            let hint=due_hint(db,tid,"SELECT min(expires_at+interval '10 minutes') AS due FROM announcement_video_stage WHERE tenant_id=$1 AND claimed_announcement_id IS NULL").await?;
            Ok(Outcome::idle(hint_seconds(hint, NONURGENT_RECONCILE_SECONDS)).hint(hint))
        }
        "private_file_cleanup" => {
            let result = kabipay_common::private_file_cleanup::process_private_file_cleanup_tasks(
                db, tid, 25,
            )
            .await?;
            let hint=due_hint(db,tid,"SELECT min(CASE WHEN status='PROCESSING' THEN claimed_at+interval '5 minutes' ELSE next_attempt_at END) AS due FROM private_file_cleanup_task WHERE tenant_id=$1 AND status IN('PENDING','FAILED','PROCESSING')").await?;
            Ok(Outcome::page(
                if result.processed >= 25 {
                    0
                } else {
                    hint_seconds(hint, 60)
                },
                result.failed > 0,
                false,
                None,
            )
            .hint(hint))
        }
        _ => Err(KabiPayError::Validation(
            "unsupported maintenance job".into(),
        )),
    }
}
