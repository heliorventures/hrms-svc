//! Accrual posting against an owned PostgreSQL database with real tenant migrations.
//! The fixture supplies employee confirmation state; employee lifecycle APIs are tested separately.
//! Launch each ignored test with its exact filter and its own freshly provisioned fixture JSON.
#[path = "../../kabipay-common/tests/support/owned_email.rs"]
#[allow(dead_code)]
mod owned;

use chrono::NaiveDate;
use kabipay_db_entities::tenant::d0011_leave::leave_balance;
use kabipay_leave::services::policy_accrual::{self, AccrualOutcome};
use owned::OwnedEmailFixture;
use rust_decimal::Decimal;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, QueryFilter,
    Statement,
};
use std::time::Duration;
use uuid::Uuid;

struct AccrualCase {
    db: DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    leave_type: Uuid,
}

fn date(value: &str) -> NaiveDate {
    value.parse().expect("valid literal fixture date")
}

impl AccrualCase {
    async fn create(database: &str, joining: NaiveDate, carry_cap: Option<i32>) -> Self {
        let fixture = OwnedEmailFixture::load();
        let db = fixture.connect("fixture_owner").await;
        // No ORM-created substitutes or changed defaults: the owned database must
        // already contain the actual 0138 ledger and probation lifecycle migration.
        let location = db
            .query_one(Statement::from_string(
                DbBackend::Postgres,
                "SELECT current_schema() AS name,current_database() AS database".to_owned(),
            ))
            .await
            .unwrap()
            .unwrap();
        let schema: String = location.try_get("", "name").unwrap();
        assert_eq!(schema, "tenant_fixture");
        let actual_database: String = location.try_get("", "database").unwrap();
        assert_eq!(
            actual_database, database,
            "each accrual scenario requires its own owned database and exact test filter"
        );
        let receipts = db
            .query_all(Statement::from_string(
                DbBackend::Postgres,
                "SELECT format('%I.%I',schemaname,tablename) AS name FROM pg_catalog.pg_tables WHERE schemaname=current_schema() AND (tablename='databasechangelog' OR tablename LIKE '%\\_databasechangelog' ESCAPE '\\')".to_owned(),
            ))
            .await
            .unwrap();
        assert_eq!(
            receipts.len(),
            1,
            "one tenant migration receipt table required"
        );
        let receipt_table: String = receipts[0].try_get("", "name").unwrap();
        let migrations: i64 = db
            .query_one(Statement::from_string(
                DbBackend::Postgres,
                format!("SELECT COUNT(*) AS n FROM {receipt_table} WHERE id IN ('0138-001-probation-lifecycle','0138-002-leave-accrual-ledger')"),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap();
        assert_eq!(
            migrations, 2,
            "the owned fixture requires actual migration 0138"
        );
        let registrations = db
            .query_all(Statement::from_string(
                DbBackend::Postgres,
                "SELECT tenant_id FROM tenant_email_settings".to_owned(),
            ))
            .await
            .unwrap();
        assert_eq!(
            registrations.len(),
            1,
            "one registered fixture tenant required"
        );
        let tenant: Uuid = registrations[0].try_get("", "tenant_id").unwrap();
        let existing = db
            .query_one(Statement::from_string(
                DbBackend::Postgres,
                "SELECT (SELECT COUNT(*) FROM employee) AS employees,(SELECT COUNT(*) FROM leave_policy) AS policies".to_owned(),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            existing.try_get::<i64>("", "employees").unwrap(),
            0,
            "use a fresh dedicated owned fixture for this scenario"
        );
        assert_eq!(
            existing.try_get::<i64>("", "policies").unwrap(),
            0,
            "an existing tenant policy would affect the batch scope"
        );
        let case = Self {
            db,
            tenant,
            employee: Uuid::new_v4(),
            leave_type: Uuid::new_v4(),
        };
        case.db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO employee (id,tenant_id,employee_code,first_name,last_name,status,date_of_joining) VALUES ($1,$2,$3,'Owned','Accrual','PROBATION',$4)",
                [case.employee.into(), case.tenant.into(), format!("ACCRUAL_{}", case.employee.simple()).into(), joining.into()],
            ))
            .await
            .unwrap();
        case.db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO leave_type (id,tenant_id,name,code,is_paid,carry_forward,max_carry_forward_days) VALUES ($1,$2,'Owned monthly leave',$3,true,$4,$5)",
                [
                    case.leave_type.into(),
                    case.tenant.into(),
                    format!("ACCRUAL_{}", case.leave_type.simple()).into(),
                    carry_cap.is_some().into(),
                    carry_cap.into(),
                ],
            ))
            .await
            .unwrap();
        case.db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO leave_policy (id,tenant_id,leave_type_id,applicable_to,accrual_frequency,accrual_days,created_at,updated_at) VALUES ($1,$2,$3,'ALL','MONTHLY',1.5,'2025-01-01T00:00:00Z','2025-01-01T00:00:00Z')",
                [Uuid::new_v4().into(), case.tenant.into(), case.leave_type.into()],
            ))
            .await
            .unwrap();
        case
    }

    async fn confirm_fixture_employee(&self, effective_date: NaiveDate) {
        // Establish the persisted result of an HR-confirmed lifecycle action.
        // Keeping status PROBATION verifies that the release uses confirmation
        // provenance rather than an unrelated employment status transition.
        let updated = self.db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE employee SET confirmation_date=$3,confirmation_provenance='HR_CONFIRMED',probation_revision=probation_revision+1 WHERE tenant_id=$1 AND id=$2",
                [self.tenant.into(), self.employee.into(), effective_date.into()],
            ))
            .await
            .unwrap();
        assert_eq!(updated.rows_affected(), 1);
    }

    async fn provision(&self, year: i32, today: NaiveDate) -> Vec<AccrualOutcome> {
        policy_accrual::run_batch(&self.db, self.tenant, year, today, None, 10)
            .await
            .expect("owned accrual batch")
    }

    async fn balance(&self, year: i32) -> leave_balance::Model {
        let balances = leave_balance::Entity::find()
            .filter(leave_balance::Column::TenantId.eq(self.tenant))
            .filter(leave_balance::Column::EmployeeId.eq(self.employee))
            .filter(leave_balance::Column::LeaveTypeId.eq(self.leave_type))
            .filter(leave_balance::Column::Year.eq(year))
            .all(&self.db)
            .await
            .unwrap();
        assert_eq!(balances.len(), 1, "one persisted balance for the year");
        balances.into_iter().next().unwrap()
    }

    async fn periods(&self) -> Vec<(NaiveDate, Decimal, String, i32)> {
        self.db
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT period_start,days,source,confirmation_revision FROM leave_accrual_period WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 ORDER BY period_start",
                [self.tenant.into(), self.employee.into(), self.leave_type.into()],
            ))
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.try_get("", "period_start").unwrap(),
                    row.try_get("", "days").unwrap(),
                    row.try_get("", "source").unwrap(),
                    row.try_get("", "confirmation_revision").unwrap(),
                )
            })
            .collect()
    }

    async fn auxiliary_counts(&self) -> (i64, i64, i64) {
        let row = self.db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT (SELECT COUNT(*) FROM leave_accrual_adjustment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3) AS adjustments,(SELECT COUNT(*) FROM leave_carry_transfer WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3) AS transfers,(SELECT COUNT(*) FROM leave_carry_transfer_event WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3) AS carry_events",
                [self.tenant.into(), self.employee.into(), self.leave_type.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        (
            row.try_get("", "adjustments").unwrap(),
            row.try_get("", "transfers").unwrap(),
            row.try_get("", "carry_events").unwrap(),
        )
    }

    fn successful_update_count(&self, outcomes: &[AccrualOutcome]) -> u32 {
        assert_eq!(outcomes.len(), 1, "the fixture has one eligible employee");
        assert_eq!(outcomes[0].employee_id, self.employee);
        assert!(outcomes[0].review.is_none(), "{outcomes:?}");
        outcomes[0].balances_updated
    }

    fn assert_outcome(&self, outcomes: &[AccrualOutcome], updated: u32) {
        assert_eq!(self.successful_update_count(outcomes), updated);
    }
}

