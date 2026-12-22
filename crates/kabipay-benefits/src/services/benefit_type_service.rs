//! Tenant-owned benefit type creation with stable codes.
use chrono::Utc;
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::d0014_benefits::benefit_type;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, IntoActiveModel, QueryFilter,
    Set,
};
use uuid::Uuid;

pub async fn save_type(
    db: &DatabaseConnection,
    tenant_id: Uuid,
    id: Option<Uuid>,
    name: String,
    category: Option<String>,
) -> KabiPayResult<benefit_type::Model> {
    let name = name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 255 || name.chars().any(char::is_control) {
        return Err(KabiPayError::Validation(
            "benefit type name must contain 1 to 255 characters without control characters".into(),
        ));
    }
    if let Some(id) = id {
        let existing = benefit_type::Entity::find_by_id(id)
            .filter(benefit_type::Column::TenantId.eq(tenant_id))
            .one(db)
            .await?
            .ok_or_else(|| KabiPayError::Validation("benefit type not found".into()))?;
        let mut model = existing.into_active_model();
        model.name = Set(name);
        model.category = Set(category);
        model.updated_at = Set(Utc::now());
        return model.update(db).await.map_err(KabiPayError::from);
    }
    for ordinal in 0..100 {
        let code = kabipay_common::master_code::master_code_candidate(&name, ordinal, 50)?;
        let now = Utc::now();
        let model = benefit_type::ActiveModel {
            id: Set(Uuid::new_v4()),
            tenant_id: Set(tenant_id),
            name: Set(name.clone()),
            code: Set(code),
            category: Set(category.clone()),
            created_at: Set(now),
            updated_at: Set(now),
        };
        match model.insert(db).await {
            Ok(row) => return Ok(row),
            Err(error)
                if matches!(
                    kabipay_common::db_constraint::constraint_name(&error),
                    Some("uq_benefit_type_tenant_code" | "uq_benefit_type_normalized_code")
                ) =>
            {
                continue
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(KabiPayError::Conflict(
        "could not allocate a benefit type code".into(),
    ))
}

#[cfg(test)]
#[path = "../../../kabipay-common/tests/support/owned_email.rs"]
mod owned;
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires owned Node fixture"]
    async fn concurrent_benefit_creation_and_rename_preserve_codes() {
        let fixture = owned::OwnedEmailFixture::load();
        let db = fixture.connect("fixture_owner").await;
        owned::execute(&db, "CREATE SCHEMA tenant_fixture").await;
        owned::entity(&db, benefit_type::Entity).await;
        owned::execute(&db, "CREATE UNIQUE INDEX uq_benefit_type_normalized_code ON benefit_type (tenant_id, upper(btrim(code)))").await;
        let tenant = Uuid::new_v4();
        let (a, b) = tokio::join!(
            save_type(&db, tenant, None, "Medical".into(), None),
            save_type(&db, tenant, None, "Medical".into(), None)
        );
        let a = a.unwrap();
        let b = b.unwrap();
        assert_ne!(a.code, b.code);
        let edited = save_type(&db, tenant, Some(a.id), "Health".into(), None)
            .await
            .unwrap();
        assert_eq!(edited.code, a.code);
        assert!(
            save_type(&db, Uuid::new_v4(), Some(a.id), "Other".into(), None)
                .await
                .is_err()
        );
    }
}
