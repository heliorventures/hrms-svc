//! Real restricted Leave decision races on the root-reserved actual fullchain.
#[path = "support/comp_off_authority.rs"]
mod owned;
use kabipay_common::KabiPayError;
use kabipay_leave::services::{
    comp_off_automatic as automatic,
    comp_off_earning_approval::{close_calendar_review, decide, CalendarReviewClosure, EarningDecision},
};
use owned::{sql, Fixture};
use sea_orm::{AccessMode, ConnectionTrait, IsolationLevel, TransactionTrait};
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

async fn restore(f: &Fixture) {
    let tx = f.owner.begin().await.unwrap();
    tx.execute(sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        vec![format!("company-account-admin:{}", f.tenant).into()],
    ))
    .await
    .unwrap();
    tx.execute(sql(
        "UPDATE \"user\" SET is_active=true,is_deleted=false WHERE tenant_id=$1 AND id=$2",
        vec![f.tenant.into(), f.actor.into()],
    ))
    .await
    .unwrap();
    tx.execute(sql(
        "UPDATE role SET is_deleted=false WHERE tenant_id=$1 AND id=$2",
        vec![f.tenant.into(), f.role.into()],
    ))
    .await
    .unwrap();
    tx.execute(sql(
        "INSERT INTO user_role(user_id,role_id) VALUES($1,$2) ON CONFLICT DO NOTHING",
        vec![f.actor.into(), f.role.into()],
    ))
    .await
    .unwrap();
    tx.execute(sql(
        "UPDATE permission_scope SET scope_type='ALL' WHERE tenant_id=$1 AND id=$2 AND role_id=$3",
        vec![f.tenant.into(), f.scope.into(), f.role.into()],
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
async fn state(f: &Fixture, source: Uuid) -> Value {
    let row = f.owner.query_one(sql("SELECT jsonb_build_object('status',s.status,'version',s.version,'snapshot',s.snapshot,'credits',(SELECT count(*) FROM comp_off_credit c WHERE c.auto_source_id=s.id),'humanEvents',(SELECT count(*) FROM comp_off_auto_event e WHERE e.source_id=s.id AND e.actor_user_id IS NOT NULL)) AS evidence FROM comp_off_auto_source s WHERE s.tenant_id=$1 AND s.id=$2",vec![f.tenant.into(),source.into()])).await.unwrap().unwrap();
    row.try_get("", "evidence").unwrap()
}
fn closed(error: &KabiPayError) -> bool {
    match error {
        KabiPayError::Forbidden(_) | KabiPayError::Unauthorised => true,
        KabiPayError::Database(db) => db.to_string().contains("could not serialize access"),
        _ => false,
    }
}

async fn scan(f: &Fixture) {
    let tx = f.runtime.begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadWrite)).await.unwrap();
    automatic::lock_employee_for_reconciliation(&tx, f.tenant, f.employee).await.unwrap();
    let evidence = kabipay_attendance::comp_off_evidence::read_evidence(
        &tx, f.tenant, f.employee, f.date, f.clock, chrono::Utc::now(),
    ).await.unwrap();
    automatic::reconcile_evidence_in_transaction(&tx, f.tenant, f.employee, f.date,
        f.clock.now_date(), f.clock, evidence.half_units, evidence.review_required, evidence.snapshot).await.unwrap();
    tx.commit().await.unwrap();
}

async fn source(f: &Fixture) -> (Uuid, i64, Value) {
    let row = f.owner.query_one(sql("SELECT id,version,snapshot FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2 AND worked_date=$3",
        vec![f.tenant.into(),f.employee.into(),f.date.into()])).await.unwrap().unwrap();
    (row.try_get("", "id").unwrap(), row.try_get("", "version").unwrap(), row.try_get("", "snapshot").unwrap())
}