fn assert_balance(
    row: &leave_balance::Model,
    entitled: Decimal,
    carried: Decimal,
    available: Decimal,
) {
    assert_eq!(row.entitled_days, entitled);
    assert_eq!(row.carried_forward_days, carried);
    assert_eq!(row.balance_days, available);
    assert_eq!(row.used_days, Decimal::ZERO);
    assert_eq!(row.pending_days, Decimal::ZERO);
}

#[tokio::test]
#[ignore = "requires guarded owned PostgreSQL fixture with actual tenant migrations through 0138"]
async fn confirmation_posts_joining_months_once_under_concurrent_provisioning() {
    let case =
        AccrualCase::create("company_email_timesheet_fixture", date("2026-06-01"), None).await;

    let held = case.provision(2026, date("2026-08-31")).await;
    case.assert_outcome(&held, 1);
    let opening = case.balance(2026).await;
    assert_balance(&opening, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    assert!(case.periods().await.is_empty());

    // An imported/unverified date must not release probation accrual.
    case.db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE employee SET confirmation_date=$3 WHERE tenant_id=$1 AND id=$2",
            [
                case.tenant.into(),
                case.employee.into(),
                date("2026-09-01").into(),
            ],
        ))
        .await
        .unwrap();
    let unverified = case.provision(2026, date("2026-09-01")).await;
    case.assert_outcome(&unverified, 0);
    assert_balance(
        &case.balance(2026).await,
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
    );
    assert!(case.periods().await.is_empty());

    case.confirm_fixture_employee(date("2026-09-01")).await;
    let (a, b) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            case.provision(2026, date("2026-09-01")),
            case.provision(2026, date("2026-09-01"))
        )
    })
    .await
    .expect("concurrent accrual transactions must finish");
    assert_eq!(
        case.successful_update_count(&a) + case.successful_update_count(&b),
        1
    );
    let released = case.balance(2026).await;
    assert_eq!(released.id, opening.id);
    assert_balance(
        &released,
        Decimal::new(60, 1),
        Decimal::ZERO,
        Decimal::new(60, 1),
    );
    assert_eq!(
        case.periods().await,
        vec![
            (date("2026-06-01"), Decimal::new(15, 1), "POSTED".into(), 1),
            (date("2026-07-01"), Decimal::new(15, 1), "POSTED".into(), 1),
            (date("2026-08-01"), Decimal::new(15, 1), "POSTED".into(), 1),
            (date("2026-09-01"), Decimal::new(15, 1), "POSTED".into(), 1),
        ]
    );
    let retry = case.provision(2026, date("2026-09-30")).await;
    case.assert_outcome(&retry, 0);
    assert_eq!(case.balance(2026).await, released);
    assert_eq!(case.auxiliary_counts().await, (0, 0, 0));

    let october = case.provision(2026, date("2026-10-01")).await;
    case.assert_outcome(&october, 1);
    assert_balance(
        &case.balance(2026).await,
        Decimal::new(75, 1),
        Decimal::ZERO,
        Decimal::new(75, 1),
    );
    let periods = case.periods().await;
    assert_eq!(periods.len(), 5);
    assert_eq!(
        periods[4],
        (date("2026-10-01"), Decimal::new(15, 1), "POSTED".into(), 1)
    );
    assert_eq!(case.auxiliary_counts().await, (0, 0, 0));
}

