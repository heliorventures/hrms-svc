//! Owned PostgreSQL only; no tenant or production DSN.
#[path = "../../kabipay-common/tests/support/owned_email.rs"]
mod owned;
use kabipay_db_entities::tenant::d0015_expense::expense_category;
use kabipay_expense::services::expense_service::upsert_expense_category;
use owned::{entity, execute, OwnedEmailFixture};
use sea_orm::{ActiveModelTrait, IntoActiveModel, Set};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires owned Node fixture"]
async fn generated_codes_survive_concurrent_creates_deletion_and_rename() {
    let fixture = OwnedEmailFixture::load();
    let db = fixture.connect("fixture_owner").await;
    execute(&db, "CREATE SCHEMA tenant_fixture").await;
    entity(&db, expense_category::Entity).await;
    execute(&db, "CREATE UNIQUE INDEX uq_expense_category_normalized_code ON expense_category (tenant_id, upper(btrim(code)))").await;
    let tenant = Uuid::new_v4();
    let (first, second) = tokio::join!(
        upsert_expense_category(&db, tenant, None, "Travel", None),
        upsert_expense_category(&db, tenant, None, "Travel", None),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_ne!(first.code, second.code);
    let edited = upsert_expense_category(&db, tenant, Some(first.id), "Travel costs", None)
        .await
        .unwrap();
    assert_eq!(edited.code, first.code);
    assert_eq!(edited.name, "Travel costs");
    assert!(
        upsert_expense_category(&db, Uuid::new_v4(), Some(first.id), "Other tenant", None)
            .await
            .is_err()
    );
    let mut deleted = edited.into_active_model();
    deleted.is_deleted = Set(true);
    deleted.update(&db).await.unwrap();
    let next = upsert_expense_category(&db, tenant, None, "Travel", None)
        .await
        .unwrap();
    assert_ne!(next.code, first.code);
    assert_ne!(next.code, second.code);
}
