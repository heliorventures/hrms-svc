//! Owned PostgreSQL only; no tenant or production DSN.
#[path = "../../kabipay-common/tests/support/owned_email.rs"]
mod owned;
use kabipay_db_entities::tenant::d0011_leave::leave_type;
use kabipay_leave::services::leave_admin::upsert_leave_type;
use owned::{entity, execute, OwnedEmailFixture};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires owned Node fixture"]
async fn generated_leave_codes_are_distinct_stable_and_do_not_claim_comp_off() {
    let fixture = OwnedEmailFixture::load();
    let db = fixture.connect("fixture_owner").await;
    execute(&db, "CREATE SCHEMA tenant_fixture").await;
    entity(&db, leave_type::Entity).await;
    execute(&db, "CREATE UNIQUE INDEX uq_leave_type_normalized_code ON leave_type (tenant_id, upper(btrim(code)))").await;
    let tenant = Uuid::new_v4();
    let create = || {
        upsert_leave_type(
            &db,
            tenant,
            None,
            "Comp Off".into(),
            None,
            true,
            false,
            None,
            false,
            true,
            false,
        )
    };
    let (a, b) = tokio::join!(create(), create());
    let a = a.unwrap();
    let b = b.unwrap();
    assert_ne!(a.code, b.code);
    assert_ne!(a.code, "COMP_OFF");
    let edited = upsert_leave_type(
        &db,
        tenant,
        Some(a.id),
        "Corrected".into(),
        Some("COMP_OFF".into()),
        true,
        false,
        None,
        false,
        true,
        false,
    )
    .await
    .unwrap();
    assert_eq!(edited.code, a.code);
}