#[tokio::test]
#[ignore = "requires guarded owned PostgreSQL fixture with actual tenant migrations through 0138"]
async fn cross_year_confirmation_posts_prior_entitlement_and_capped_carry_once() {
    assert_cross_year_confirmation(
        "company_email_delivery_fixture",
        "2025-12-01",
        Decimal::new(15, 1),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires guarded owned PostgreSQL fixture with actual tenant migrations through 0138"]
async fn cross_year_prorated_confirmation_carries_the_fraction_once() {
    assert_cross_year_confirmation(
        "company_email_profile_fixture",
        "2025-12-15",
        Decimal::new(8226, 4),
    )
    .await;
}

async fn assert_cross_year_confirmation(database: &str, joining: &str, prior_entitlement: Decimal) {
    let case = AccrualCase::create(database, date(joining), Some(1)).await;
    let december_hold = case.provision(2025, date("2025-12-31")).await;
    case.assert_outcome(&december_hold, 1);
    let january_hold = case.provision(2026, date("2026-01-01")).await;
    case.assert_outcome(&january_hold, 1);
    assert_balance(
        &case.balance(2025).await,
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
    );
    assert_balance(
        &case.balance(2026).await,
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
    );
    assert!(case.periods().await.is_empty());
    assert_eq!(case.auxiliary_counts().await, (0, 0, 0));

    case.confirm_fixture_employee(date("2026-01-01")).await;
    for expected_updates in [1, 0] {
        let december =
            policy_accrual::run_history_batch(&case.db, case.tenant, date("2026-01-01"), None, 10)
                .await
                .unwrap();
        assert_eq!(december.year, Some(2025));
        case.assert_outcome(&december.outcomes, expected_updates);
        let cursor = december
            .next
            .expect("prior year must continue to current year");
        assert_eq!(cursor.year, 2026);
        assert!(cursor.after.is_none());
        let january = policy_accrual::run_history_batch(
            &case.db,
            case.tenant,
            date("2026-01-01"),
            Some(cursor),
            10,
        )
        .await
        .unwrap();
        assert_eq!(january.year, Some(2026));
        case.assert_outcome(&january.outcomes, expected_updates);
        assert!(january.next.is_none());
        assert_balance(
            &case.balance(2025).await,
            prior_entitlement,
            Decimal::ZERO,
            prior_entitlement,
        );
        assert_balance(
            &case.balance(2026).await,
            Decimal::new(15, 1),
            prior_entitlement.min(Decimal::ONE),
            Decimal::new(15, 1) + prior_entitlement.min(Decimal::ONE),
        );
        assert_eq!(case.auxiliary_counts().await, (0, 1, 1));
    }
    assert_eq!(
        case.periods().await,
        vec![
            (date("2025-12-01"), prior_entitlement, "POSTED".into(), 1),
            (date("2026-01-01"), Decimal::new(15, 1), "POSTED".into(), 1),
        ]
    );
    let transfer = case.db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT source_year,automated_days FROM leave_carry_transfer WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3",
            [case.tenant.into(), case.employee.into(), case.leave_type.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(transfer.try_get::<i32>("", "source_year").unwrap(), 2025);
    assert_eq!(
        transfer.try_get::<Decimal>("", "automated_days").unwrap(),
        prior_entitlement.min(Decimal::ONE)
    );
}

#[tokio::test]
#[ignore = "requires guarded owned PostgreSQL fixture with actual tenant migrations through 0138"]
async fn prorated_confirmation_preview_posting_and_review_preserve_period_amounts() {
    let case =
        AccrualCase::create("company_email_attendance_fixture", date("2026-06-15"), None).await;
    case.assert_outcome(&case.provision(2026, date("2026-08-31")).await, 1);
    assert!(case.periods().await.is_empty());
    case.confirm_fixture_employee(date("2026-09-01")).await;
    let (a, b) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            case.provision(2026, date("2026-09-01")),
            case.provision(2026, date("2026-09-01"))
        )
    })
    .await
    .expect("concurrent prorated releases must finish");
    assert_eq!(
        case.successful_update_count(&a) + case.successful_update_count(&b),
        1
    );
    assert_balance(
        &case.balance(2026).await,
        Decimal::new(53, 1),
        Decimal::ZERO,
        Decimal::new(53, 1),
    );
    let periods = case.periods().await;
    assert_eq!(periods.len(), 4);
    assert_eq!(
        periods[0],
        (date("2026-06-01"), Decimal::new(8, 1), "POSTED".into(), 1)
    );
    let preview = policy_accrual::preview(
        &case.db,
        case.tenant,
        case.employee,
        case.leave_type,
        2026,
        date("2026-09-01"),
    )
    .await
    .unwrap();
    assert_eq!(
        preview["theoreticalEarned"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::new(53, 1)
    );
    assert_eq!(
        preview["theoreticalDifference"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::ZERO
    );
    assert_eq!(
        preview["corrections"][0]["target"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::new(8, 1)
    );
    let actor = Uuid::new_v4();
    let correction = policy_accrual::reconcile_reviewed(
        &case.db,
        case.tenant,
        actor,
        case.employee,
        case.leave_type,
        2026,
        date("2026-09-01"),
        "Verify prorated period amounts",
        &preview,
    )
    .await
    .unwrap();
    assert_eq!(correction, Decimal::ZERO);
    case.confirm_fixture_employee(date("2026-09-15")).await;
    case.assert_outcome(&case.provision(2026, date("2026-09-30")).await, 0);
    assert_eq!(case.periods().await, periods);
    assert_eq!(case.auxiliary_counts().await, (0, 0, 0));

    let baseline = reviewed_prorated_opening(&case, actor).await;
    case.assert_outcome(&case.provision(2026, date("2026-09-30")).await, 1);
    assert_balance(
        &baseline.balance(2026).await,
        Decimal::new(53, 1),
        Decimal::ZERO,
        Decimal::new(53, 1),
    );
    let opening_periods = baseline.periods().await;
    assert_eq!(opening_periods.len(), 4);
    assert_eq!(opening_periods[0].0, date("2026-06-01"));
    assert_eq!(opening_periods[0].1, Decimal::new(8, 1));
    assert_eq!(opening_periods[0].2, "BASELINE");
    case.assert_outcome(&case.provision(2026, date("2026-09-30")).await, 0);
    case.assert_outcome(&case.provision(2026, date("2026-10-01")).await, 2);
    for account in [&case, &baseline] {
        assert_balance(
            &account.balance(2026).await,
            Decimal::new(68, 1),
            Decimal::ZERO,
            Decimal::new(68, 1),
        );
    }
}

async fn reviewed_prorated_opening(case: &AccrualCase, actor: Uuid) -> AccrualCase {
    let baseline = AccrualCase {
        db: case.db.clone(),
        tenant: case.tenant,
        employee: case.employee,
        leave_type: Uuid::new_v4(),
    };
    baseline.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_type (id,tenant_id,name,code,is_paid,carry_forward) VALUES ($1,$2,'Reviewed opening',$3,true,false)",
        [baseline.leave_type.into(),baseline.tenant.into(),format!("BASELINE_{}",baseline.leave_type.simple()).into()])).await.unwrap();
    baseline.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_policy (id,tenant_id,leave_type_id,applicable_to,accrual_frequency,accrual_days,created_at,updated_at) VALUES ($1,$2,$3,'ALL','MONTHLY',1.5,'2025-01-01T00:00:00Z','2025-01-01T00:00:00Z')",
        [Uuid::new_v4().into(),baseline.tenant.into(),baseline.leave_type.into()])).await.unwrap();
    baseline.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_balance (id,tenant_id,employee_id,leave_type_id,year,entitled_days,balance_days) VALUES ($1,$2,$3,$4,2026,0.8,0.8)",
        [Uuid::new_v4().into(),baseline.tenant.into(),baseline.employee.into(),baseline.leave_type.into()])).await.unwrap();
    let preview = policy_accrual::preview(
        &baseline.db,
        baseline.tenant,
        baseline.employee,
        baseline.leave_type,
        2026,
        date("2026-09-30"),
    )
    .await
    .unwrap();
    policy_accrual::enroll_reviewed_baseline(
        &baseline.db,
        baseline.tenant,
        actor,
        baseline.employee,
        baseline.leave_type,
        2026,
        date("2026-09-30"),
        Some(date("2026-06-30")),
        Decimal::ZERO,
        "Opening includes prorated June allowance",
        &preview,
    )
    .await
    .unwrap();
    assert_balance(
        &baseline.balance(2026).await,
        Decimal::new(8, 1),
        Decimal::ZERO,
        Decimal::new(8, 1),
    );
    baseline
}
