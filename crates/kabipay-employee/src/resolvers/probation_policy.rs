use super::scope::require_exact_all_scope;
use crate::services::probation_policy as service;
use async_graphql::{Context, InputObject, Result, SimpleObject, ID};
use chrono::NaiveDate;
use kabipay_common::{
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};

#[derive(SimpleObject)]
pub struct ProbationPolicy {
    pub id: ID,
    pub version: i32,
    pub duration_months: i32,
    pub topology: String,
    pub workflow_id: Option<ID>,
    pub applicability_mode: String,
    pub employment_types: Vec<String>,
    pub effective_from: NaiveDate,
}
impl From<service::Policy> for ProbationPolicy {
    fn from(p: service::Policy) -> Self {
        Self {
            id: ID(p.id.to_string()),
            version: p.version,
            duration_months: p.duration_months,
            topology: p.topology,
            workflow_id: p.workflow_id.map(|id| ID(id.to_string())),
            applicability_mode: p.applicability_mode,
            employment_types: p.employment_types,
            effective_from: p.effective_from,
        }
    }
}
#[derive(InputObject)]
pub struct ConfigureProbationPolicyInput {
    pub expected_version: i32,
    pub duration_months: i32,
    pub topology: String,
    pub workflow_id: Option<ID>,
    pub applicability_mode: String,
    pub employment_types: Vec<String>,
    pub effective_from: NaiveDate,
    pub reason: String,
}
pub async fn latest(ctx: &Context<'_>) -> Result<Option<ProbationPolicy>> {
    require_exact_all_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    service::current(&db, tenant)
        .await
        .map(|p| p.map(Into::into))
        .map_err(KabiPayError::into_graphql)
}
pub async fn configure(
    ctx: &Context<'_>,
    input: ConfigureProbationPolicyInput,
) -> Result<ProbationPolicy> {
    require_exact_all_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let workflow_id = input.workflow_id.as_ref().map(|id| uuid::Uuid::parse_str(id.as_str()))
        .transpose().map_err(|_| KabiPayError::Validation("invalid workflow id".into()).into_graphql())?;
    service::configure(
        &db,
        tenant,
        actor,
        input.expected_version,
        input.duration_months,
        &input.topology,
        workflow_id,
        &input.applicability_mode,
        &input.employment_types,
        input.effective_from,
        &input.reason,
    )
    .await
    .map(Into::into)
    .map_err(KabiPayError::into_graphql)
}
