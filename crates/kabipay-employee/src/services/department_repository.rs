use chrono::Utc;
use kabipay_common::{
    private_events::{append_audit, AuditRecordInput},
    KabiPayError, KabiPayResult, PageInput,
};
use kabipay_db_entities::tenant::d0006_org_hierarchy::department;
use sea_orm::{
    sea_query::Expr, ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend,
    EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set, Statement,
    TransactionTrait,
};
use uuid::Uuid;

pub struct CreateDepartmentCommand {
    pub name: String,
    pub code: String,
    pub parent_department_id: Option<Uuid>,
}

// Unicode White_Space, matching Rust trim(), including NBSP and ideographic spaces.
// Keep identical to migration 0135's normalized-code unique index.
const CODE_TRIM_SQL: &str = r"U&'\0009\000A\000B\000C\000D\0020\0085\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000'";

fn code_key_sql(value: &'static str) -> String {
    format!("upper(btrim({value}, {CODE_TRIM_SQL}))")
}

pub async fn list(
    db: &DatabaseConnection,
    tenant: Uuid,
    page: PageInput,
    search: Option<String>,
) -> KabiPayResult<(Vec<department::Model>, u64)> {
    let mut query = department::Entity::find()
        .filter(department::Column::TenantId.eq(tenant))
        .filter(department::Column::IsDeleted.eq(false));
    if let Some(search) = search.filter(|s| !s.trim().is_empty()) {
        if search.chars().count() > 255 || search.chars().any(char::is_control) {
            return Err(KabiPayError::Validation("invalid department search".into()));
        }
        // A quoted backslash confuses SeaQuery's placeholder tokenizer; use an
        // explicit non-backslash LIKE escape so every bound value is renumbered.
        let escaped = search
            .trim()
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_");
        let pattern = format!("%{escaped}%");
        query = query.filter(Expr::cust_with_values(
            "(name ILIKE $1 ESCAPE '!' OR code ILIKE $2 ESCAPE '!')",
            [pattern.clone(), pattern],
        ));
    }
    let total = query.clone().count(db).await?;
    // Saturating arithmetic also makes an oversized page number a bounded empty read.
    let page = page.clamp();
    let rows = query
        .order_by_asc(department::Column::Name)
        .order_by_asc(department::Column::Id)
        .offset(page.page.saturating_sub(1).saturating_mul(page.per_page))
        .limit(page.limit())
        .all(db)
        .await?;
    Ok((rows, total))
}

