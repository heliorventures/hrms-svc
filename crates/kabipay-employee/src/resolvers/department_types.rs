use async_graphql::{Context, InputObject, SimpleObject, ID};
use kabipay_common::{
    context::ScopeType,
    entitlements::{permission_module, Entitlements},
    subgraph::require_client_claims,
    KabiPayError, PageInfo,
};

use super::types::DepartmentDto;

#[derive(InputObject)]
pub struct CreateDepartmentInput {
    pub name: String,
    pub code: Option<String>,
    pub parent_department_id: Option<ID>,
}

#[derive(SimpleObject)]
pub struct CompanyDepartmentPage {
    pub nodes: Vec<DepartmentDto>,
    pub page_info: PageInfo,
}

pub fn require_department_authority(ctx: &Context<'_>) -> async_graphql::Result<()> {
    let claims = require_client_claims(ctx)?;
    for permission in ["employee:manage", "employee:write"] {
        if claims.has_any_permission(&[permission])
            && claims.scope_for_permission(permission) == Some(ScopeType::All)
        {
            let entitlement = ctx.data_opt::<Entitlements>().ok_or_else(|| {
                KabiPayError::Internal("request entitlement snapshot missing".into()).into_graphql()
            })?;
            entitlement
                .require_tenant(claims.tenant_id)
                .and_then(|_| entitlement.require(permission_module(permission)))
                .map_err(KabiPayError::into_graphql)?;
            return Ok(());
        }
    }
    Err(KabiPayError::Forbidden(
        "department management requires employee:write or employee:manage with ALL scope".into(),
    )
    .into_graphql())
}
