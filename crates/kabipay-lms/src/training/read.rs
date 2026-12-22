use super::{
    authority::{self, sql, Authority},
    display,
    dto::*,
    models::{Assignment, Programme, Progress},
    registry, repository,
};
use chrono::NaiveDate;
use kabipay_common::KabiPayResult;
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, FromQueryResult};
use uuid::Uuid;

pub async fn people(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    search: &str,
    offset: i32,
    facilitators: bool,
) -> KabiPayResult<Vec<TrainingPersonDto>> {
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    authority.require_manage()?;
    if search.chars().count() > 100 {
        return Err(kabipay_common::KabiPayError::Validation(
            "search must be at most 100 characters".into(),
        ));
    }
    let rows = tx.query_all(sql("SELECT coalesce(e.id::text,'') AS employee_id,u.id AS user_id,coalesce(e.employee_code,u.username) AS employee_code,coalesce(nullif(btrim(concat_ws(' ',e.first_name,e.last_name)),''),u.username) AS full_name FROM \"user\" u LEFT JOIN employee e ON e.tenant_id=u.tenant_id AND e.user_id=u.id WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND (e.id IS NULL OR (NOT e.is_deleted AND upper(btrim(e.status)) IN('ACTIVE','PROBATION','ON_LEAVE'))) AND ($3 OR e.id IS NOT NULL) AND (coalesce(e.employee_code,u.username) ILIKE $2 OR concat_ws(' ',e.first_name,e.last_name,u.username) ILIKE $2) AND (NOT $3 OR (NOT u.must_change_password AND EXISTS(SELECT 1 FROM user_role ur JOIN role r ON r.id=ur.role_id AND r.tenant_id=$1 AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id AND p.resource='learning' AND p.action='manage' JOIN permission_scope s ON s.role_id=r.id AND s.tenant_id=r.tenant_id AND s.resource=p.resource AND s.action=p.action AND upper(btrim(s.scope_type))='ALL' WHERE ur.user_id=u.id))) ORDER BY coalesce(e.employee_code,u.username),u.id LIMIT 20 OFFSET $4",vec![tenant.into(),format!("%{}%",search.trim()).into(),facilitators.into(),offset.max(0).into()])).await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        result.push(TrainingPersonDto {
            employee_id: row.try_get("", "employee_id")?,
            user_id: row.try_get::<Uuid>("", "user_id")?.to_string(),
            employee_code: row.try_get("", "employee_code")?,
            full_name: row.try_get("", "full_name")?,
        });
    }
    tx.commit().await?;
    Ok(result)
}

