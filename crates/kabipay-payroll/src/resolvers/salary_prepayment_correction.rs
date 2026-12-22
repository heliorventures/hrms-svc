//! Evidenced salary-payment correction; the service owns all financial writes.
use async_graphql::{Context, Json, Object, Result};
use kabipay_common::{
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};
use kabipay_payables::{Action, PayableAuthority};
use sea_orm::TransactionTrait;

pub struct SalaryPrepaymentCorrectionMutation;

#[Object]
impl SalaryPrepaymentCorrectionMutation {
    async fn correct_salary_prepayment(
        &self,
        ctx: &Context<'_>,
        input: Json<serde_json::Value>,
    ) -> Result<Json<serde_json::Value>> {
        let claims = require_client_claims(ctx)?;
        let tenant = require_tenant_id(ctx)?;
        let authority = PayableAuthority::local(claims, tenant, Action::PayrollPrepare)
            .map_err(KabiPayError::into_graphql)?;
        let request: kabipay_payables::salary_correction::CorrectionRequest =
            serde_json::from_value(input.0).map_err(|_| {
                KabiPayError::Validation("salary correction input is invalid".into()).into_graphql()
            })?;
        let db = tenant_db(ctx, tenant).await?;
        let business_date = ctx.data::<kabipay_common::entitlements::Entitlements>()?.business_date();
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        let receipt = kabipay_payables::salary_correction::correct(&tx, &authority, business_date, request)
            .await
            .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(Json(receipt))
    }
}