#[tokio::test]
#[ignore = "explicit reserved fullchain human-authority fixture and unused subject slot required"]
async fn unrelated_calendar_revision_preserves_reviewed_automatic_credit() {
    let f = Fixture::load().await;
    assert_eq!(f.record["purpose"], "human-review-v1");
    assert_eq!(f.owner.query_one(sql("SELECT count(*)::bigint AS n FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2",vec![f.tenant.into(),f.employee.into()])).await.unwrap().unwrap().try_get::<i64>("","n").unwrap(),0);
    scan(&f).await;
    let (id, version, snapshot) = source(&f).await;
    decide(&f.runtime, f.tenant, f.clock, EarningDecision {
        source_id: id, actor: f.actor, expected_version: version, expected_snapshot: &snapshot,
        approve: true, reason: "Reviewed attendance for synthetic subject",
    }).await.unwrap();
    scan(&f).await;
    let baseline = state(&f, id).await;
    assert_eq!(baseline["status"], "APPLIED");
    assert_eq!(baseline["credits"], 1);
    f.owner.execute(sql("UPDATE working_calendar_profile SET revision=revision+1 WHERE tenant_id=$1", vec![f.tenant.into()])).await.unwrap();
    scan(&f).await;
    assert_eq!(state(&f, id).await, baseline, "unrelated tenant revision must not reopen or rewrite reviewed credit");
    f.runtime.close().await.unwrap();
    f.owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "explicit reserved fullchain human-authority fixture and unused subject slot required"]
async fn calendarless_legacy_review_can_close_without_credit_and_reopens_on_changed_evidence() {
    let f = Fixture::load().await;
    assert_eq!(f.record["purpose"], "human-review-v1");
    assert_eq!(f.owner.query_one(sql("SELECT count(*)::bigint AS n FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2",vec![f.tenant.into(),f.employee.into()])).await.unwrap().unwrap().try_get::<i64>("","n").unwrap(),0);
    f.owner.execute(sql("UPDATE working_calendar_profile SET activation_date=$2::date+1 WHERE tenant_id=$1",vec![f.tenant.into(),f.date.into()])).await.unwrap();
    automatic::seed_candidates(&f.runtime, f.tenant, f.clock.now_date(), f.clock, 100).await.unwrap();
    let count = f.owner.query_one(sql("SELECT count(*)::bigint AS n FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2",vec![f.tenant.into(),f.employee.into()])).await.unwrap().unwrap().try_get::<i64>("","n").unwrap();
    assert_eq!(count, 0, "new pre-calendar candidates must not be generated");
    // A legacy scheduler could already have created this source before the guard existed.
    scan(&f).await;
    let (id, version, snapshot) = source(&f).await;
    let before = state(&f, id).await;
    assert_eq!(before["status"], "HR_REVIEW");
    assert_eq!(before["credits"], 0);
    let decision = |actor, expected_version| CalendarReviewClosure {
        source_id: id, actor, expected_version, expected_snapshot: &snapshot, reason: "Historical calendar evidence unavailable",
    };
    assert!(close_calendar_review(&f.runtime, f.tenant, f.clock, decision(f.actor, version + 1)).await.is_err());
    assert!(close_calendar_review(&f.runtime, f.tenant, f.clock, decision(Uuid::new_v4(), version)).await.is_err());
    let forged = json!({"calendarDay": {"activated": false}});
    assert!(close_calendar_review(&f.runtime, f.tenant, f.clock, CalendarReviewClosure {
        source_id: id, actor: f.actor, expected_version: version, expected_snapshot: &forged,
        reason: "Historical calendar evidence unavailable",
    }).await.is_err());
    assert!(close_calendar_review(&f.runtime, Uuid::new_v4(), f.clock, decision(f.actor, version)).await.is_err());
    f.owner.execute(sql("UPDATE permission_scope SET scope_type='TEAM' WHERE tenant_id=$1 AND id=$2", vec![f.tenant.into(),f.scope.into()])).await.unwrap();
    assert!(close_calendar_review(&f.runtime, f.tenant, f.clock, decision(f.actor, version)).await.is_err());
    f.owner.execute(sql("UPDATE permission_scope SET scope_type='ALL' WHERE tenant_id=$1 AND id=$2", vec![f.tenant.into(),f.scope.into()])).await.unwrap();
    assert_eq!(state(&f, id).await, before);
    close_calendar_review(&f.runtime, f.tenant, f.clock, decision(f.actor, version)).await.unwrap();
    let closed = state(&f, id).await;
    assert_eq!(closed["status"], "REJECTED");
    assert_eq!(closed["credits"], 0);
    assert_eq!(closed["humanEvents"], 1);
    scan(&f).await;
    assert_eq!(state(&f, id).await, closed);
    f.owner.execute(sql("UPDATE working_calendar_profile SET revision=revision+1 WHERE tenant_id=$1",vec![f.tenant.into()])).await.unwrap();
    scan(&f).await;
    assert_eq!(state(&f, id).await, closed, "tenant-wide revision alone must preserve the closure");
    f.owner.execute(sql("UPDATE attendance SET check_out_time='16:00',updated_at=NOW() WHERE tenant_id=$1 AND employee_id=$2 AND work_date=$3",vec![f.tenant.into(),f.employee.into(),f.date.into()])).await.unwrap();
    scan(&f).await;
    let changed = state(&f, id).await;
    assert_eq!(changed["status"], "HR_REVIEW");
    assert_eq!(changed["credits"], 0);
    assert_eq!(changed["humanEvents"], 1);
    f.runtime.close().await.unwrap();
    f.owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "explicit reserved fullchain comp-off receipt and unused subject slot required"]
