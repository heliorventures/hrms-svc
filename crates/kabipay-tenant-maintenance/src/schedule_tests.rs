//! Real dispatch entry point with an observable database boundary. No live DSN.
use super::*;
use sea_orm::{
    entity::prelude::async_trait, Database, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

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
