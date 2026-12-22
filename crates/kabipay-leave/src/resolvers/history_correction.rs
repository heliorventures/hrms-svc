//! Exact Leave-admin API for immutable policy and employee history corrections.
use super::{
    mutation::{parse_dec, require_leave_admin},
    query::parse_uuid,
};
use crate::services::{
    history_correction::{self, Review},
    policy_history::{self, PolicyCorrectionReview},
};
use async_graphql::{Context, InputObject, Json, Result, SimpleObject, ID};
use kabipay_common::{
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use uuid::Uuid;

#[derive(InputObject)]
pub struct ReviewLeavePolicyCorrectionInput {
    pub original_version_id: ID,
    pub mode: String,
    pub rate: String,
    pub carry_enabled: bool,
    pub max_carry_days: Option<String>,
    pub expiry_mode: String,
    pub reason: String,
}
#[derive(SimpleObject)]
pub struct LeavePolicyCorrection {
    id: ID,
    original_version_id: ID,
    effective_from: chrono::NaiveDate,
    revision: i32,
    mode: String,
    rate: String,
    carry_enabled: bool,
    max_carry_days: Option<String>,
    expiry_mode: String,
    reason: String,
}
pub async fn policies(ctx: &Context<'_>, leave_type: ID) -> Result<Vec<LeavePolicyCorrection>> {
    require_leave_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    let rows=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT DISTINCT ON (c.original_version_id) c.id,c.original_version_id,v.effective_from,c.revision,c.mode,c.rate,c.carry_enabled,c.max_carry_days,c.expiry_mode,c.reason FROM leave_policy_history_correction c JOIN leave_policy_effective_version v ON v.tenant_id=c.tenant_id AND v.id=c.original_version_id WHERE c.tenant_id=$1 AND c.leave_type_id=$2 ORDER BY c.original_version_id,c.revision DESC",[tenant.into(),parse_uuid(&leave_type,"leaveTypeId")?.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
    rows.into_iter()
        .map(
            |row| -> kabipay_common::KabiPayResult<LeavePolicyCorrection> {
                Ok(LeavePolicyCorrection {
                    id: ID(row.try_get::<Uuid>("", "id")?.to_string()),
                    original_version_id: ID(row
                        .try_get::<Uuid>("", "original_version_id")?
                        .to_string()),
                    effective_from: row.try_get("", "effective_from")?,
                    revision: row.try_get("", "revision")?,
                    mode: row.try_get("", "mode")?,
                    rate: row
                        .try_get::<rust_decimal::Decimal>("", "rate")?
                        .to_string(),
                    carry_enabled: row.try_get("", "carry_enabled")?,
                    max_carry_days: row
                        .try_get::<Option<rust_decimal::Decimal>>("", "max_carry_days")?
                        .map(|v| v.to_string()),
                    expiry_mode: row.try_get("", "expiry_mode")?,
                    reason: row.try_get("", "reason")?,
                })
            },
        )
        .collect::<kabipay_common::KabiPayResult<Vec<_>>>()
        .map_err(KabiPayError::into_graphql)
}
pub async fn review_policy(
    ctx: &Context<'_>,
    input: ReviewLeavePolicyCorrectionInput,
) -> Result<ID> {
    require_leave_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let id = policy_history::review_policy_correction(
        &db,
        tenant,
        actor,
        PolicyCorrectionReview {
            original_version: parse_uuid(&input.original_version_id, "originalVersionId")?,
            mode: &input.mode,
            rate: parse_dec(&input.rate, "rate")?,
            applicable_to: "ALL",
            carry_enabled: input.carry_enabled,
            max_carry_days: input
                .max_carry_days
                .as_deref()
                .map(|v| parse_dec(v, "maxCarryDays"))
                .transpose()?,
            expiry_mode: &input.expiry_mode,
            reason: &input.reason,
        },
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(ID(id.to_string()))
}
pub async fn preview(
    ctx: &Context<'_>,
    employee: ID,
    leave_type: ID,
    corrections: Vec<ID>,
) -> Result<Json<serde_json::Value>> {
    require_leave_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let ids = corrections
        .iter()
        .map(|v| parse_uuid(v, "policyCorrectionIds"))
        .collect::<Result<Vec<_>>>()?;
    history_correction::preview(
        &db,
        tenant,
        actor,
        Review {
            employee: parse_uuid(&employee, "employeeId")?,
            leave_type: parse_uuid(&leave_type, "leaveTypeId")?,
            policy_corrections: &ids,
        },
    )
    .await
    .map(Json)
    .map_err(KabiPayError::into_graphql)
}
pub async fn apply(
    ctx: &Context<'_>,
    employee: ID,
    leave_type: ID,
    corrections: Vec<ID>,
    request: ID,
    reason: String,
    reviewed: Json<serde_json::Value>,
) -> Result<ID> {
    require_leave_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let ids = corrections
        .iter()
        .map(|v| parse_uuid(v, "policyCorrectionIds"))
        .collect::<Result<Vec<_>>>()?;
    history_correction::apply(
        &db,
        tenant,
        actor,
        parse_uuid(&request, "requestId")?,
        Review {
            employee: parse_uuid(&employee, "employeeId")?,
            leave_type: parse_uuid(&leave_type, "leaveTypeId")?,
            policy_corrections: &ids,
        },
        &reason,
        &reviewed.0,
    )
    .await
    .map(|id| ID(id.to_string()))
    .map_err(KabiPayError::into_graphql)
}
