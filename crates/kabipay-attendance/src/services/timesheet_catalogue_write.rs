//! Transactional writes for project and named task catalogues.
use super::{
    hrms_master_service as master,
    timesheet_task_catalogue::{self as tasks, TaskOption},
};
use kabipay_common::{master_code::master_code_candidate, KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::d0028_master_data::master_data;
use sea_orm::{
    sea_query::Expr, ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection,
    DatabaseTransaction, DbBackend, EntityTrait, QueryFilter, QuerySelect, Set, Statement, TransactionTrait,
};
use uuid::Uuid;

async fn lock(tx: &DatabaseTransaction, key: String) -> KabiPayResult<()> {
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
        [key.into()],
    ))
    .await?;
    Ok(())
}
async fn row(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    category: &str,
    key: &str,
) -> KabiPayResult<Option<master_data::Model>> {
    Ok(master_data::Entity::find()
        .filter(master_data::Column::TenantId.eq(tenant))
        .filter(master_data::Column::Category.eq(category))
        .filter(master_data::Column::DataKey.eq(key))
        .one(db)
        .await?)
}
async fn project_code_reserved(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    code: &str,
) -> KabiPayResult<bool> {
    Ok(master_data::Entity::find()
        .filter(master_data::Column::TenantId.eq(tenant))
        .filter(master_data::Column::Category.eq(master::CAT_TIMESHEET_PROJECT))
        .filter(Expr::cust_with_values(
            "upper(btrim(data_key)) = upper(btrim($1::text))",
            [code.to_owned()],
        ))
        .one(db)
        .await?
        .is_some())
}
fn named_writes_enabled() -> bool {
    std::env::var("HRMS_TIMESHEET_NAMED_TASK_WRITES")
        .is_ok_and(|value| value.eq_ignore_ascii_case("true"))
}
fn require_named_writes() -> KabiPayResult<()> {
    if !named_writes_enabled() {
        return Err(KabiPayError::Conflict(
            "named task editing is unavailable until the compatible-reader rollout is complete"
                .into(),
        ));
    }
    Ok(())
}

