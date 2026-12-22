use super::{hrms_master_service as master, timesheet_task_catalogue};
#[cfg(test)]
#[path = "timesheet_assignment_policy_owned.rs"]
mod owned_acceptance;
use async_graphql::Enum;
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::{d0007_employee_core::employee, d0028_master_data::master_data};
use sea_orm::{
    sea_query::Expr, ColumnTrait, ConnectionTrait, DatabaseTransaction, DbBackend, EntityTrait,
    QueryFilter, QuerySelect, Statement,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Enum, Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProjectAssignmentMode {
    #[default]
    OpenActiveProjects,
    AssignedOnly,
}

pub fn assignment_allows(
    mode: ProjectAssignmentMode,
    assignments: &[String],
    project: &str,
) -> bool {
    (assignments.is_empty() && mode == ProjectAssignmentMode::OpenActiveProjects)
        || assignments
            .iter()
            .any(|code| code.eq_ignore_ascii_case(project))
}

pub fn assert_task_matches_project(
    catalogue: &str,
    description: Option<&str>,
) -> KabiPayResult<()> {
    let code = description
        .and_then(|text| text.trim().strip_prefix("[task:"))
        .and_then(|text| text.split_once(']').map(|(code, _)| code.trim()))
        .filter(|code| !code.is_empty())
        .ok_or_else(|| {
            KabiPayError::Validation("an active task from the selected project is required".into())
        })?;
    if timesheet_task_catalogue::decode(catalogue)?
        .iter()
        .any(|task| task.code.eq_ignore_ascii_case(code))
    {
        Ok(())
    } else {
        Err(KabiPayError::Validation(
            "task does not belong to the selected active project".into(),
        ))
    }
}

pub async fn lock_policy(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    exclusive: bool,
) -> KabiPayResult<()> {
    let function = if exclusive {
        "pg_advisory_xact_lock"
    } else {
        "pg_advisory_xact_lock_shared"
    };
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT {function}(hashtextextended($1,0))"),
        [format!("timesheet-policy:{tenant}").into()],
    ))
    .await?;
    Ok(())
}

/// Every entry writer, assignment replacement and submission uses this order.
pub async fn lock_employee_use(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    id: Uuid,
) -> KabiPayResult<()> {
    lock_policy(tx, tenant, false).await?;
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("timesheet-use:{tenant}:{id}").into()],
    ))
    .await?;
    let current = employee::Entity::find()
        .select_only()
        .columns([employee::Column::Id, employee::Column::Status])
        .filter(employee::Column::TenantId.eq(tenant))
        .filter(employee::Column::Id.eq(id))
        .filter(employee::Column::IsDeleted.eq(false))
        .lock_shared()
        .into_tuple::<(Uuid, String)>()
        .one(tx)
        .await?;
    if !current
        .is_some_and(|(_, status)| kabipay_common::context::is_active_employment_status(&status))
    {
        return Err(KabiPayError::Validation(
            "active employee is required for timesheet work".into(),
        ));
    }
    Ok(())
}

pub async fn active_catalogue(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    category: &str,
    code: &str,
) -> KabiPayResult<master_data::Model> {
    master_data::Entity::find()
        .filter(master_data::Column::TenantId.eq(tenant))
        .filter(master_data::Column::Category.eq(category))
        .filter(Expr::cust_with_values(
            "upper(btrim(data_key)) = upper(btrim($1::text))",
            [code.trim().to_owned()],
        ))
        .filter(master_data::Column::IsActive.eq(true))
        .lock_shared()
        .one(db)
        .await?
        .ok_or_else(|| {
            KabiPayError::Validation("unknown or inactive timesheet project/task catalogue".into())
        })
}

pub async fn assert_entry_catalogue(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    employee: Uuid,
    project: Option<&str>,
    description: Option<&str>,
) -> KabiPayResult<()> {
    let code = project
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| KabiPayError::Validation("project is required".into()))?;
    super::timesheet_project_assignment_service::assert_project_allowed_for_employee(
        db,
        tenant,
        employee,
        Some(code),
    )
    .await?;
    let tasks = active_catalogue(db, tenant, master::CAT_TIMESHEET_TASK, code).await?;
    assert_task_matches_project(&tasks.value, description)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_project_policy_denies_an_empty_assignment_set() {
        assert!(!assignment_allows(
            ProjectAssignmentMode::AssignedOnly,
            &[],
            "CLIENT"
        ));
        assert!(assignment_allows(
            ProjectAssignmentMode::OpenActiveProjects,
            &[],
            "CLIENT"
        ));
        assert!(!assignment_allows(
            ProjectAssignmentMode::OpenActiveProjects,
            &["OTHER".into()],
            "CLIENT"
        ));
        assert!(assignment_allows(
            ProjectAssignmentMode::AssignedOnly,
            &["CLIENT".into()],
            "CLIENT"
        ));
    }
    #[test]
    fn a_task_from_another_project_cannot_be_used_for_a_time_entry() {
        assert!(assert_task_matches_project(r#"["DEV"]"#, Some("[task:OTHER] worked")).is_err());
        assert!(assert_task_matches_project(r#"["DEV"]"#, Some("[task:DEV] worked")).is_ok());
        assert!(assert_task_matches_project(r#"["DEV"]"#, Some("worked")).is_err());
    }
}
