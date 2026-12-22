//! Explicit source review commands; client actor labels never authorize posting.
use async_graphql::{Context, Json, Object, Result, ID};
use kabipay_common::{
    context::ClientClaims,
    subgraph::{require_tenant_id, tenant_db},
    KabiPayError,
};
use kabipay_payables::{Action, PayableAuthority};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;
fn id(value: &ID) -> Result<Uuid> {
    Uuid::parse_str(value.as_str())
        .map_err(|_| KabiPayError::Validation("invalid source identity".into()).into_graphql())
}
fn authority(ctx: &Context<'_>, tenant: Uuid, action: Action) -> Result<PayableAuthority> {
    PayableAuthority::local(ctx.data::<ClientClaims>()?, tenant, action)
        .map_err(KabiPayError::into_graphql)
}
pub struct LiabilityQuery;
#[Object]
impl LiabilityQuery {
    async fn employee_payables(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
    ) -> Result<Json<serde_json::Value>> {
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        let actor = [
            Action::PayrollPrepare,
            Action::PayrollReview,
            Action::PayrollGenerate,
        ]
        .into_iter()
        .find_map(|action| PayableAuthority::local(claims, tenant, action).ok())
        .ok_or_else(|| KabiPayError::Unauthorised.into_graphql())?;
        let employee = id(&employee_id)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        actor
            .revalidate(&tx)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(l)||jsonb_build_object('outstanding_minor',b.outstanding_minor,'available_minor',b.available_minor) AS snapshot FROM employee_liability l CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=$1 AND l.employee_id=$2 ORDER BY l.created_at,l.id LIMIT 2001",[tenant.into(),employee.into()])).await.map_err(KabiPayError::from)?;
        if rows.len() > 2000 {
            return Err(KabiPayError::Validation(
                "employee ledger exceeds interactive bound; complete reconciliation is required"
                    .into(),
            )
            .into_graphql());
        }
        let liabilities = rows
            .into_iter()
            .map(|row| row.try_get::<serde_json::Value>("", "snapshot"))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(KabiPayError::from)?;
        let correction_count = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT COUNT(*) AS n FROM employee_salary_prepayment_correction WHERE tenant_id=$1 AND employee_id=$2",
            [tenant.into(),employee.into()])).await.map_err(KabiPayError::from)?
            .ok_or_else(|| KabiPayError::Internal("salary correction count unavailable".into()).into_graphql())?
            .try_get::<i64>("", "n").map_err(KabiPayError::from)?;
        if correction_count > 2000 {
            return Err(KabiPayError::Validation("employee salary correction ledger exceeds interactive bound".into()).into_graphql());
        }
        let prepayments=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(p)||jsonb_build_object('application',to_jsonb(a),'corrections',COALESCE((SELECT jsonb_agg(to_jsonb(c)||jsonb_build_object('refund_face_minor',l.amount_minor,'refund_settled_minor',(SELECT COALESCE(SUM(x.settled_minor-x.reversed_minor),0)::bigint FROM employee_liability_allocation x WHERE x.tenant_id=c.tenant_id AND x.liability_id=l.id),'refund_outstanding_minor',b.outstanding_minor,'refund_available_minor',b.available_minor) ORDER BY c.created_at,c.id) FROM employee_salary_prepayment_correction c LEFT JOIN employee_liability l ON l.tenant_id=c.tenant_id AND l.id=c.refund_liability_id AND l.employee_id=c.employee_id LEFT JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b ON TRUE WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id AND c.employee_id=p.employee_id),'[]'::jsonb)) AS snapshot FROM employee_salary_prepayment p LEFT JOIN employee_salary_prepayment_application a ON a.tenant_id=p.tenant_id AND a.prepayment_id=p.id WHERE p.tenant_id=$1 AND p.employee_id=$2 ORDER BY p.created_at,p.id LIMIT 2001",[tenant.into(),employee.into()])).await.map_err(KabiPayError::from)?;
        if prepayments.len() > 2000 {
            return Err(KabiPayError::Validation(
                "employee salary payment ledger exceeds interactive bound".into(),
            )
            .into_graphql());
        }
        let prepayments = prepayments
            .into_iter()
            .map(|row| row.try_get::<serde_json::Value>("", "snapshot"))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(KabiPayError::from)?;
        let slips=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT jsonb_build_object('id',p.id,'year',c.year,'month',c.month) AS snapshot FROM payslip p JOIN payroll_cycle c ON c.tenant_id=p.tenant_id AND c.id=p.payroll_cycle_id WHERE p.tenant_id=$1 AND p.employee_id=$2 AND c.status IN ('PROCESSED','LOCKED') ORDER BY c.year DESC,c.month DESC,p.id LIMIT 201",[tenant.into(),employee.into()])).await.map_err(KabiPayError::from)?;
        if slips.len() > 200 {
            return Err(KabiPayError::Validation(
                "payslip history exceeds interactive source review bound".into(),
            )
            .into_graphql());
        }
        let slips = slips
            .into_iter()
            .map(|row| row.try_get::<serde_json::Value>("", "snapshot"))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(KabiPayError::from)?;
        let proposals =
            crate::services::lwp_proposal_review::page(&tx, tenant, employee, None, 200, false)
                .await
                .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(Json(
            serde_json::json!({"liabilities":liabilities,"salary_payments":prepayments,"payslips":slips,"correction_proposals":proposals["rows"],"correction_next_cursor":proposals["next_cursor"],"recoverable_advances":"Loans is the authoritative terms and debt ledger"}),
        ))
    }
    async fn late_lwp_correction_proposals(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        after_created_at: Option<chrono::DateTime<chrono::Utc>>,
        after_id: Option<ID>,
        first: Option<i32>,
        state: Option<String>,
    ) -> Result<Json<serde_json::Value>> {
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        let actor = [
            Action::PayrollPrepare,
            Action::PayrollReview,
            Action::PayrollGenerate,
        ]
        .into_iter()
        .find_map(|action| PayableAuthority::local(claims, tenant, action).ok())
        .ok_or_else(|| KabiPayError::Unauthorised.into_graphql())?;
        let cursor = match (after_created_at, after_id) {
            (None, None) => None,
            (Some(date), Some(value)) => Some((date, id(&value)?)),
            _ => {
                return Err(KabiPayError::Validation(
                    "provide both correction cursor fields".into(),
                )
                .into_graphql())
            }
        };
        let include_closed = match state.as_deref().unwrap_or("PENDING") {
            "PENDING" => false,
            "ALL" => true,
            _ => {
                return Err(KabiPayError::Validation(
                    "correction state must be PENDING or ALL".into(),
                )
                .into_graphql())
            }
        };
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        actor
            .revalidate(&tx)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let value = crate::services::lwp_proposal_review::page(
            &tx,
            tenant,
            id(&employee_id)?,
            cursor,
            first.unwrap_or(200),
            include_closed,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(Json(value))
    }
    async fn late_lwp_correction_preview(
        &self,
        ctx: &Context<'_>,
        payslip_id: ID,
    ) -> Result<Json<serde_json::Value>> {
        let tenant = require_tenant_id(ctx)?;
        let actor = authority(ctx, tenant, Action::PayrollPrepare)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        actor
            .revalidate(&tx)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let result = crate::services::payroll_lwp_correction::preview(
            &tx,
            tenant,
            id(&payslip_id)?,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?
                .business_date(),
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(Json(result))
    }
    async fn payroll_liability_policy(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Json<crate::services::payroll_lwp_correction::PolicyState>> {
        let tenant = require_tenant_id(ctx)?;
        let actor = authority(ctx, tenant, Action::PayrollConfigure)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        actor
            .revalidate(&tx)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let value = crate::services::payroll_lwp_correction::policy_state(
            &tx,
            tenant,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?
                .business_date(),
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(Json(value))
    }
}
pub struct LiabilityMutation;
#[Object]
impl LiabilityMutation {
    async fn record_salary_prepayment(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        year: i32,
        month: i32,
        amount: String,
        value_date: chrono::NaiveDate,
        account_reference: String,
        payment_reference: String,
        evidence: Json<serde_json::Value>,
        command_key: String,
    ) -> Result<ID> {
        let tenant = require_tenant_id(ctx)?;
        let actor = authority(ctx, tenant, Action::PayrollPrepare)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        let amount = rust_decimal::Decimal::from_str_exact(&amount).map_err(|_| {
            KabiPayError::Validation("invalid actual salary payment amount".into()).into_graphql()
        })?;
        let result = kabipay_payables::salary::record_prepayment(
            &tx,
            &actor,
            id(&employee_id)?,
            year,
            month,
            kabipay_payables::minor(amount).map_err(KabiPayError::into_graphql)?,
            value_date,
            &account_reference,
            &payment_reference,
            evidence.0,
            &command_key,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(ID(result.to_string()))
    }
    async fn save_payroll_liability_policy(
        &self,
        ctx: &Context<'_>,
        input: Json<crate::services::payroll_lwp_correction::Policy>,
        expected_revision: i32,
    ) -> Result<Json<crate::services::payroll_lwp_correction::Policy>> {
        let tenant = require_tenant_id(ctx)?;
        let actor = authority(ctx, tenant, Action::PayrollConfigure)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        let result = crate::services::payroll_lwp_correction::save_policy(
            &tx,
            &actor,
            input.0,
            expected_revision,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(Json(result))
    }
    async fn propose_late_lwp_correction(
        &self,
        ctx: &Context<'_>,
        payslip_id: ID,
        source_version: String,
        assessment: Json<serde_json::Value>,
        reason: String,
    ) -> Result<ID> {
        let tenant = require_tenant_id(ctx)?;
        let actor = authority(ctx, tenant, Action::PayrollPrepare)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        let value = crate::services::payroll_lwp_correction::propose(
            &tx,
            &actor,
            id(&payslip_id)?,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?
                .business_date(),
            &source_version,
            assessment.0,
            &reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(ID(value.to_string()))
    }
    async fn reject_late_lwp_correction(
        &self,
        ctx: &Context<'_>,
        proposal_id: ID,
        reason: String,
    ) -> Result<ID> {
        let tenant = require_tenant_id(ctx)?;
        let actor = authority(ctx, tenant, Action::PayrollReview)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        let value =
            crate::services::lwp_proposal_review::reject(&tx, &actor, id(&proposal_id)?, &reason)
                .await
                .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(ID(value.to_string()))
    }
    async fn approve_late_lwp_correction(&self, ctx: &Context<'_>, proposal_id: ID) -> Result<ID> {
        let tenant = require_tenant_id(ctx)?;
        let actor = authority(ctx, tenant, Action::PayrollReview)?;
        let db = tenant_db(ctx, tenant).await?;
        let tx = db.begin().await.map_err(KabiPayError::from)?;
        let value = crate::services::payroll_lwp_correction::approve(
            &tx,
            &actor,
            id(&proposal_id)?,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?
                .business_date(),
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit().await.map_err(KabiPayError::from)?;
        Ok(ID(value.to_string()))
    }
}
