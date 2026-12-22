use super::scope::require_exact_permission_scope;
use crate::services::{probation_authority, probation_case, probation_decision, probation_legacy};
use async_graphql::{Context, InputObject, Result, SimpleObject, ID};
use chrono::NaiveDate;
use kabipay_common::{
    subgraph::{ops_db, require_client_claims, require_tenant_id, tenant_db},
    tenant_business_clock::TenantBusinessClock,
    KabiPayError,
};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;

#[derive(SimpleObject)]
pub struct ProbationCase {
    pub id: ID,
    pub revision: i32,
    pub state: String,
    pub eligible_from: NaiveDate,
    pub baseline_eligible_from: NaiveDate,
    pub workflow_step_id: Option<ID>,
    pub assessment: Option<String>,
    pub recommendation: Option<String>,
    pub confirmation_date: Option<NaiveDate>,
    pub release_status: Option<String>,
    pub release_reason: Option<String>,
    pub employee_revision: i32,
}
#[derive(InputObject)]
pub struct StartProbationCaseInput {
    pub employee_id: ID,
    pub expected_employee_revision: i32,
}
#[derive(InputObject)]
pub struct AssessProbationCaseInput {
    pub case_id: ID,
    pub expected_revision: i32,
    pub workflow_step_id: ID,
    pub assessment: String,
    pub recommendation: String,
    pub reason: String,
}
#[derive(InputObject)]
pub struct DecideProbationCaseInput {
    pub case_id: ID,
    pub expected_revision: i32,
    pub workflow_step_id: ID,
    pub outcome: String,
    pub effective_date: Option<NaiveDate>,
    pub reason: String,
}
#[derive(InputObject)]
pub struct RetryProbationReleaseInput {
    pub case_id: ID,
    pub expected_revision: i32,
    pub reason: String,
}
#[derive(InputObject)]
pub struct RerouteProbationCaseInput {
    pub case_id: ID,
    pub expected_revision: i32,
    pub reason: String,
}
#[derive(InputObject)]
pub struct ReviewLegacyProbationInput {
    pub employee_id: ID,
    pub expected_revision: i32,
    pub reason: String,
}
#[derive(InputObject)]
pub struct DelegateProbationHodInput {
    pub case_id: ID,
    pub expected_revision: i32,
    pub workflow_step_id: ID,
    pub delegate_user_id: ID,
    pub delegate_scope: String,
    pub valid_from: NaiveDate,
    pub valid_through: NaiveDate,
    pub reason: String,
}
#[derive(SimpleObject)]
pub struct LegacyProbationPreview {
    pub status: String,
    pub classification: String,
    pub joining_date: NaiveDate,
    pub confirmation_date: Option<NaiveDate>,
    pub provenance: String,
    pub revision: i32,
    pub eligible: bool,
}
#[derive(SimpleObject)]
pub struct ProbationReleaseYear {
    pub leave_type_id: ID,
    pub leave_type_name: String,
    pub earning_year: i32,
    pub earned: String,
    pub expired: String,
    pub carried: String,
    pub released: String,
    pub expiry_mode: String,
    pub as_of: NaiveDate,
    pub revision: i32,
}
fn id(value: &ID) -> Result<Uuid> {
    Uuid::parse_str(value.as_str())
        .map_err(|_| KabiPayError::Validation("invalid probation identifier".into()).into_graphql())
}
pub(super) async fn today(ctx: &Context<'_>, tenant: Uuid) -> Result<NaiveDate> {
    Ok(TenantBusinessClock::load(ops_db(ctx)?, tenant)
        .await
        .map_err(KabiPayError::into_graphql)?
        .now_date())
}
pub async fn read(ctx: &Context<'_>, employee_id: ID) -> Result<Option<ProbationCase>> {
    let tenant = require_tenant_id(ctx)?;
    let claims = require_client_claims(ctx)?;
    let actor = claims.sub;
    let employee = id(&employee_id)?;
    let db = tenant_db(ctx, tenant).await?;
    let tx = db
        .begin()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    let mut allowed = false;
    for action in ["probation_manage", "probation_hod", "probation_hr"] {
        let permission = format!("employee:{action}");
        if !claims.has_any_permission(&[&permission]) {
            continue;
        }
        let Some(scope) = claims.scope_for_permission(&permission) else {
            continue;
        };
        match probation_authority::require_actor(&tx, tenant, actor, employee, action, scope).await
        {
            Ok(()) => {
                allowed = true;
                break;
            }
            Err(KabiPayError::Forbidden(_)) => continue,
            Err(error) => return Err(error.into_graphql()),
        }
    }
    if !allowed {
        return Err(
            KabiPayError::Forbidden("probation case is outside your current scope".into())
                .into_graphql(),
        );
    }
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,r#"SELECT c.id,c.revision,c.state,c.eligible_from,c.baseline_eligible_from,c.assessment,c.recommendation,c.confirmation_date,w.current_step_id,e.release_status,e.release_reason,subject.probation_revision AS employee_revision
      FROM probation_case_revision c JOIN employee subject ON subject.tenant_id=c.tenant_id AND subject.id=c.employee_id LEFT JOIN workflow_instance w ON w.tenant_id=c.tenant_id AND w.id=c.workflow_instance_id
      LEFT JOIN probation_outcome_event e ON e.tenant_id=c.tenant_id AND e.case_revision_id=c.id AND e.outcome='CONFIRMED'
      WHERE c.tenant_id=$1 AND c.employee_id=$2 ORDER BY c.revision DESC LIMIT 1"#,vec![tenant.into(),employee.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
    let value = row
        .map(|r| -> kabipay_common::KabiPayResult<ProbationCase> {
            Ok(ProbationCase {
                id: ID(r.try_get::<Uuid>("", "id")?.to_string()),
                revision: r.try_get("", "revision")?,
                state: r.try_get("", "state")?,
                eligible_from: r.try_get("", "eligible_from")?,
                baseline_eligible_from: r.try_get("", "baseline_eligible_from")?,
                workflow_step_id: r
                    .try_get::<Option<Uuid>>("", "current_step_id")?
                    .map(|v| ID(v.to_string())),
                assessment: r.try_get("", "assessment")?,
                recommendation: r.try_get("", "recommendation")?,
                confirmation_date: r.try_get("", "confirmation_date")?,
                release_status: r.try_get("", "release_status")?,
                release_reason: r.try_get("", "release_reason")?,
                employee_revision: r.try_get("", "employee_revision")?,
            })
        })
        .transpose()
        .map_err(KabiPayError::into_graphql)?;
    tx.commit()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    Ok(value)
}
pub async fn start(ctx: &Context<'_>, input: StartProbationCaseInput) -> Result<ID> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let result = probation_case::start(
        &db,
        tenant,
        actor,
        scope,
        id(&input.employee_id)?,
        input.expected_employee_revision,
        today(ctx, tenant).await?,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(ID(result.id.to_string()))
}
pub async fn assess(ctx: &Context<'_>, input: AssessProbationCaseInput) -> Result<bool> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_hod")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    probation_decision::assess(
        &db,
        tenant,
        actor,
        scope,
        id(&input.case_id)?,
        input.expected_revision,
        id(&input.workflow_step_id)?,
        &input.assessment,
        &input.recommendation,
        &input.reason,
        today(ctx, tenant).await?,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(true)
}
pub async fn delegate_hod(ctx: &Context<'_>, input: DelegateProbationHodInput) -> Result<bool> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_hod")?;
    let delegate_scope = kabipay_common::context::ScopeType::parse_loose(&input.delegate_scope)
        .ok_or_else(|| KabiPayError::Validation("invalid delegate scope".into()).into_graphql())?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    probation_decision::delegate_hod(
        &db,
        tenant,
        actor,
        scope,
        id(&input.case_id)?,
        input.expected_revision,
        id(&input.workflow_step_id)?,
        id(&input.delegate_user_id)?,
        delegate_scope,
        input.valid_from,
        input.valid_through,
        &input.reason,
        today(ctx, tenant).await?,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(true)
}
pub async fn decide(ctx: &Context<'_>, input: DecideProbationCaseInput) -> Result<bool> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_hr")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    probation_decision::decide(
        &db,
        tenant,
        actor,
        scope,
        id(&input.case_id)?,
        input.expected_revision,
        id(&input.workflow_step_id)?,
        &input.outcome,
        input.effective_date,
        &input.reason,
        today(ctx, tenant).await?,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(true)
}
pub async fn retry_release(ctx: &Context<'_>, input: RetryProbationReleaseInput) -> Result<bool> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_hr")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    probation_decision::retry_release(
        &db,
        tenant,
        actor,
        scope,
        id(&input.case_id)?,
        input.expected_revision,
        &input.reason,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(true)
}
pub async fn reroute(ctx: &Context<'_>, input: RerouteProbationCaseInput) -> Result<ID> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let result = probation_case::reroute(
        &db,
        tenant,
        actor,
        scope,
        id(&input.case_id)?,
        input.expected_revision,
        &input.reason,
        today(ctx, tenant).await?,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(ID(result.id.to_string()))
}
pub async fn cancel(ctx: &Context<'_>, input: RerouteProbationCaseInput) -> Result<bool> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    probation_case::cancel(
        &db,
        tenant,
        actor,
        scope,
        id(&input.case_id)?,
        input.expected_revision,
        &input.reason,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(true)
}
pub async fn legacy_preview(ctx: &Context<'_>, employee_id: ID) -> Result<LegacyProbationPreview> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_waive")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let p = probation_legacy::preview(&db, tenant, actor, scope, id(&employee_id)?)
        .await
        .map_err(KabiPayError::into_graphql)?;
    Ok(LegacyProbationPreview {
        status: p.status,
        classification: p.classification,
        joining_date: p.joining_date,
        confirmation_date: p.confirmation_date,
        provenance: p.provenance,
        revision: p.revision,
        eligible: p.eligible,
    })
}
pub async fn release_reconciliation(
    ctx: &Context<'_>,
    employee_id: ID,
) -> Result<Vec<ProbationReleaseYear>> {
    let tenant = require_tenant_id(ctx)?;
    let claims = require_client_claims(ctx)?;
    let subject = id(&employee_id)?;
    let db = tenant_db(ctx, tenant).await?;
    let tx = db
        .begin()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    let mut allowed = false;
    for action in ["probation_manage", "probation_hod", "probation_hr"] {
        let permission = format!("employee:{action}");
        if !claims.has_any_permission(&[&permission]) {
            continue;
        }
        let Some(scope) = claims.scope_for_permission(&permission) else {
            continue;
        };
        match probation_authority::require_actor(&tx, tenant, claims.sub, subject, action, scope)
            .await
        {
            Ok(()) => {
                allowed = true;
                break;
            }
            Err(KabiPayError::Forbidden(_)) => continue,
            Err(error) => return Err(error.into_graphql()),
        }
    }
    if !allowed {
        return Err(KabiPayError::Forbidden(
            "release reconciliation is outside your current scope".into(),
        )
        .into_graphql());
    }
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,r#"SELECT DISTINCT ON (r.leave_type_id,r.earning_year) r.leave_type_id,t.name,r.earning_year,r.earned::text,r.expired::text,r.carried::text,r.released::text,r.expiry_mode,r.as_of,r.revision FROM probation_release_reconciliation r JOIN leave_type t ON t.tenant_id=r.tenant_id AND t.id=r.leave_type_id JOIN probation_case_revision c ON c.tenant_id=r.tenant_id AND c.id=r.case_revision_id WHERE r.tenant_id=$1 AND r.employee_id=$2 AND c.id=(SELECT id FROM probation_case_revision WHERE tenant_id=$1 AND employee_id=$2 AND state='CONFIRMED' ORDER BY revision DESC LIMIT 1) ORDER BY r.leave_type_id,r.earning_year,r.revision DESC"#,vec![tenant.into(),subject.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
    let result = rows
        .into_iter()
        .map(|r| -> kabipay_common::KabiPayResult<ProbationReleaseYear> {
            Ok(ProbationReleaseYear {
                leave_type_id: ID(r.try_get::<Uuid>("", "leave_type_id")?.to_string()),
                leave_type_name: r.try_get("", "name")?,
                earning_year: r.try_get("", "earning_year")?,
                earned: r.try_get("", "earned")?,
                expired: r.try_get("", "expired")?,
                carried: r.try_get("", "carried")?,
                released: r.try_get("", "released")?,
                expiry_mode: r.try_get("", "expiry_mode")?,
                as_of: r.try_get("", "as_of")?,
                revision: r.try_get("", "revision")?,
            })
        })
        .collect::<kabipay_common::KabiPayResult<Vec<_>>>()
        .map_err(KabiPayError::into_graphql)?;
    tx.commit()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    Ok(result)
}
pub async fn review_legacy(ctx: &Context<'_>, input: ReviewLegacyProbationInput) -> Result<bool> {
    let scope = require_exact_permission_scope(ctx, "employee:probation_waive")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    probation_legacy::exempt(
        &db,
        tenant,
        actor,
        scope,
        id(&input.employee_id)?,
        input.expected_revision,
        &input.reason,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(true)
}
