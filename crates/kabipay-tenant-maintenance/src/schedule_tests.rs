//! Real dispatch entry point with an observable database boundary. No live DSN.
use super::*;
use sea_orm::{
    entity::prelude::async_trait, Database, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[test]
fn nonurgent_reconciliation_preserves_nearer_domain_deadlines() {
    assert_eq!(NONURGENT_RECONCILE_SECONDS, 900);
    assert_eq!(hint_seconds(None, NONURGENT_RECONCILE_SECONDS), 900);
    assert_eq!(
        hint_seconds(
            Some(Utc::now() + chrono::Duration::hours(1)),
            NONURGENT_RECONCILE_SECONDS
        ),
        900
    );
    let near = hint_seconds(
        Some(Utc::now() + chrono::Duration::seconds(60)),
        NONURGENT_RECONCILE_SECONDS,
    );
    assert!((58..=60).contains(&near));
    assert_eq!(
        hint_seconds(
            Some(Utc::now() - chrono::Duration::seconds(1)),
            NONURGENT_RECONCILE_SECONDS
        ),
        1
    );
    let due = Utc::now() + chrono::Duration::seconds(60);
    let outcome = Outcome::idle(NONURGENT_RECONCILE_SECONDS).hint(Some(due));
    assert_eq!(outcome.domain_due, Some(due));
    let inventory = MaintenancePolicy::default().inventory(60, 5000);
    for job in [
        "performance_cycles",
        "performance_deadlines",
        "company_upload_expiry",
        "video_upload_expiry",
    ] {
        let entry = inventory["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["job"] == job)
            .unwrap();
        assert_eq!(entry["reconciliationSeconds"], 900);
    }
}

#[derive(Debug, Default, Clone)]
struct IdleDiscovery {
    reads: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl ProxyDatabaseTrait for IdleDiscovery {
    async fn query(&self, statement: Statement) -> Result<Vec<ProxyRow>, DbErr> {
        assert!(
            statement.sql.starts_with("SELECT job_kind,wake_generation"),
            "idle discovery executed domain SQL: {}",
            statement.sql
        );
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(vec![])
    }
    async fn execute(&self, _: Statement) -> Result<ProxyExecResult, DbErr> {
        panic!("idle discovery must not write")
    }
}

#[tokio::test]
async fn idle_company_does_not_resolve_source_load_entitlements_or_observe_business_clock() {
    let fixture = IdleDiscovery::default();
    let db = Database::connect_proxy(DbBackend::Postgres, Arc::new(Box::new(fixture.clone())))
        .await
        .unwrap();
    let ops = DatabaseConnection::Disconnected;
    let fallback = TenantDbConfig {
        db_host: "unused".into(),
        db_port: 1,
        db_name: "unused".into(),
        db_user: "unused".into(),
        db_password: "synthetic-unused".into(),
        schema_name: "unused".into(),
    };
    for _ in 0..100 {
        run_company(
            Uuid::from_u128(1),
            db.clone(),
            ops.clone(),
            TenantDbCache::new(),
            fallback.clone(),
            Duration::from_secs(60),
            Arc::new(MaintenancePolicy::default()),
        )
        .await
        .unwrap();
    }
    assert_eq!(fixture.reads.load(Ordering::Relaxed), 100);
}

#[test]
fn completed_celebration_work_does_not_move_precise_delivery_or_burst_after_delay() {
    assert_eq!(
        delivery_seconds(
            Some(Duration::from_secs(60)),
            Duration::from_secs(59),
            Duration::from_secs(3600)
        ),
        1
    );
    assert_eq!(
        delivery_seconds(
            Some(Duration::from_secs(60)),
            Duration::from_secs(65),
            Duration::from_secs(3600)
        ),
        0
    );
    assert_eq!(
        delivery_seconds(None, Duration::from_secs(59), Duration::from_secs(60)),
        60
    );
}