async fn evidence_failure_clears_pending_units_atomically_and_is_idempotent() {
    let f = Fixture::load().await;
    assert_eq!(f.record["purpose"], "evidence-failure-v1", "failure test requires its restricted projection");
    let source = Uuid::new_v4();
    let existing = f.owner.query_one(sql(
        "SELECT count(*)::bigint AS n FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2 AND worked_date=$3",
        vec![f.tenant.into(), f.employee.into(), f.date.into()],
    )).await.unwrap().unwrap().try_get::<i64>("", "n").unwrap();
    assert_eq!(existing, 0, "the reserved subject/date must be unused");
    f.owner.execute(sql(
        "INSERT INTO comp_off_auto_source(id,tenant_id,employee_id,worked_date,snapshot,status,pending_units) VALUES($1,$2,$3,$4,$5,'PENDING_APPROVAL',1)",
        vec![source.into(), f.tenant.into(), f.employee.into(), f.date.into(), json!({"workedMinutes":480}).into()],
    )).await.unwrap();

    automatic::record_evidence_failure(&f.runtime, f.tenant, f.employee, f.date).await.unwrap();
    automatic::record_evidence_failure(&f.runtime, f.tenant, f.employee, f.date).await.unwrap();
    let row = f.owner.query_one(sql(
        "SELECT s.status,s.pending_units,s.version,(SELECT count(*) FROM comp_off_auto_event e WHERE e.source_id=s.id) AS events,(SELECT count(*) FROM comp_off_credit c WHERE c.auto_source_id=s.id) AS credits FROM comp_off_auto_source s WHERE s.tenant_id=$1 AND s.id=$2",
        vec![f.tenant.into(), source.into()],
    )).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "HR_REVIEW");
    assert_eq!(row.try_get::<rust_decimal::Decimal>("", "pending_units").unwrap(), rust_decimal::Decimal::ZERO);
    assert_eq!(row.try_get::<i64>("", "events").unwrap(), 1);
    assert_eq!(row.try_get::<i64>("", "credits").unwrap(), 0);
    f.runtime.close().await.unwrap();
    f.owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "explicit reserved fullchain comp-off receipt and unused subject slot required"]
