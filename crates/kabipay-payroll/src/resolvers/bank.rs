use crate::services::{
    bank_authority::{BankActor, BankPermission},
    bank_batch_finish, bank_batch_prepare, bank_batch_read, bank_templates, bank_types,
};
use async_graphql::{Context, Json, Object, Result};
use kabipay_common::{
    entitlements::Entitlements,
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};
use serde_json::Value;
use uuid::Uuid;

#[path = "../services/bank_cash.rs"]
mod bank_cash;
#[path = "../services/cash_dates.rs"]
mod cash_dates;
#[path = "../services/salary_refund_cash.rs"]
mod salary_refund_cash;

fn actor(ctx: &Context<'_>, permission: BankPermission) -> Result<BankActor> {
    BankActor::new(
        require_client_claims(ctx)?,
        require_tenant_id(ctx)?,
        permission,
        ctx.data::<Entitlements>()?,
    )
    .map_err(KabiPayError::into_graphql)
}
fn reader(ctx: &Context<'_>) -> Result<BankActor> {
    [
        BankPermission::Prepare,
        BankPermission::Export,
        BankPermission::Reconcile,
    ]
    .into_iter()
    .find_map(|permission| actor(ctx, permission).ok())
    .ok_or_else(|| {
        KabiPayError::Forbidden(
            "Bank payment review requires an explicit ALL bank capability".into(),
        )
        .into_graphql()
    })
}
pub struct BankQuery;
#[Object]
impl BankQuery {
    async fn salary_payment_refund_candidates(
        &self,
        ctx: &Context<'_>,
        after: Option<Uuid>,
        first: i32,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::SalaryPaymentRefund)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        salary_refund_cash::candidates(&db, &actor, after, first).await.map(Json).map_err(KabiPayError::into_graphql)
    }
    async fn fnf_cash_return_candidates(
        &self,
        ctx: &Context<'_>,
        after: Option<Uuid>,
        first: i32,
        fnf_id: Option<Uuid>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::FnfCash)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_cash::fnf_return_candidates(&db, &actor, after, first, fnf_id)
            .await.map(Json).map_err(KabiPayError::into_graphql)
    }
    async fn fnf_cash_candidates(
        &self,
        ctx: &Context<'_>,
        after: Option<Uuid>,
        first: i32,
        fnf_id: Option<Uuid>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::FnfCash)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_cash::candidates(&db, &actor, after, first, fnf_id)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn bank_file_templates(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Json<Vec<bank_templates::TemplateVersion>>> {
        let actor = actor(ctx, BankPermission::Configure)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_templates::list(&db, &actor)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn salary_bank_templates(&self, ctx: &Context<'_>) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::Prepare)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_templates::available(&db, &actor)
            .await
            .map(|rows| Json(serde_json::json!(rows)))
            .map_err(KabiPayError::into_graphql)
    }
    async fn salary_bank_candidates(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
        after: Option<Uuid>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::Prepare)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_batch_read::candidates(&db, &actor, month, year, after)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn salary_bank_batches(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
        after: Option<String>,
    ) -> Result<Json<Value>> {
        let actor = reader(ctx)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_batch_read::list(&db, &actor, month, year, after.as_deref())
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn salary_bank_batch(&self, ctx: &Context<'_>, batch_id: Uuid) -> Result<Json<Value>> {
        let actor = reader(ctx)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_batch_read::read(&db, &actor, batch_id)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
}
pub struct BankMutation;
#[Object]
impl BankMutation {
    async fn settle_salary_payment_refund(
        &self,
        ctx: &Context<'_>,
        input: Json<salary_refund_cash::RefundInput>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::SalaryPaymentRefund)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        let date = ctx.data::<Entitlements>()?.business_date();
        salary_refund_cash::settle(&db, &actor, input.0, date).await.map(Json).map_err(KabiPayError::into_graphql)
    }
    async fn return_salary_payment_refund(
        &self,
        ctx: &Context<'_>,
        input: Json<salary_refund_cash::RefundReturnInput>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::SalaryPaymentRefund)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        let date = ctx.data::<Entitlements>()?.business_date();
        salary_refund_cash::return_refund(&db, &actor, input.0, date).await.map(Json).map_err(KabiPayError::into_graphql)
    }
    async fn return_fnf_cash_settlement(
        &self,
        ctx: &Context<'_>,
        input: Json<bank_cash::FnfReturnInput>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::FnfCash)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        let date = ctx.data::<Entitlements>()?.business_date();
        bank_cash::return_fnf_cash(&db, &actor, input.0, date)
            .await.map(Json).map_err(KabiPayError::into_graphql)
    }
    async fn record_fnf_cash(
        &self,
        ctx: &Context<'_>,
        input: Json<bank_cash::FnfCashInput>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::FnfCash)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        let date = ctx.data::<Entitlements>()?.business_date();
        bank_cash::settle(&db, &actor, input.0, date)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn return_salary_bank_settlement(
        &self,
        ctx: &Context<'_>,
        input: Json<bank_cash::ReturnInput>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::Reconcile)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_cash::return_salary(&db, &actor, input.0)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn save_bank_file_template(
        &self,
        ctx: &Context<'_>,
        input: Json<bank_types::SaveTemplate>,
    ) -> Result<Json<bank_templates::SavedTemplate>> {
        let actor = actor(ctx, BankPermission::Configure)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_templates::save(&db, &actor, input.0)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn prepare_salary_bank_batch(
        &self,
        ctx: &Context<'_>,
        input: Json<bank_types::PrepareBatch>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::Prepare)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_batch_prepare::prepare(&db, &actor, input.0)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn export_salary_bank_batch(
        &self,
        ctx: &Context<'_>,
        batch_id: Uuid,
        request_id: Uuid,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::Export)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_batch_finish::export(&db, &actor, batch_id, request_id)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn reconcile_salary_bank_batch(
        &self,
        ctx: &Context<'_>,
        input: Json<bank_types::ReconcileBatch>,
    ) -> Result<Json<Value>> {
        let actor = actor(ctx, BankPermission::Reconcile)?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        bank_batch_finish::reconcile(&db, &actor, input.0)
            .await
            .map(Json)
            .map_err(KabiPayError::into_graphql)
    }
}