pub async fn tasks(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    modules: &(dyn Fn(&str) -> bool + Sync),
) -> KabiPayResult<Vec<TrainingTaskDto>> {
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    authority.require_manage()?;
    let rows = registry::current()?
        .tasks
        .iter()
        .map(|task| TrainingTaskDto {
            id: task.id.clone(),
            title: task.title.clone(),
            module_code: task.module_code.clone(),
            route: task.route.clone(),
            access_review_required: task.access_review_required,
            required_permissions: async_graphql::Json(
                serde_json::to_value(&task.required_permissions)
                    .expect("serializable requirements"),
            ),
            versions: if registry::allowed(task, &authority, modules) {
                task.versions
                    .iter()
                    .cloned()
                    .map(TrainingMediaDto::from)
                    .collect()
            } else {
                vec![]
            },
        })
        .collect();
    tx.commit().await?;
    Ok(rows)
}
pub async fn programme_dto(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    programme: Programme,
    authority: &Authority,
    modules: &(dyn Fn(&str) -> bool + Sync),
) -> KabiPayResult<TrainingProgrammeDto> {
    let code = tx
        .query_one(sql(
            "SELECT code FROM training_programme WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), programme.programme_id.into()],
        ))
        .await?
        .ok_or_else(super::authority::unavailable)?
        .try_get("", "code")?;
    let mut steps = vec![];
    for step in repository::steps(tx, tenant, programme.id).await? {
        let media = registry::current()?.pinned(
            &step.content_snapshot,
            &step.task_id,
            &step.content_version,
            authority,
            modules,
        )?;
        let unavailable_reason=media.is_none().then(||"Pinned material withdrawn, module unavailable, or current material permission missing".to_owned());
        steps.push(TrainingStepDto {
            id: step.id.to_string(),
            title: step
                .content_snapshot
                .get("title")
                .and_then(serde_json::Value::as_str)
                .filter(|title| !title.trim().is_empty())
                .unwrap_or("Training step")
                .to_owned(),
            ordinal: step.ordinal,
            task_id: step.task_id,
            content_version: step.content_version,
            required: step.required,
            media: media.map(Into::into),
            unavailable_reason,
        });
    }
    Ok(TrainingProgrammeDto {
        id: programme.id.to_string(),
        programme_id: programme.programme_id.to_string(),
        code,
        version: programme.version as i32,
        title: programme.title,
        mode: programme.mode,
        published_at: programme.published_at.to_rfc3339(),
        steps,
    })
}
pub async fn programmes(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    limit: i32,
    offset: i32,
    modules: &(dyn Fn(&str) -> bool + Sync),
) -> KabiPayResult<Vec<TrainingProgrammeDto>> {
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    authority.require_manage()?;
    let rows=Programme::find_by_statement(sql("SELECT v.* FROM training_programme_version v JOIN training_programme p ON p.tenant_id=v.tenant_id AND p.id=v.programme_id AND p.revision=v.version WHERE v.tenant_id=$1 ORDER BY v.published_at DESC,v.id LIMIT $2 OFFSET $3",vec![tenant.into(),limit.clamp(1,100).into(),offset.max(0).into()])).all(&tx).await?;
    let mut result = vec![];
    for row in rows {
        result.push(programme_dto(&tx, tenant, row, &authority, modules).await?);
    }
    tx.commit().await?;
    Ok(result)
}
pub async fn assignments(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    own: bool,
    limit: i32,
    offset: i32,
    today: NaiveDate,
    modules: &(dyn Fn(&str) -> bool + Sync),
) -> KabiPayResult<Vec<TrainingAssignmentDto>> {
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    let employee = if own {
        Some(authority.require_self()?)
    } else {
        authority.require_manage()?;
        None
    };
    let rows=Assignment::find_by_statement(sql("SELECT * FROM training_assignment WHERE tenant_id=$1 AND ($2::uuid IS NULL OR employee_id=$2) ORDER BY assigned_at DESC,id LIMIT $3 OFFSET $4",vec![tenant.into(),employee.into(),limit.clamp(1,100).into(),offset.max(0).into()])).all(&tx).await?;
    let mut result = vec![];
    for row in rows {
        result.push(assignment_dto(&tx, tenant, row, &authority, today, modules).await?);
    }
    tx.commit().await?;
    Ok(result)
}
async fn assignment_dto(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    row: Assignment,
    authority: &Authority,
    today: NaiveDate,
    modules: &(dyn Fn(&str) -> bool + Sync),
) -> KabiPayResult<TrainingAssignmentDto> {
    let programme = programme_dto(
        tx,
        tenant,
        repository::programme(tx, tenant, row.programme_version_id).await?,
        authority,
        modules,
    )
    .await?;
    let progress=Progress::find_by_statement(sql("SELECT * FROM training_step_progress WHERE tenant_id=$1 AND assignment_id=$2 ORDER BY completed_at,id",vec![tenant.into(),row.id.into()])).all(tx).await?;
    let required_count = programme.steps.iter().filter(|step| step.required).count() as i32;
    let completed_required_count = programme
        .steps
        .iter()
        .filter(|step| {
            step.required
                && progress
                    .iter()
                    .any(|item| item.step_id.to_string() == step.id)
        })
        .count() as i32;
    let status = if row.status == "CANCELLED" {
        "CANCELLED"
    } else if row.status == "COMPLETED" {
        "COMPLETED"
    } else if row.due_date.is_some_and(|date| date < today) {
        "OVERDUE"
    } else {
        "ASSIGNED"
    }
    .to_owned();
    Ok(TrainingAssignmentDto {
        id: row.id.to_string(),
        employee_id: row.employee_id.to_string(),
        employee_label: display::employee(tx, tenant, row.employee_id).await?,
        revision: row.revision as i32,
        status,
        due_date: row.due_date.map(|date| date.to_string()),
        planned_start_at: row.planned_start_at.map(|date| date.to_rfc3339()),
        planned_end_at: row.planned_end_at.map(|date| date.to_rfc3339()),
        facilitator_user_id: row.facilitator_user_id.map(|id| id.to_string()),
        facilitator_label: display::facilitator(tx, tenant, row.facilitator_user_id).await?,
        assigned_at: row.assigned_at.to_rfc3339(),
        required_count,
        completed_required_count,
        programme,
        progress: progress.into_iter().map(Into::into).collect(),
    })
}
