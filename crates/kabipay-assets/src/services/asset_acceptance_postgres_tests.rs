//! Requires an explicitly selected, disposable PostgreSQL database.
//! Run: cargo test -p kabipay-assets asset_acceptance_postgres -- --ignored

use anyhow::{Context, Result};
use chrono::NaiveDate;
use kabipay_db_entities::tenant::d0022_assets::{asset, asset_allocation};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};
use uuid::Uuid;

use super::asset_service::{accept_asset_allocation, assign_asset, retire_asset, return_asset};

struct Fixture {
    admin: DatabaseConnection,
    db: DatabaseConnection,
    schema: String,
    tenant: Uuid,
    employee: Uuid,
    other: Uuid,
    asset: Uuid,
    allocation: Uuid,
}

impl Fixture {
    async fn create() -> Result<Self> {
        let url = std::env::var("KABIPAY_ASSET_TEST_DATABASE_URL").context(
            "KABIPAY_ASSET_TEST_DATABASE_URL must name a disposable PostgreSQL database",
        )?;
        let admin = Database::connect(&url).await?;
        let schema = format!("asset_test_{}", Uuid::new_v4().simple());
        admin
            .execute_unprepared(&format!("CREATE SCHEMA {schema}"))
            .await?;
        let mut options = ConnectOptions::new(url);
        options
            .max_connections(8)
            .min_connections(0)
            .sqlx_logging(false)
            .set_schema_search_path(format!("{schema},public"));
        let db = Database::connect(options).await?;
        db.execute_unprepared(r#"
            CREATE TABLE asset (
                id uuid PRIMARY KEY, tenant_id uuid NOT NULL, asset_category_id uuid NOT NULL,
                name text NOT NULL, serial_number text, configuration_details text, asset_tag text,
                purchase_value numeric, purchase_date date, status text NOT NULL, location_id uuid,
                retired_at timestamptz, retired_by uuid, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
            );
            CREATE TABLE asset_allocation (
                id uuid PRIMARY KEY, tenant_id uuid NOT NULL, asset_id uuid NOT NULL, employee_id uuid NOT NULL,
                allocated_on date NOT NULL, expected_return_on date, condition_at_allocation text,
                accepted_at timestamptz, accepted_by_employee_id uuid, status text NOT NULL,
                created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL,
                CONSTRAINT acceptance_pair CHECK ((accepted_at IS NULL AND accepted_by_employee_id IS NULL)
                    OR (accepted_at IS NOT NULL AND accepted_by_employee_id IS NOT NULL AND accepted_by_employee_id = employee_id))
            );
            CREATE UNIQUE INDEX uq_asset_allocation_one_active_per_asset ON asset_allocation (tenant_id, asset_id) WHERE status = 'ACTIVE';
            CREATE TABLE asset_return_log (
                id uuid PRIMARY KEY, tenant_id uuid NOT NULL, asset_allocation_id uuid NOT NULL,
                returned_on date NOT NULL, condition_at_return text, remarks text, received_by uuid,
                created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
            );
            CREATE TABLE employee (
                id uuid PRIMARY KEY, tenant_id uuid NOT NULL, user_id uuid, department_id uuid,
                designation_id uuid, cost_center_id uuid, location_id uuid, reporting_manager_id uuid,
                employee_code text NOT NULL, first_name text NOT NULL, last_name text NOT NULL,
                date_of_birth date, gender text, marital_status text, blood_group text, nationality text,
                employment_type text, status text NOT NULL, date_of_joining date NOT NULL, probation_end_date date,
                notice_period_days integer, emergency_contact_name text, emergency_contact_phone text,
                emergency_contact_relation text, personal_phone text, current_address text, permanent_address text,
                uan_number text, esic_number text, is_deleted boolean NOT NULL, deleted_at timestamptz,
                deleted_by uuid, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
            );
        "#).await?;
        let tenant = Uuid::new_v4();
        let employee = Uuid::new_v4();
        let other = Uuid::new_v4();
        let asset = Uuid::new_v4();
        let allocation = Uuid::new_v4();
        let category = Uuid::new_v4();
        db.execute_unprepared(&format!(r#"
            INSERT INTO employee (id, tenant_id, employee_code, first_name, last_name, status, date_of_joining, is_deleted, created_at, updated_at)
            VALUES ('{employee}', '{tenant}', 'E1', 'One', 'Employee', 'ACTIVE', '2026-01-01', false, now(), now()),
                   ('{other}', '{tenant}', 'E2', 'Two', 'Employee', 'ACTIVE', '2026-01-01', false, now(), now());
            INSERT INTO asset (id, tenant_id, asset_category_id, name, status, created_at, updated_at)
            VALUES ('{asset}', '{tenant}', '{category}', 'Laptop', 'ASSIGNED', now(), now());
            INSERT INTO asset_allocation (id, tenant_id, asset_id, employee_id, allocated_on, status, created_at, updated_at)
            VALUES ('{allocation}', '{tenant}', '{asset}', '{employee}', '2026-01-01', 'ACTIVE', now(), now());
        "#)).await?;
        Ok(Self {
            admin,
            db,
            schema,
            tenant,
            employee,
            other,
            asset,
            allocation,
        })
    }

    async fn cleanup(self) -> Result<()> {
        self.db.close().await?;
        self.admin
            .execute_unprepared(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires explicit disposable KABIPAY_ASSET_TEST_DATABASE_URL"]
async fn asset_acceptance_postgres_authorization_idempotency_and_lifecycle_races() -> Result<()> {
    let f = Fixture::create().await?;
    let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    let pending = asset_allocation::Entity::find_by_id(f.allocation)
        .one(&f.db)
        .await?
        .unwrap();
    let occupied = asset::Entity::find_by_id(f.asset)
        .one(&f.db)
        .await?
        .unwrap();
    assert_eq!(pending.status, "ACTIVE");
    assert!(pending.accepted_at.is_none() && pending.accepted_by_employee_id.is_none());
    assert_eq!(occupied.status, "ASSIGNED");
    assert!(
        accept_asset_allocation(&f.db, Uuid::new_v4(), f.allocation, f.employee)
            .await
            .is_err()
    );
    assert!(
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.other)
            .await
            .is_err()
    );

    let (first, second) = tokio::join!(
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.employee),
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.employee)
    );
    let first = first?.0;
    let second = second?.0;
    assert_eq!(first.accepted_at, second.accepted_at);
    assert!(first.accepted_at.is_some());
    assert_eq!(first.accepted_by_employee_id, Some(f.employee));

    let (retry, retirement) = tokio::join!(
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.employee),
        retire_asset(&f.db, f.tenant, f.asset, Uuid::new_v4())
    );
    assert_eq!(retry?.0.accepted_at, first.accepted_at);
    assert!(retirement.is_err());

    let (retry, returned) = tokio::join!(
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.employee),
        return_asset(
            &f.db,
            f.tenant,
            f.allocation,
            date,
            None,
            None,
            Uuid::new_v4()
        )
    );
    if let Ok((row, _)) = retry {
        assert_eq!(row.accepted_at, first.accepted_at);
    }
    let returned = returned?.0;
    assert_eq!(returned.accepted_at, first.accepted_at);
    assert_eq!(returned.accepted_by_employee_id, Some(f.employee));
    assert!(
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.employee)
            .await
            .is_err()
    );

