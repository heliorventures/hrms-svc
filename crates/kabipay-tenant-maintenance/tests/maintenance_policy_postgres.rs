//! Explicitly isolated SQL proof for operator admission and lease acknowledgements.
#[path = "../src/reconciliation_cron.rs"]
mod reconciliation_cron;
#[path = "../src/schedule_store.rs"]
mod schedule_store;

use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use uuid::Uuid;

#[derive(Debug)]
struct DelayedClaimResponse;

#[sea_orm::entity::prelude::async_trait::async_trait]
impl sea_orm::ProxyDatabaseTrait for DelayedClaimResponse {
    async fn query(&self, statement: Statement) -> Result<Vec<sea_orm::ProxyRow>, sea_orm::DbErr> {
        use std::collections::BTreeMap;
        if statement.sql.starts_with("SELECT job_kind,wake_generation") {
            return Ok(vec![sea_orm::ProxyRow::new(BTreeMap::from([
                ("job_kind".into(), "attendance".into()),
                ("wake_generation".into(), 0_i64.into()),
            ]))]);
        }
        // PostgreSQL produced admitted_at before the network response. A
        // response crossing the next minute must count toward completion time.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        Ok(vec![sea_orm::ProxyRow::new(BTreeMap::from([
            ("job_kind".into(), "attendance".into()),
            ("wake_generation".into(), 0_i64.into()),
            ("attempts".into(), 1_i32.into()),
            ("continuation".into(), Option::<Uuid>::None.into()),
            (
                "admitted_at".into(),
                "2026-12-07T12:59:59.950Z"
                    .parse::<chrono::DateTime<chrono::Utc>>()
                    .unwrap()
                    .into(),
            ),
        ]))])
    }

    async fn execute(&self, _: Statement) -> Result<sea_orm::ProxyExecResult, sea_orm::DbErr> {
        panic!("claim response regression must not acknowledge or perform domain writes")
    }
}

#[tokio::test]
async fn database_response_latency_cannot_schedule_an_already_elapsed_cron_minute() {
    let db = Database::connect_proxy(
        DbBackend::Postgres,
        std::sync::Arc::new(Box::new(DelayedClaimResponse)),
    )
    .await
    .unwrap();
    let claim = schedule_store::claim_enabled(&db, Uuid::new_v4(), &["attendance".into()])
        .await
        .unwrap()
        .unwrap();
    let cron = reconciliation_cron::ReconciliationCron::parse("* * * * *").unwrap();
    assert_eq!(
        cron.next_after(claim.completion_reference().unwrap()),
        Some("2026-12-07T13:01:00Z".parse().unwrap()),
        "the 13:00 slot elapsed during the database response"
    );
}

async fn fixture() -> DatabaseConnection {
    let url = std::env::var("PRIVATE_LEGACY_TEST_DATABASE_URL")
        .expect("explicit disposable fixture URL required");
    assert!(
        url.starts_with("postgresql://private_fixture:private_fixture@127.0.0.1:")
            && url.ends_with("/private_retirement_fixture"),
        "refusing a non-fixture database"
    );
    let mut options = ConnectOptions::new(url);
    options.max_connections(1).min_connections(1);
    let db = Database::connect(options).await.unwrap();
    db.execute_unprepared(r#"CREATE TEMP TABLE maintenance_schedule (
        tenant_id uuid, job_kind text, next_due_at timestamptz NOT NULL DEFAULT clock_timestamp(),
        next_domain_due_at timestamptz, wake_generation bigint NOT NULL DEFAULT 0,
        claimed_generation bigint NOT NULL DEFAULT 0, lease_token uuid, lease_until timestamptz,
        attempts integer NOT NULL DEFAULT 0, last_started_at timestamptz,
        last_completed_at timestamptz, last_outcome text, permanent_hold boolean NOT NULL DEFAULT false,
        continuation uuid, PRIMARY KEY(tenant_id,job_kind))"#).await.unwrap();
    db
}

#[tokio::test]
#[ignore = "requires explicit disposable PRIVATE_LEGACY_TEST_DATABASE_URL"]
async fn disabled_oldest_row_cannot_starve_enabled_job_and_reenable_keeps_wake_and_hold() {
    let db = fixture().await;
    let tenant = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO maintenance_schedule(tenant_id,job_kind,next_due_at,wake_generation) VALUES($1,'offboarding',clock_timestamp()-interval '1 hour',7),($1,'attendance',clock_timestamp()-interval '1 minute',0)", [tenant.into()])).await.unwrap();
    let claim = schedule_store::claim_enabled(&db, tenant, &["attendance".into()])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        claim.job, "attendance",
        "disabled oldest work consumed the only admission"
    );
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT wake_generation,attempts,lease_token FROM maintenance_schedule WHERE tenant_id=$1 AND job_kind='offboarding'", [tenant.into()])).await.unwrap().unwrap();
    assert_eq!(row.try_get::<i64>("", "wake_generation").unwrap(), 7);
    assert_eq!(row.try_get::<i32>("", "attempts").unwrap(), 0);
    assert!(row
        .try_get::<Option<Uuid>>("", "lease_token")
        .unwrap()
        .is_none());
    let enabled = schedule_store::claim_enabled(&db, tenant, &["offboarding".into()])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(enabled.generation, 7);
    schedule_store::acknowledge(&db, tenant, &enabled, 300, "HELD", true, None, None, None)
        .await
        .unwrap();
    assert!(
        schedule_store::claim_enabled(&db, tenant, &["offboarding".into()])
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn all_disabled_jobs_require_no_database_connection() {
    assert!(
        schedule_store::claim_enabled(&DatabaseConnection::Disconnected, Uuid::new_v4(), &[])
            .await
            .unwrap()
            .is_none()
    );
}
