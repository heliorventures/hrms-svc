use super::scope::{require_any_exact_scope, require_exact_all_scope};
use crate::services::employee_code_service as codes;
use async_graphql::{Context, InputObject, Result, SimpleObject};
use kabipay_common::{
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};

#[derive(SimpleObject)]
pub struct EmployeeCodePolicy {
    pub prefix: String,
    pub padding: i32,
    pub high_water: String,
    pub revision: i64,
    pub preview: Option<String>,
    pub review_required: bool,
}
impl From<codes::CodePolicy> for EmployeeCodePolicy {
    fn from(value: codes::CodePolicy) -> Self {
        Self {
            prefix: value.prefix,
            padding: value.padding,
            high_water: value.high_water.to_string(),
            revision: value.revision,
            preview: value.preview,
            review_required: value.review_required,
        }
    }
}
#[derive(InputObject)]
pub struct ConfigureEmployeeCodePolicyInput {
    pub prefix: String,
    pub padding: i32,
    pub starting_high_water: String,
    pub expected_revision: i64,
    pub reason: String,
}
pub async fn read(ctx: &Context<'_>) -> Result<EmployeeCodePolicy> {
    require_any_exact_scope(
        ctx,
        &[
            "employee:write",
            "employee:manage",
            "employee:code_configure",
        ],
    )?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    codes::policy(&db, tenant)
        .await
        .map(Into::into)
        .map_err(KabiPayError::into_graphql)
}
pub async fn configure(
    ctx: &Context<'_>,
    input: ConfigureEmployeeCodePolicyInput,
) -> Result<EmployeeCodePolicy> {
    require_exact_all_scope(ctx, "employee:code_configure")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let high = input.starting_high_water.parse::<i64>().map_err(|_| {
        KabiPayError::Validation("starting high-water must be a nonnegative whole number".into())
            .into_graphql()
    })?;
    codes::configure(
        &db,
        tenant,
        actor,
        input.prefix,
        input.padding as u32,
        high,
        input.expected_revision,
        input.reason,
    )
    .await
    .map(Into::into)
    .map_err(KabiPayError::into_graphql)
}
