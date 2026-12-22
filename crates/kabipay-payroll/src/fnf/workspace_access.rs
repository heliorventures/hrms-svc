use async_graphql::{Context, Result};
use kabipay_common::{
    KabiPayError,
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
};
use kabipay_payables::{Action, PayableAuthority};
use sea_orm::{DatabaseTransaction, TransactionTrait};

pub fn read(ctx: &Context<'_>) -> Result<PayableAuthority> {
    let tenant = require_tenant_id(ctx)?;
    let claims = require_client_claims(ctx)?;
    [Action::FnfPrepare, Action::FnfApprove, Action::FnfRecovery]
        .into_iter()
        .find_map(|action| PayableAuthority::local(claims, tenant, action).ok())
        .ok_or_else(|| {
            KabiPayError::Forbidden(
                "FNF financial data requires an explicit ALL-scoped financial capability".into(),
            )
            .into_graphql()
        })
}
pub fn require(ctx: &Context<'_>, action: Action) -> Result<PayableAuthority> {
    PayableAuthority::local(require_client_claims(ctx)?, require_tenant_id(ctx)?, action)
        .map_err(KabiPayError::into_graphql)
}
pub async fn transaction(
    ctx: &Context<'_>,
    actor: &PayableAuthority,
) -> Result<DatabaseTransaction> {
    let context = ctx.data::<kabipay_common::entitlements::Entitlements>()?;
    context
        .require_tenant(actor.tenant())
        .and_then(|_| context.require("PAYROLL"))
        .map_err(KabiPayError::into_graphql)?;
    let db = tenant_db(ctx, actor.tenant()).await?;
    let tx = db
        .begin()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    actor
        .revalidate(&tx)
        .await
        .map_err(KabiPayError::into_graphql)?;
    Ok(tx)
}
