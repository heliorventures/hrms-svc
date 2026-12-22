//! Bounded orchestration across the tenant's explicitly authorized source services.
use chrono::Utc;
use kabipay_common::{tenant_business_clock::TenantBusinessClock, KabiPayError, KabiPayResult};
use sea_orm::{
    AccessMode, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend,
    IsolationLevel, Statement, TransactionTrait,
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct CompOffBatch {
    pub next_cursor: Option<Uuid>,
    pub failed: u64,
}

pub(crate) async fn comp_off(
    db: &DatabaseConnection,
    tenant: Uuid,
    clock: TenantBusinessClock,
    after: Option<Uuid>,
) -> KabiPayResult<CompOffBatch> {
    let today = clock.now_date();
    kabipay_leave::services::comp_off_automatic::seed_candidates(db, tenant, today, clock, 100)
        .await?;
    let rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,employee_id,worked_date FROM comp_off_auto_source WHERE tenant_id=$1 AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT 25",
        vec![tenant.into(),after.into()])).await?;
    let mut result = CompOffBatch::default();
    for row in &rows {
        let employee = row.try_get("", "employee_id")?;
        let date = row.try_get("", "worked_date")?;
        if collect_and_reconcile(db, tenant, employee, date, today, clock)
            .await
            .is_err()
        {
            result.failed += 1;
            tracing::warn!(tenant_id=%tenant,employee_id=%employee,work_date=%date,"Automatic comp-off reconciliation requires retry");
        }
    }
    if rows.len() == 25 {
        result.next_cursor = rows.last().map(|row| row.try_get("", "id")).transpose()?;
    }
    Ok(result)
}

async fn begin_evidence_transaction(db: &DatabaseConnection) -> KabiPayResult<DatabaseTransaction> {
    Ok(db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadWrite),
        )
        .await?)
}

async fn collect_and_reconcile(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    date: chrono::NaiveDate,
    today: chrono::NaiveDate,
    clock: TenantBusinessClock,
) -> KabiPayResult<()> {
    let txn = begin_evidence_transaction(db).await?;
    kabipay_leave::services::comp_off_automatic::lock_employee_for_reconciliation(
        &txn, tenant, employee,
    )
    .await?;
    let evidence = match kabipay_attendance::comp_off_evidence::read_evidence(
        &txn,
        tenant,
        employee,
        date,
        clock,
        Utc::now(),
    )
    .await
    {
        Ok(evidence) => evidence,
        Err(error) => {
            txn.rollback().await?;
            // Database conflicts and outages are retryable and must not be
            // misrepresented as a human-reviewed evidence discrepancy.
            if !matches!(
                &error,
                KabiPayError::Database(_) | KabiPayError::TenantDatabaseUnavailable(_)
            ) {
                kabipay_leave::services::comp_off_automatic::record_evidence_failure(
                    db, tenant, employee, date,
                )
                .await?;
            }
            return Err(error);
        }
    };
    kabipay_leave::services::comp_off_automatic::reconcile_evidence_in_transaction(
        &txn,
        tenant,
        employee,
        date,
        today,
        clock,
        evidence.half_units,
        evidence.review_required,
        evidence.snapshot,
    )
    .await?;
    txn.commit().await?;
    Ok(())
}
#[cfg(test)]
#[path = "../../kabipay-common/tests/support/owned_email.rs"]
mod owned_snapshot_fixture;
#[cfg(test)]
mod snapshot_race_tests {
    use super::owned_snapshot_fixture as owned;
    use super::*;
    use sea_orm::TransactionTrait;

