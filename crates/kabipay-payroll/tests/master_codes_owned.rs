//! Owned PostgreSQL only; no tenant or production DSN.
#[path = "../../kabipay-common/tests/support/owned_email.rs"]
mod owned;
use kabipay_db_entities::tenant::d0012_payroll::salary_component;
use kabipay_payroll::services::payroll_service::{
    initialize_standard_components, rename_salary_component, upsert_salary_component,
};
use owned::{entity, execute, OwnedEmailFixture};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires owned Node fixture"]
async fn generated_salary_components_keep_system_codes_reserved_and_rename_stably() {
    let fixture = OwnedEmailFixture::load();
    let db = fixture.connect("fixture_owner").await;
    execute(&db, "CREATE SCHEMA tenant_fixture").await;
    entity(&db, salary_component::Entity).await;
    execute(&db, "CREATE UNIQUE INDEX uq_salary_component_normalized_code ON salary_component (tenant_id, upper(btrim(code)))").await;
    let tenant = Uuid::new_v4();
    let (first, second) = tokio::join!(
        initialize_standard_components(&db, tenant),
        initialize_standard_components(&db, tenant)
    );
    first.unwrap();
    second.unwrap();
    let initialized = salary_component::Entity::find()
        .filter(salary_component::Column::TenantId.eq(tenant))
        .all(&db)
        .await
        .unwrap();
    for code in ["BASIC", "ARREAR", "INCENTIVE", "OVERTIME"] {
        assert_eq!(initialized.iter().filter(|row| row.code == code).count(), 1);
    }
    let create = || {
        upsert_salary_component(
            &db,
            tenant,
            None,
            "Basic".into(),
            None,
            "EARNING".into(),
            true,
            true,
            true,
            None,
        )
    };
    let (a, b) = tokio::join!(create(), create());
    let a = a.unwrap();
    let b = b.unwrap();
    assert_ne!(a.code, b.code);
    assert_ne!(a.code, "BASIC");
    let basic = salary_component::Entity::find()
        .filter(salary_component::Column::TenantId.eq(tenant))
        .filter(salary_component::Column::Code.eq("BASIC"))
        .all(&db)
        .await
        .unwrap();
    assert_eq!(
        basic.len(),
        1,
        "concurrent standard setup must provision one built-in basic component"
    );
    assert_eq!(basic[0].r#type, "EARNING");
    assert_ne!(
        basic[0].id, a.id,
        "ordinary names must not claim a reserved identity"
    );
    let edited = upsert_salary_component(
        &db,
        tenant,
        Some(a.id),
        "Corrected".into(),
        Some("BASIC".into()),
        "EARNING".into(),
        true,
        true,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(edited.code, a.code);
    let renamed = rename_salary_component(&db, tenant, a.id, "New name")
        .await
        .unwrap();
    assert_eq!(renamed.code, a.code);
}

#[tokio::test]
#[ignore = "requires owned Node fixture"]
async fn setup_preserves_existing_basic_component() {
    let fixture = OwnedEmailFixture::load();
    let db = fixture.connect("fixture_owner").await;
    execute(&db, "CREATE SCHEMA tenant_fixture").await;
    entity(&db, salary_component::Entity).await;
    execute(&db, "CREATE UNIQUE INDEX uq_salary_component_normalized_code ON salary_component (tenant_id, upper(btrim(code)))").await;
    let tenant = Uuid::new_v4();
    let id = Uuid::new_v4();
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO salary_component (id,tenant_id,name,code,type,is_taxable,is_fixed,is_active,created_at,updated_at) VALUES ($1,$2,'Reviewed base','BASIC','EARNING',FALSE,TRUE,TRUE,now(),now())",
        [id.into(), tenant.into()])).await.unwrap();
    initialize_standard_components(&db, tenant).await.unwrap();
    upsert_salary_component(
        &db,
        tenant,
        None,
        "Allowance".into(),
        None,
        "EARNING".into(),
        true,
        true,
        true,
        None,
    )
    .await
    .unwrap();
    let basic = salary_component::Entity::find_by_id(id)
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(basic.name, "Reviewed base");
    assert!(!basic.is_taxable);
}

#[tokio::test]
#[ignore = "requires owned Node fixture"]
async fn standard_setup_rolls_back_when_a_standard_name_is_ambiguous() {
    let fixture = OwnedEmailFixture::load();
    let db = fixture.connect("fixture_owner").await;
    execute(&db, "CREATE SCHEMA tenant_fixture").await;
    entity(&db, salary_component::Entity).await;
    execute(&db, "CREATE UNIQUE INDEX uq_salary_component_normalized_code ON salary_component (tenant_id, upper(btrim(code)))").await;
    let tenant = Uuid::new_v4();
    upsert_salary_component(
        &db,
        tenant,
        None,
        "Overtime".into(),
        None,
        "EARNING".into(),
        true,
        true,
        true,
        None,
    )
    .await
    .unwrap();
    assert!(initialize_standard_components(&db, tenant).await.is_err());
    let rows = salary_component::Entity::find()
        .filter(salary_component::Column::TenantId.eq(tenant))
        .all(&db)
        .await
        .unwrap();
    assert_eq!(
        rows.len(),
        1,
        "earlier standard inserts must roll back on conflict"
    );
}