    let reassigned = assign_asset(&f.db, f.tenant, f.asset, f.other, date, None, None)
        .await?
        .0;
    assert!(reassigned.accepted_at.is_none());
    assert!(
        accept_asset_allocation(&f.db, f.tenant, reassigned.id, f.employee)
            .await
            .is_err()
    );
    assert!(
        accept_asset_allocation(&f.db, f.tenant, reassigned.id, f.other)
            .await
            .is_ok()
    );
    f.cleanup().await?;

    // Race a pending acceptance against return followed immediately by reassignment.
    let f = Fixture::create().await?;
    let (accepted, lifecycle) = tokio::join!(
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.employee),
        async {
            let returned = return_asset(
                &f.db,
                f.tenant,
                f.allocation,
                date,
                None,
                None,
                Uuid::new_v4(),
            )
            .await?;
            let reassigned =
                assign_asset(&f.db, f.tenant, f.asset, f.other, date, None, None).await?;
            Ok::<_, kabipay_common::KabiPayError>((returned.0, reassigned.0))
        }
    );
    let (returned, reassigned) = lifecycle?;
    if let Ok((accepted, _)) = accepted {
        assert_eq!(returned.accepted_at, accepted.accepted_at);
        assert_eq!(returned.accepted_by_employee_id, Some(f.employee));
    } else {
        assert!(returned.accepted_at.is_none());
        assert!(returned.accepted_by_employee_id.is_none());
    }
    assert!(reassigned.accepted_at.is_none());
    assert!(
        accept_asset_allocation(&f.db, f.tenant, f.allocation, f.employee)
            .await
            .is_err()
    );
    assert!(
        accept_asset_allocation(&f.db, f.tenant, reassigned.id, f.employee)
            .await
            .is_err()
    );
    let active_count = asset_allocation::Entity::find()
        .filter(asset_allocation::Column::TenantId.eq(f.tenant))
        .filter(asset_allocation::Column::AssetId.eq(f.asset))
        .filter(asset_allocation::Column::Status.eq("ACTIVE"))
        .all(&f.db)
        .await?
        .len();
    assert_eq!(active_count, 1);
    f.cleanup().await?;
    Ok(())
}