async fn current_earning_authority_survives_no_revoke_deactivate_or_scope_race() {
    let f = Fixture::load().await;
    assert_eq!(f.record["purpose"], "human-review-v1", "human authority test requires guarded fixture");
    restore(&f).await;
    assert_eq!(f.owner.query_one(sql("SELECT count(*)::bigint AS n FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2",vec![f.tenant.into(),f.employee.into()])).await.unwrap().unwrap().try_get::<i64>("","n").unwrap(),0,"choose an unused receipt-bound subject; retained financial evidence is never reset");
    let tx = f
        .runtime
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadWrite),
        )
        .await
        .unwrap();
    automatic::lock_employee_for_reconciliation(&tx, f.tenant, f.employee)
        .await
        .unwrap();
    let evidence = kabipay_attendance::comp_off_evidence::read_evidence(
        &tx,
        f.tenant,
        f.employee,
        f.date,
        f.clock,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(evidence.half_units, Some(2));
    assert!(!evidence.review_required);
    automatic::reconcile_evidence_in_transaction(
        &tx,
        f.tenant,
        f.employee,
        f.date,
        f.clock.now_date(),
        f.clock,
        evidence.half_units,
        evidence.review_required,
        evidence.snapshot,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let row = f.owner.query_one(sql("SELECT id,version,snapshot,status FROM comp_off_auto_source WHERE tenant_id=$1 AND employee_id=$2",vec![f.tenant.into(),f.employee.into()])).await.unwrap().unwrap();
    assert_eq!(
        row.try_get::<String>("", "status").unwrap(),
        "PENDING_APPROVAL"
    );
    let source: Uuid = row.try_get("", "id").unwrap();
    let version: i64 = row.try_get("", "version").unwrap();
    let snapshot: Value = row.try_get("", "snapshot").unwrap();
    let untouched = state(&f, source).await;
    let pid: i32 = f
        .runtime
        .query_one(sql("SELECT pg_backend_pid() AS pid", vec![]))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "pid")
        .unwrap();
    let mut denials = Vec::new();
    for (change, approve) in [
        ("revoke", true),
        ("deactivate", true),
        ("scope", false),
        ("role", false),
    ] {
        restore(&f).await;
        let business = f.owner.begin().await.unwrap();
        business
            .query_one(sql(
                "SELECT id FROM employee WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
                vec![f.tenant.into(), f.employee.into()],
            ))
            .await
            .unwrap();
        let revoker = f.owner.begin().await.unwrap();
        revoker
            .execute(sql(
                "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
                vec![format!("company-account-admin:{}", f.tenant).into()],
            ))
            .await
            .unwrap();
        match change {
            "revoke" => revoker
                .execute(sql(
                    "DELETE FROM user_role WHERE user_id=$1 AND role_id=$2",
                    vec![f.actor.into(), f.role.into()],
                ))
                .await
                .unwrap(),
            "deactivate" => revoker
                .execute(sql(
                    "UPDATE \"user\" SET is_active=false WHERE tenant_id=$1 AND id=$2",
                    vec![f.tenant.into(), f.actor.into()],
                ))
                .await
                .unwrap(),
            "scope" => revoker
                .execute(sql(
                    "UPDATE permission_scope SET scope_type='SELF' WHERE tenant_id=$1 AND id=$2",
                    vec![f.tenant.into(), f.scope.into()],
                ))
                .await
                .unwrap(),
            "role" => revoker
                .execute(sql(
                    "UPDATE role SET is_deleted=true WHERE tenant_id=$1 AND id=$2",
                    vec![f.tenant.into(), f.role.into()],
                ))
                .await
                .unwrap(),
            _ => unreachable!(),
        };
        let (db, tenant, actor, clock, observed) = (
            f.runtime.clone(),
            f.tenant,
            f.actor,
            f.clock,
            snapshot.clone(),
        );
        let worker = tokio::spawn(async move {
            decide(
                &db,
                tenant,
                clock,
                EarningDecision {
                    source_id: source,
                    actor,
                    expected_version: version,
                    expected_snapshot: &observed,
                    approve,
                    reason: "Owned current-authority race",
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(10),async {
            loop {
                let waiting = f.owner.query_one(sql("SELECT cardinality(pg_blocking_pids($1))>0 AS waiting",vec![pid.into()])).await.unwrap().unwrap().try_get::<bool>("","waiting").unwrap();
                if waiting {break;}
                assert!(!worker.is_finished(),"decision completed before the deterministic authority/business contention barrier");
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }).await.expect("decision did not reach its real PostgreSQL lock wait");
        revoker.commit().await.unwrap();
        business.rollback().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), worker)
            .await
            .unwrap()
            .unwrap();
        assert!(
            result.as_ref().err().is_some_and(closed),
            "{change} must deny after its commit, received {result:?}"
        );
        assert_eq!(
            state(&f, source).await,
            untouched,
            "{change} must create no credit/event or refresh source evidence"
        );
        denials.push(json!({"change":change,"approve":approve,"denied":true}));
    }
    restore(&f).await;
    decide(
        &f.runtime,
        f.tenant,
        f.clock,
        EarningDecision {
            source_id: source,
            actor: f.actor,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: true,
            reason: "Current independently authorized earning",
        },
    )
    .await
    .unwrap();
    let after = state(&f, source).await;
    assert_eq!(after["status"], "APPLIED");
    assert_eq!(after["credits"], 1);
    assert_eq!(after["humanEvents"], 1);
    let event = f.owner.query_one(sql("SELECT actor_user_id,delta_units FROM comp_off_auto_event WHERE source_id=$1 AND actor_user_id IS NOT NULL",vec![source.into()])).await.unwrap().unwrap();
    assert_eq!(event.try_get::<Uuid>("", "actor_user_id").unwrap(), f.actor);
    assert_eq!(
        event
            .try_get::<rust_decimal::Decimal>("", "delta_units")
            .unwrap(),
        rust_decimal::Decimal::ONE
    );
    std::fs::write(f.directory.join(format!("acceptance-slot{}.json",f.slot)),serde_json::to_vec_pretty(&json!({"kind":"owned-comp-off-authority-acceptance-v1","fixture":f.record,"source":source,"denials":denials,"positive":after,"result":"GREEN"})).unwrap()).unwrap();
    f.runtime.close().await.unwrap();
    f.owner.close().await.unwrap();
}