/// Allocate a department code for interactive creation. Supplied-code imports use
/// the separate internal create command and its existing uniqueness checks.
pub async fn create_generated(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    name: String,
    parent_department_id: Option<Uuid>,
) -> KabiPayResult<department::Model> {
    for ordinal in 0..100 {
        let code = kabipay_common::master_code::master_code_candidate(&name, ordinal, 50)?;
        let command = CreateDepartmentCommand {
            name: name.clone(),
            code,
            parent_department_id,
        };
        match create(db, tenant, actor, command).await {
            Err(KabiPayError::ConflictRule {
                code: "DEPARTMENT_CODE_CONFLICT",
                ..
            }) => continue,
            result => return result,
        }
    }
    Err(KabiPayError::Conflict(
        "could not allocate a department code".into(),
    ))
}
pub async fn create(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    command: CreateDepartmentCommand,
) -> KabiPayResult<department::Model> {
    let (name, raw_code) =
        super::department_service::normalize_department(&command.name, &command.code)?;
    let txn = db.begin().await?;
    // Serialize normalized-code checks across all department creates for this company.
    txn.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
        [format!("department:{tenant}").into()],
    ))
    .await?;
    let code: String = txn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            format!("SELECT {} AS code", code_key_sql("$1::text")),
            [raw_code.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Internal("department code normalization failed".into()))?
        .try_get("", "code")?;
    if code.is_empty() || code.chars().count() > 50 {
        return Err(KabiPayError::Validation(
            "department code must contain 1 to 50 characters after normalization".into(),
        ));
    }
    if let Some(id) = command.parent_department_id {
        department::Entity::find_by_id(id)
            .filter(department::Column::TenantId.eq(tenant))
            .filter(department::Column::IsDeleted.eq(false))
            .lock_shared()
            .one(&txn)
            .await?
            .ok_or_else(|| {
                KabiPayError::Validation(
                    "select an active parent department in this company".into(),
                )
            })?;
    }
    let duplicate = department::Entity::find()
        .filter(department::Column::TenantId.eq(tenant))
        // Deleted codes remain reserved by uq_department_tenant_code.
        .filter(Expr::cust_with_values(
            format!("{} = $1", code_key_sql("code")),
            [code.clone()],
        ))
        .one(&txn)
        .await?
        .is_some();
    if duplicate {
        return Err(duplicate_code());
    }
    let duplicate_name_exists = department::Entity::find()
        .filter(department::Column::TenantId.eq(tenant))
        // The tenant importer resolves this same key and treats deleted rows as ambiguous.
        .filter(Expr::cust_with_values(
            "lower(btrim(name)) = lower(btrim($1::text))",
            [name.clone()],
        ))
        .one(&txn)
        .await?
        .is_some();
    if duplicate_name_exists {
        return Err(duplicate_name());
    }
    let now = Utc::now();
    let row = department::ActiveModel {
        id: Set(Uuid::new_v4()),
        tenant_id: Set(tenant),
        name: Set(name),
        code: Set(code),
        parent_department_id: Set(command.parent_department_id),
        head_employee_id: Set(None),
        is_deleted: Set(false),
        deleted_at: Set(None),
        deleted_by: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(&txn)
    .await
    .map_err(
        |error| match kabipay_common::db_constraint::constraint_name(&error) {
            Some("uq_department_tenant_code" | "uq_department_tenant_normalized_code") => {
                duplicate_code()
            }
            Some("uq_department_tenant_normalized_name") => duplicate_name(),
            _ => KabiPayError::from(error),
        },
    )?;
    append_audit(&txn, &AuditRecordInput {
        id: Uuid::new_v4(), tenant_id: tenant, user_id: Some(actor),
        entity_type: "department".into(), entity_id: Some(row.id), action: "CREATE".into(),
        before_state: None,
        after_state: Some(serde_json::json!({"name":row.name,"code":row.code,"parentDepartmentId":row.parent_department_id})),
        ip_address: None, user_agent: None, created_at: now,
    }).await?;
    txn.commit().await?;
    Ok(row)
}

fn duplicate_code() -> KabiPayError {
    KabiPayError::ConflictRule {
        code: "DEPARTMENT_CODE_CONFLICT",
        message: "A department with this code already exists. Choose a different code.".into(),
    }
}

fn duplicate_name() -> KabiPayError {
    KabiPayError::ConflictRule {
        code: "DEPARTMENT_NAME_CONFLICT",
        message: "A department with this name already exists. Choose a different name.".into(),
    }
}

/// Rename a department while preserving its stable code and employee references.
pub async fn rename(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    id: Uuid,
    name: &str,
) -> KabiPayResult<department::Model> {
    let txn = db.begin().await?;
    let existing = department::Entity::find_by_id(id)
        .filter(department::Column::TenantId.eq(tenant))
        .filter(department::Column::IsDeleted.eq(false))
        .lock_exclusive()
        .one(&txn)
        .await?
        .ok_or_else(|| KabiPayError::NotFound {
            entity: "department",
            id: id.to_string(),
        })?;
    let (name, _) = super::department_service::normalize_department(name, &existing.code)?;
    let before = existing.name.clone();
    let now = Utc::now();
    let mut update: department::ActiveModel = existing.into();
    update.name = Set(name);
    update.updated_at = Set(now);
    let row = update.update(&txn).await.map_err(|error| {
        match kabipay_common::db_constraint::constraint_name(&error) {
            Some("uq_department_tenant_normalized_name") => duplicate_name(),
            _ => KabiPayError::from(error),
        }
    })?;
    append_audit(
        &txn,
        &AuditRecordInput {
            id: Uuid::new_v4(),
            tenant_id: tenant,
            user_id: Some(actor),
            entity_type: "department".into(),
            entity_id: Some(row.id),
            action: "UPDATE".into(),
            before_state: Some(serde_json::json!({"name": before, "code": row.code})),
            after_state: Some(serde_json::json!({"name": row.name, "code": row.code})),
            ip_address: None,
            user_agent: None,
            created_at: now,
        },
    )
    .await?;
    txn.commit().await?;
    Ok(row)
}
