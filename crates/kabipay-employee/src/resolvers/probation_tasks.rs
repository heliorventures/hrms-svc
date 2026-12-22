//! Capability-scoped task data; never expands the employee profile surface.
use crate::services::probation_authority::{current_delegation, require_actor};
use async_graphql::{Context, Result, SimpleObject, ID};
use chrono::NaiveDate;
use kabipay_common::{
    context::ScopeType,
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;

#[derive(SimpleObject)]
pub struct ProbationReviewTask {
    employee_id: ID,
    employee_name: String,
    employee_code: String,
    employee_revision: i32,
    state: String,
    eligible_from: Option<NaiveDate>,
}
#[derive(SimpleObject)]
pub struct ProbationDelegateOption {
    user_id: ID,
    name: String,
    scope: String,
}
#[derive(SimpleObject)]
pub struct ProbationWorkflowOption {
    id: ID,
    name: String,
    topology: String,
}
#[derive(SimpleObject)]
pub struct ProbationReviewTaskPage {
    tasks: Vec<ProbationReviewTask>,
    next_cursor: Option<ID>,
}
fn sql(text: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, text, values)
}
fn error(e: impl Into<KabiPayError>) -> async_graphql::Error {
    e.into().into_graphql()
}
pub async fn tasks(ctx: &Context<'_>, after: Option<ID>) -> Result<ProbationReviewTaskPage> {
    let tenant = require_tenant_id(ctx)?;
    let claims = require_client_claims(ctx)?;
    let permissions: Vec<_> = ["probation_manage", "probation_hod", "probation_hr"]
        .into_iter()
        .filter_map(|action| {
            let permission = format!("employee:{action}");
            claims
                .has_any_permission(&[&permission])
                .then(|| {
                    claims
                        .scope_for_permission(&permission)
                        .map(|scope| (action, scope))
                })
                .flatten()
        })
        .collect();
    if permissions.is_empty() {
        return Err(error(KabiPayError::Forbidden(
            "explicit probation task authority is required".into(),
        )));
    }
    let after = after
        .map(|id| {
            Uuid::parse_str(id.as_str())
                .map_err(|_| error(KabiPayError::Validation("invalid task cursor".into())))
        })
        .transpose()?;
    let db = tenant_db(ctx, tenant).await?;
    let today = super::probation_workflow::today(ctx, tenant).await?;
    let tx = db.begin().await.map_err(error)?;
    let rows=tx.query_all(sql("SELECT e.id,e.first_name,e.last_name,e.employee_code,e.probation_revision,c.id AS case_id,c.state,c.eligible_from,c.hod_user_id,c.hod_actor_user_id,EXISTS(SELECT 1 FROM probation_hod_delegation d WHERE d.tenant_id=e.tenant_id AND d.case_revision_id=c.id AND d.delegate_user_id=$2 AND d.valid_from<=$4 AND d.valid_through>=$4) AS delegated FROM employee e LEFT JOIN LATERAL (SELECT * FROM probation_case_revision p WHERE p.tenant_id=e.tenant_id AND p.employee_id=e.id ORDER BY p.revision DESC LIMIT 1) c ON true WHERE e.tenant_id=$1 AND NOT e.is_deleted AND ($3::uuid IS NULL OR e.id>$3) AND ((e.status='PROBATION' AND c.id IS NULL) OR c.state IN ('BLOCKED','HOD_REVIEW','HR_REVIEW') OR (c.state='CONFIRMED' AND EXISTS(SELECT 1 FROM probation_outcome_event o WHERE o.tenant_id=e.tenant_id AND o.case_revision_id=c.id AND o.release_status IN ('PENDING','REVIEW_REQUIRED')))) ORDER BY e.id LIMIT 101",vec![tenant.into(),claims.sub.into(),after.into(),today.into()])).await.map_err(error)?;
    let more = rows.len() > 100;
    let mut cursor = None;
    let mut result = Vec::new();
    for row in rows.into_iter().take(100) {
        let employee: Uuid = row.try_get("", "id").map_err(error)?;
        cursor = Some(ID(employee.to_string()));
        let state: Option<String> = row.try_get("", "state").map_err(error)?;
        let hod: Option<Uuid> = row.try_get("", "hod_user_id").map_err(error)?;
        let assessed_by: Option<Uuid> = row.try_get("", "hod_actor_user_id").map_err(error)?;
        let delegated: bool = row.try_get("", "delegated").map_err(error)?;
        let mut allowed = false;
        for &(action, scope) in &permissions {
            if action == "probation_hod"
                && (state.as_deref() != Some("HOD_REVIEW")
                    || (hod != Some(claims.sub) && !delegated))
            {
                continue;
            }
            if action == "probation_hod" && hod != Some(claims.sub) {
                let case: Option<Uuid> = row.try_get("", "case_id").map_err(error)?;
                if let Some(case) = case {
                    if current_delegation(&tx, tenant, case, claims.sub, today).await.map_err(error)?.is_some() {
                        allowed = true;
                        break;
                    }
                }
                continue;
            }
            if action == "probation_hr"
                && (!matches!(state.as_deref(), Some("HR_REVIEW" | "CONFIRMED"))
                    || assessed_by == Some(claims.sub))
            {
                continue;
            }
            match require_actor(&tx, tenant, claims.sub, employee, action, scope).await {
                Ok(()) => {
                    allowed = true;
                    break;
                }
                Err(KabiPayError::Forbidden(_)) => continue,
                Err(e) => return Err(error(e)),
            }
        }
        if allowed {
            result.push(ProbationReviewTask {
                employee_id: ID(employee.to_string()),
                employee_name: format!(
                    "{} {}",
                    row.try_get::<String>("", "first_name").map_err(error)?,
                    row.try_get::<String>("", "last_name").map_err(error)?
                ),
                employee_code: row.try_get("", "employee_code").map_err(error)?,
                employee_revision: row.try_get("", "probation_revision").map_err(error)?,
                state: state.unwrap_or_else(|| "NOT_STARTED".into()),
                eligible_from: row.try_get("", "eligible_from").map_err(error)?,
            });
        }
    }
    tx.commit().await.map_err(error)?;
    Ok(ProbationReviewTaskPage {
        tasks: result,
        next_cursor: if more { cursor } else { None },
    })
}
pub async fn delegates(ctx: &Context<'_>, case_id: ID) -> Result<Vec<ProbationDelegateOption>> {
    let claims = require_client_claims(ctx)?;
    let scope = super::scope::require_exact_permission_scope(ctx, "employee:probation_hod")?;
    let tenant = require_tenant_id(ctx)?;
    let case = Uuid::parse_str(case_id.as_str())
        .map_err(|_| error(KabiPayError::Validation("invalid probation case".into())))?;
    let db = tenant_db(ctx, tenant).await?;
    let tx = db.begin().await.map_err(error)?;
    let row=tx.query_one(sql("SELECT employee_id,created_by FROM probation_case_revision WHERE tenant_id=$1 AND id=$2 AND state='HOD_REVIEW' AND hod_user_id=$3 AND hod_scope=$4",vec![tenant.into(),case.into(),claims.sub.into(),scope.to_wire().into()])).await.map_err(error)?.ok_or_else(||error(KabiPayError::Forbidden("only the assigned HOD may select a delegate".into())))?;
    let employee: Uuid = row.try_get("", "employee_id").map_err(error)?;
    let requester: Option<Uuid> = row.try_get("", "created_by").map_err(error)?;
    require_actor(&tx, tenant, claims.sub, employee, "probation_hod", scope)
        .await
        .map_err(error)?;
    let rows=tx.query_all(sql(r#"SELECT DISTINCT u.id,COALESCE(NULLIF(trim(e.first_name||' '||e.last_name),''),u.username) AS name,ps.scope_type FROM "user" u LEFT JOIN employee e ON e.tenant_id=u.tenant_id AND e.user_id=u.id AND NOT e.is_deleted JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND u.id<>$2 AND ($3::uuid IS NULL OR u.id<>$3) AND p.resource='employee' AND p.action='probation_hod' ORDER BY name,u.id,ps.scope_type LIMIT 100"#,vec![tenant.into(),claims.sub.into(),requester.into()])).await.map_err(error)?;
    let mut result = Vec::new();
    for row in rows {
        let user: Uuid = row.try_get("", "id").map_err(error)?;
        let Some(scope) =
            ScopeType::parse_loose(&row.try_get::<String>("", "scope_type").map_err(error)?)
        else {
            continue;
        };
        match require_actor(&tx, tenant, user, employee, "probation_hod", scope).await {
            Ok(()) => result.push(ProbationDelegateOption {
                user_id: ID(user.to_string()),
                name: row.try_get("", "name").map_err(error)?,
                scope: scope.to_wire().into(),
            }),
            Err(KabiPayError::Forbidden(_)) => continue,
            Err(e) => return Err(error(e)),
        }
    }
    tx.commit().await.map_err(error)?;
    Ok(result)
}
pub async fn workflows(ctx: &Context<'_>) -> Result<Vec<ProbationWorkflowOption>> {
    super::scope::require_exact_all_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    let rows=db.query_all(sql("SELECT w.id,w.name,array_agg(s.approver_permission ORDER BY s.sequence_order) AS stages FROM workflow w JOIN workflow_step s ON s.tenant_id=w.tenant_id AND s.workflow_id=w.id WHERE w.tenant_id=$1 AND w.entity_type='PROBATION_CONFIRMATION' AND w.is_active GROUP BY w.id,w.name HAVING bool_and(COALESCE(NOT s.can_skip AND s.approver_type='PERMISSION' AND s.approver_permission IS NOT NULL,false)) ORDER BY w.name,w.id LIMIT 100",vec![tenant.into()])).await.map_err(error)?;
    let mut result = Vec::new();
    for row in rows {
        let stages: Vec<String> = row.try_get("", "stages").map_err(error)?;
        let topology = match stages.as_slice() {
            [hr] if hr == "employee:probation_hr" => "HR_ONLY",
            [hod, hr] if hod == "employee:probation_hod" && hr == "employee:probation_hr" => {
                "HOD_HR"
            }
            _ => continue,
        };
        result.push(ProbationWorkflowOption {
            id: ID(row.try_get::<Uuid>("", "id").map_err(error)?.to_string()),
            name: row.try_get("", "name").map_err(error)?,
            topology: topology.into(),
        });
    }
    Ok(result)
}
