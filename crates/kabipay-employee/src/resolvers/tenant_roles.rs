use super::scope::require_tenant_rbac_admin;
use crate::services::{rbac_admin_service as rbac, tenant_role_lifecycle as lifecycle};
use async_graphql::{Context, Result, SimpleObject, ID};
use kabipay_common::{
    entitlements::Entitlements,
    subgraph::{ops_db, require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};
use uuid::Uuid;

#[derive(SimpleObject)]
pub struct TenantRoleControl {
    pub id: ID,
    pub name: String,
    pub is_system_role: bool,
    pub revision: i64,
}
#[derive(SimpleObject)]
pub struct TenantRoleScope {
    pub resource: String,
    pub action: String,
    pub scope_type: String,
}
#[derive(SimpleObject)]
pub struct TenantRoleAccessConfiguration {
    pub revision: i64,
    pub permission_ids: Vec<ID>,
    pub scopes: Vec<TenantRoleScope>,
}
pub async fn configuration(
    ctx: &Context<'_>,
    role_id: ID,
) -> Result<TenantRoleAccessConfiguration> {
    require_tenant_rbac_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    let id = Uuid::parse_str(role_id.as_str())
        .map_err(|_| KabiPayError::Validation("invalid roleId".into()).into_graphql())?;
    let snapshot = lifecycle::access_snapshot(&db, tenant, require_client_claims(ctx)?.sub, id)
        .await
        .map_err(KabiPayError::into_graphql)?;
    Ok(TenantRoleAccessConfiguration {
        revision: snapshot.revision,
        permission_ids: snapshot
            .permissions
            .into_iter()
            .map(|id| ID(id.to_string()))
            .collect(),
        scopes: snapshot
            .scopes
            .into_iter()
            .map(|(resource, action, scope_type)| TenantRoleScope {
                resource,
                action,
                scope_type,
            })
            .collect(),
    })
}
impl From<lifecycle::RoleControl> for TenantRoleControl {
    fn from(r: lifecycle::RoleControl) -> Self {
        Self {
            id: ID(r.id.to_string()),
            name: r.name,
            is_system_role: r.is_system_role,
            revision: r.revision,
        }
    }
}
pub async fn entitlements(ctx: &Context<'_>) -> Result<Entitlements> {
    let tenant = require_tenant_id(ctx)?;
    Entitlements::load(ops_db(ctx)?, tenant)
        .await
        .map_err(KabiPayError::into_graphql)
}
pub async fn list(ctx: &Context<'_>) -> Result<Vec<TenantRoleControl>> {
    require_tenant_rbac_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    lifecycle::list(&db, tenant)
        .await
        .map(|rows| rows.into_iter().map(Into::into).collect())
        .map_err(KabiPayError::into_graphql)
}
pub async fn change(
    ctx: &Context<'_>,
    role: Option<ID>,
    name: Option<String>,
    expected: Option<i64>,
    reason: String,
) -> Result<TenantRoleControl> {
    require_tenant_rbac_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    let id = role
        .map(|id| {
            Uuid::parse_str(id.as_str())
                .map_err(|_| KabiPayError::Validation("invalid roleId".into()).into_graphql())
        })
        .transpose()?;
    if id.is_some() && expected.is_none() {
        return Err(KabiPayError::Validation("expectedRevision is required".into()).into_graphql());
    }
    lifecycle::change(
        &db,
        tenant,
        require_client_claims(ctx)?.sub,
        id,
        name,
        expected,
        reason,
    )
    .await
    .map(Into::into)
    .map_err(KabiPayError::into_graphql)
}
pub async fn access(
    ctx: &Context<'_>,
    role: Uuid,
    permissions: Option<Vec<Uuid>>,
    scopes: Option<Vec<(String, String, String)>>,
    expected: Option<i64>,
    reason: Option<String>,
) -> Result<bool> {
    require_tenant_rbac_admin(ctx)?;
    let tenant = require_tenant_id(ctx)?;
    let db = tenant_db(ctx, tenant).await?;
    let expected = expected.ok_or_else(|| {
        KabiPayError::Validation("reload role configuration and supply expectedRevision".into())
            .into_graphql()
    })?;
    let reason = reason.ok_or_else(|| {
        KabiPayError::Validation("an access change reason is required".into()).into_graphql()
    })?;
    let entitled = entitlements(ctx).await?;
    rbac::set_role_access_controlled(
        &db,
        tenant,
        role,
        permissions,
        scopes,
        rbac::AccessControl {
            actor: require_client_claims(ctx)?.sub,
            entitlements: &entitled,
            expected_revision: expected,
            reason,
        },
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(true)
}
