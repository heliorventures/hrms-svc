use async_graphql::{Context, Result, SimpleObject};
use chrono::{DateTime, Utc};
use kabipay_common::{
    context::PERM_EMPLOYEE_READ,
    entitlements::{permission_module, Entitlements},
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};

#[derive(SimpleObject)]
#[graphql(name = "EmployeeCoreDataExport")]
pub struct EmployeeCoreDataExport {
    pub file_name: String,
    pub csv: String,
    pub row_count: i32,
    pub generated_at: DateTime<Utc>,
}

pub async fn export(ctx: &Context<'_>) -> Result<EmployeeCoreDataExport> {
    super::scope::require_exact_all_scope(ctx, PERM_EMPLOYEE_READ)?;
    let tenant = require_tenant_id(ctx)?;
    if require_client_claims(ctx)?.tenant_id != tenant {
        return Err(KabiPayError::Unauthorised.into_graphql());
    }
    let entitlements = ctx.data::<Entitlements>()?;
    entitlements
        .require_tenant(tenant)
        .and_then(|_| entitlements.require(permission_module(PERM_EMPLOYEE_READ)))
        .map_err(KabiPayError::into_graphql)?;
    let db = tenant_db(ctx, tenant).await?;
    let result = crate::services::employee_export::export(&db, tenant)
        .await
        .map_err(KabiPayError::into_graphql)?;
    Ok(EmployeeCoreDataExport {
        file_name: format!("employees-{}.csv", result.generated_at.format("%Y-%m-%d")),
        csv: result.csv,
        row_count: result.row_count,
        generated_at: result.generated_at,
    })
}