pub async fn create_project(
    db: &DatabaseConnection,
    tenant: Uuid,
    name: &str,
) -> KabiPayResult<master_data::Model> {
    let name = tasks::validate_name(name)?;
    for ordinal in 0..100_u32 {
        let code = master_code_candidate(&name, ordinal, 100)?;
        let tx = db.begin().await?;
        lock(&tx, format!("timesheet-projects:{tenant}")).await?;
        if project_code_reserved(&tx, tenant, &code).await? {
            continue;
        }
        let now = chrono::Utc::now();
        let result = master_data::ActiveModel {
            id: Set(Uuid::new_v4()),
            tenant_id: Set(tenant),
            category: Set(master::CAT_TIMESHEET_PROJECT.into()),
            data_key: Set(code),
            value: Set(name.clone()),
            description: Set(None),
            display_order: Set(None),
            is_system: Set(false),
            is_active: Set(true),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(&tx)
        .await;
        match result {
            Ok(project) => {
                tx.commit().await?;
                return Ok(project);
            }
            Err(error)
                if matches!(
                    kabipay_common::db_constraint::constraint_name(&error),
                    Some(
                        "uq_master_data_tenant_category_key"
                            | "uq_timesheet_project_normalized_code"
                    )
                ) =>
            {
                continue
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(KabiPayError::Conflict(
        "could not allocate a project code".into(),
    ))
}

pub async fn rename_project(
    db: &DatabaseConnection,
    tenant: Uuid,
    code: &str,
    name: &str,
) -> KabiPayResult<master_data::Model> {
    let name = tasks::validate_name(name)?;
    let tx = db.begin().await?;
    lock(&tx, format!("timesheet-projects:{tenant}")).await?;
    let existing = row(&tx, tenant, master::CAT_TIMESHEET_PROJECT, code)
        .await?
        .filter(|r| r.is_active)
        .ok_or_else(|| KabiPayError::Validation("unknown project code".into()))?;
    let mut update: master_data::ActiveModel = existing.into();
    update.value = Set(name);
    update.updated_at = Set(chrono::Utc::now());
    let project = update.update(&tx).await?;
    tx.commit().await?;
    Ok(project)
}

async fn task_transaction(
    db: &DatabaseConnection,
    tenant: Uuid,
    project: &str,
) -> KabiPayResult<DatabaseTransaction> {
    let tx = db.begin().await?;
    lock(&tx, format!("timesheet-tasks:{tenant}:{project}")).await?;
    if !master_data::Entity::find().filter(master_data::Column::TenantId.eq(tenant)).filter(master_data::Column::Category.eq(master::CAT_TIMESHEET_PROJECT)).filter(master_data::Column::DataKey.eq(project)).lock_shared().one(&tx)
        .await?
        .is_some_and(|r| r.is_active)
    {
        return Err(KabiPayError::Validation(
            "unknown or inactive project".into(),
        ));
    }
    Ok(tx)
}

pub async fn save_legacy_tasks(
    db: &DatabaseConnection,
    tenant: Uuid,
    project: &str,
    codes: Vec<String>,
) -> KabiPayResult<()> {
    let tx = task_transaction(db, tenant, project).await?;
    if let Some(existing) = row(&tx, tenant, master::CAT_TIMESHEET_TASK, project).await? {
        tasks::ensure_legacy_write(&existing.value)?;
    }
    let json = serde_json::to_string(&codes)?;
    master::upsert_catalog_row(
        &tx,
        tenant,
        master::CAT_TIMESHEET_TASK,
        project,
        &json,
        Some(0),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn edit_task(
    db: &DatabaseConnection,
    tenant: Uuid,
    project: &str,
    code: Option<&str>,
    name: &str,
) -> KabiPayResult<TaskOption> {
    require_named_writes()?;
    edit_task_enabled(db, tenant, project, code, name).await
}

async fn edit_task_enabled(
    db: &DatabaseConnection,
    tenant: Uuid,
    project: &str,
    code: Option<&str>,
    name: &str,
) -> KabiPayResult<TaskOption> {
    let name = tasks::validate_name(name)?;
    let tx = task_transaction(db, tenant, project).await?;
    let existing = row(&tx, tenant, master::CAT_TIMESHEET_TASK, project).await?;
    let mut items = existing
        .map(|r| tasks::decode(&r.value))
        .transpose()?
        .unwrap_or_default();
    let task = if let Some(code) = code {
        tasks::rename_task(&mut items, code, &name)?;
        TaskOption {
            code: code.into(),
            name,
        }
    } else {
        let code = (0..100_u32)
            .map(|i| master_code_candidate(&name, i, 100))
            .collect::<KabiPayResult<Vec<_>>>()?
            .into_iter()
            .find(|candidate| {
                !items
                    .iter()
                    .any(|item| item.code.eq_ignore_ascii_case(candidate))
            })
            .ok_or_else(|| KabiPayError::Conflict("could not allocate a task code".into()))?;
        let task = TaskOption { code, name };
        items.push(task.clone());
        task
    };
    let json = tasks::encode(items)?;
    master::upsert_catalog_row(
        &tx,
        tenant,
        master::CAT_TIMESHEET_TASK,
        project,
        &json,
        Some(0),
    )
    .await?;
    tx.commit().await?;
    Ok(task)
}

pub async fn create_legacy_project(
    db: &DatabaseConnection,
    tenant: Uuid,
    code: &str,
    name: &str,
    display_order: Option<i32>,
) -> KabiPayResult<()> {
    tasks::validate_name(name)?;
    let tx = db.begin().await?;
    lock(&tx, format!("timesheet-projects:{tenant}")).await?;
    if project_code_reserved(&tx, tenant, code).await? {
        return Err(KabiPayError::Conflict(
            "project code already exists; use the rename action".into(),
        ));
    }
    master::upsert_catalog_row(
        &tx,
        tenant,
        master::CAT_TIMESHEET_PROJECT,
        code,
        name.trim(),
        display_order,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
#[path = "../../../kabipay-common/tests/support/owned_email.rs"]
mod owned;
#[cfg(test)]
mod tests {
    use super::owned::{entity, execute, OwnedEmailFixture};
    use super::*;

    #[tokio::test]
    #[ignore = "owned Node fixture only; never a live DSN"]
    async fn concurrent_creates_and_task_edits_keep_both_results_and_reject_old_writes() {
        let fixture = OwnedEmailFixture::load();
        let db = fixture.connect("fixture_owner").await;
        execute(&db, "CREATE SCHEMA tenant_fixture").await;
        entity(&db, master_data::Entity).await;
        execute(&db, "ALTER TABLE master_data ADD CONSTRAINT uq_master_data_tenant_category_key UNIQUE (tenant_id, category, data_key)").await;
        execute(&db, "CREATE UNIQUE INDEX uq_timesheet_project_normalized_code ON master_data (tenant_id, upper(btrim(data_key))) WHERE category = 'TIMESHEET_PROJECT'").await;
        let tenant = Uuid::new_v4();
        let (a, b) = tokio::join!(
            create_project(&db, tenant, "Client"),
            create_project(&db, tenant, "Client")
        );
        let a = a.unwrap();
        let b = b.unwrap();
        assert_ne!(a.data_key, b.data_key);
        let (x, y) = tokio::join!(
            edit_task_enabled(&db, tenant, &a.data_key, None, "Design"),
            edit_task_enabled(&db, tenant, &a.data_key, None, "Review")
        );
        let x = x.unwrap();
        let y = y.unwrap();
        let stored = row(&db, tenant, master::CAT_TIMESHEET_TASK, &a.data_key)
            .await
            .unwrap()
            .unwrap();
        let items = tasks::decode(&stored.value).unwrap();
        assert!(items.contains(&x) && items.contains(&y));
        assert!(
            save_legacy_tasks(&db, tenant, &a.data_key, vec!["OLD".into()])
                .await
                .is_err()
        );
        let renamed = edit_task_enabled(&db, tenant, &a.data_key, Some(&x.code), "Design updated")
            .await
            .unwrap();
        assert_eq!(renamed.code, x.code);
    }
}