    #[tokio::test]
    #[ignore = "requires owned isolated PostgreSQL fixture"]
    async fn concurrent_manual_claim_guard_forces_stale_snapshot_to_retry() {
        let fixture = owned::OwnedEmailFixture::load();
        let owner = fixture.connect("fixture_owner").await;
        let schema = format!("comp_off_guard_{}", Uuid::new_v4().simple());
        let sql = |text: String| Statement::from_string(DbBackend::Postgres, text);
        let tenant = Uuid::new_v4();
        let employee = Uuid::new_v4();
        owner
            .execute(sql(format!("CREATE SCHEMA {schema}")))
            .await
            .unwrap();
        owner.execute(sql(format!("CREATE TABLE {schema}.employee(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,is_deleted boolean NOT NULL)"))).await.unwrap();
        owner.execute(sql(format!("CREATE TABLE {schema}.comp_off_employee_guard(tenant_id uuid NOT NULL,employee_id uuid NOT NULL,version bigint NOT NULL,PRIMARY KEY(tenant_id,employee_id))"))).await.unwrap();
        owner
            .execute(sql(format!(
                "INSERT INTO {schema}.employee VALUES ('{employee}','{tenant}',false)"
            )))
            .await
            .unwrap();
        owner
            .execute(sql(format!(
                "INSERT INTO {schema}.comp_off_employee_guard VALUES ('{tenant}','{employee}',1)"
            )))
            .await
            .unwrap();
        let manual = owner.begin().await.unwrap();
        manual
            .execute(sql(format!("SET LOCAL search_path TO {schema}")))
            .await
            .unwrap();
        kabipay_leave::services::comp_off_automatic::lock_employee_for_reconciliation(
            &manual, tenant, employee,
        )
        .await
        .unwrap();
        let connection = owner.clone();
        let worker_schema = schema.clone();
        let (ready, wait) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            let txn = begin_evidence_transaction(&connection).await.unwrap();
            txn.execute(Statement::from_string(
                DbBackend::Postgres,
                format!("SET LOCAL search_path TO {worker_schema}"),
            ))
            .await
            .unwrap();
            txn.query_one(Statement::from_string(
                DbBackend::Postgres,
                format!("SELECT id FROM employee WHERE id='{employee}'"),
            ))
            .await
            .unwrap();
            ready.send(()).unwrap();
            let locked =
                kabipay_leave::services::comp_off_automatic::lock_employee_for_reconciliation(
                    &txn, tenant, employee,
                )
                .await;
            txn.rollback().await.unwrap();
            locked.is_err()
        });
        wait.await.unwrap();
        manual.commit().await.unwrap();
        assert!(
            worker.await.unwrap(),
            "stale snapshot must not proceed to credit"
        );
        owner
            .execute(sql(format!("DROP SCHEMA {schema} CASCADE")))
            .await
            .unwrap();
    }
    #[tokio::test]
    #[ignore = "requires owned isolated PostgreSQL fixture"]
    async fn evidence_transaction_does_not_mix_concurrent_calendar_and_attendance() {
        let fixture = owned::OwnedEmailFixture::load();
        let owner = fixture.connect("fixture_owner").await;
        let schema = format!("comp_off_snapshot_{}", Uuid::new_v4().simple());
        let statement = |sql: String| Statement::from_string(DbBackend::Postgres, sql);
        owner
            .execute(statement(format!("CREATE SCHEMA {schema}")))
            .await
            .unwrap();
        owner.execute(statement(format!("CREATE TABLE {schema}.source (id integer primary key, calendar_revision integer NOT NULL, worked_minutes integer NOT NULL)"))).await.unwrap();
        owner
            .execute(statement(format!(
                "INSERT INTO {schema}.source VALUES (1,1,240)"
            )))
            .await
            .unwrap();
        let txn = begin_evidence_transaction(&owner).await.unwrap();
        let first = txn
            .query_one(statement(format!(
                "SELECT calendar_revision FROM {schema}.source WHERE id=1"
            )))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.try_get::<i32>("", "calendar_revision").unwrap(), 1);
        owner
            .execute(statement(format!(
                "UPDATE {schema}.source SET calendar_revision=2,worked_minutes=480 WHERE id=1"
            )))
            .await
            .unwrap();
        let second = txn
            .query_one(statement(format!(
                "SELECT worked_minutes FROM {schema}.source WHERE id=1"
            )))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second.try_get::<i32>("", "worked_minutes").unwrap(), 240);
        txn.rollback().await.unwrap();
        owner
            .execute(statement(format!("DROP SCHEMA {schema} CASCADE")))
            .await
            .unwrap();
    }
}
