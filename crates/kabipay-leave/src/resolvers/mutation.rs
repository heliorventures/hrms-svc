//! Write operations for the leave domain.

use async_graphql::{Context, Object, Result, ID};
use kabipay_common::{
    client_data_scope::data_scope_from_context,
    context::{ScopeType, PERM_LEAVE_APPROVE, PERM_LEAVE_MANAGE, PERM_LEAVE_SUBMIT},
    subgraph::{ops_db, require_client_claims, require_tenant_id, tenant_db},
    tenant_business_clock::TenantBusinessClock,
    KabiPayError,
};
use rust_decimal::Decimal;
use std::str::FromStr;

use crate::resolvers::query::parse_uuid;
use crate::resolvers::types::{
    AdjustLeaveBalanceEntitlementInput, CompOffClaimDto, CompOffPolicyDto, LeaveBalanceDto,
    LeavePolicyDto, LeaveRequestDto, LeaveTypeDto, SubmitCompOffClaimInput,
    SubmitLeaveRequestInput, UpsertCompOffPolicyInput, UpsertLeaveBalanceInput,
    UpsertLeavePolicyInput, UpsertLeaveTypeInput,
};
use crate::services::{leave_admin, leave_service};

pub struct MutationRoot;

pub(super) fn parse_dec(raw: &str, field: &'static str) -> Result<Decimal> {
    Decimal::from_str(raw.trim())
        .map_err(|e| KabiPayError::Validation(format!("invalid {field}: {e}")).into_graphql())
}

fn require_exact_leave_scope(
    ctx: &Context<'_>,
    permission: &'static str,
    allowed: &[ScopeType],
) -> Result<ScopeType> {
    let scope = data_scope_from_context(ctx, permission)?;
    if !allowed.contains(&scope) {
        return Err(KabiPayError::Forbidden(format!(
            "{permission} permission does not have a suitable explicit scope"
        ))
        .into_graphql());
    }
    Ok(scope)
}

fn require_leave_submit(ctx: &Context<'_>) -> Result<()> {
    require_exact_leave_scope(ctx, PERM_LEAVE_SUBMIT, &[ScopeType::Self_]).map(|_| ())
}

fn leave_approval_scope(ctx: &Context<'_>) -> Result<ScopeType> {
    require_exact_leave_scope(ctx, PERM_LEAVE_APPROVE, &[ScopeType::Team, ScopeType::All])
}

pub(super) fn require_leave_admin(ctx: &Context<'_>) -> Result<()> {
    require_exact_leave_scope(ctx, PERM_LEAVE_MANAGE, &[ScopeType::All]).map(|_| ())
}

#[Object]
impl MutationRoot {
    async fn close_automatic_comp_off_review(
        &self, ctx: &Context<'_>, source_id: ID, expected_version: i64,
        expected_snapshot: async_graphql::Json<serde_json::Value>, reason: String,
    ) -> Result<bool> {
        require_leave_admin(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let tenant = require_tenant_id(ctx)?;
        let clock = TenantBusinessClock::load(ops_db(ctx)?, tenant).await.map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::comp_off_earning_approval::close_calendar_review(&db, tenant, clock,
            crate::services::comp_off_earning_approval::CalendarReviewClosure {
                source_id: parse_uuid(&source_id,"sourceId")?, actor, expected_version,
                expected_snapshot: &expected_snapshot.0, reason: &reason,
            }).await.map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }
    async fn review_leave_policy_correction(&self, ctx: &Context<'_>, input: super::history_correction::ReviewLeavePolicyCorrectionInput) -> Result<ID> {
        super::history_correction::review_policy(ctx,input).await
    }
    async fn correct_leave_history(&self, ctx: &Context<'_>, employee_id: ID, leave_type_id: ID, policy_correction_ids: Vec<ID>, request_id: ID, reason: String, reviewed: async_graphql::Json<serde_json::Value>) -> Result<ID> {
        super::history_correction::apply(ctx,employee_id,leave_type_id,policy_correction_ids,request_id,reason,reviewed).await
    }
    async fn review_leave_period_policy(&self, ctx: &Context<'_>, employee_id: ID, leave_type_id: ID, period: chrono::NaiveDate, reason: String) -> Result<bool> {
        require_leave_admin(ctx)?;
        let tenant=require_tenant_id(ctx)?;
        let actor=require_client_claims(ctx)?.sub;
        let db=tenant_db(ctx,tenant).await?;
        crate::services::policy_history::review_period_attribution(&db,tenant,actor,parse_uuid(&employee_id,"employeeId")?,parse_uuid(&leave_type_id,"leaveTypeId")?,period,&reason).await.map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }
    async fn review_leave_year_close(&self, ctx: &Context<'_>, employee_id: ID, leave_type_id: ID, year: i32, policy_version_id: ID, opening_carry: String, used: String, reserved: String, encashed: String, reason: String) -> Result<ID> {
        require_leave_admin(ctx)?;
        let tenant=require_tenant_id(ctx)?;
        let actor=require_client_claims(ctx)?.sub;
        let today=TenantBusinessClock::load(ops_db(ctx)?,tenant).await.map_err(KabiPayError::into_graphql)?.now_date();
        let db=tenant_db(ctx,tenant).await?;
        let id=crate::services::policy_history::record_year_close_review(&db,tenant,actor,today,crate::services::policy_history::YearCloseReview {
            employee:parse_uuid(&employee_id,"employeeId")?, leave_type:parse_uuid(&leave_type_id,"leaveTypeId")?, year,
            policy_version:parse_uuid(&policy_version_id,"policyVersionId")?, opening_carry:parse_dec(&opening_carry,"openingCarry")?,
            used:parse_dec(&used,"used")?, reserved:parse_dec(&reserved,"reserved")?, encashed:parse_dec(&encashed,"encashed")?, reason:&reason,
        }).await.map_err(KabiPayError::into_graphql)?;
        Ok(ID(id.to_string()))
    }
    async fn snapshot_leave_policy_history(&self, ctx: &Context<'_>, policy_id: ID, effective_from: chrono::NaiveDate, expiry_mode: String, reason: String) -> Result<ID> {
        require_leave_admin(ctx)?;
        let tenant=require_tenant_id(ctx)?;
        let actor=require_client_claims(ctx)?.sub;
        let db=tenant_db(ctx,tenant).await?;
        let id=crate::services::policy_history::snapshot_current_policy(&db,tenant,actor,parse_uuid(&policy_id,"policyId")?,effective_from,&expiry_mode,&reason).await.map_err(KabiPayError::into_graphql)?;
        Ok(ID(id.to_string()))
    }
    async fn activate_half_day_leave_summary(
        &self, ctx: &Context<'_>, employee_id: ID, leave_type_id: ID, year: i32,
        request_id: ID, reason: String, reviewed: async_graphql::Json<serde_json::Value>,
    ) -> Result<bool> {
        require_leave_admin(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let tenant = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::day_transition_store::activate(
            &db, tenant, actor, parse_uuid(&employee_id,"employeeId")?,
            parse_uuid(&leave_type_id,"leaveTypeId")?, year, parse_uuid(&request_id,"requestId")?,
            &reason, &reviewed.0,
        ).await.map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }
    async fn reconcile_leave_accrual(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        leave_type_id: ID,
        year: i32,
        reason: String,
        reviewed: async_graphql::Json<serde_json::Value>,
    ) -> Result<String> {
        require_leave_admin(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let tenant = require_tenant_id(ctx)?;
        let today = TenantBusinessClock::load(ops_db(ctx)?, tenant)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant).await?;
        let delta = crate::services::policy_accrual::reconcile_reviewed(
            &db,
            tenant,
            actor,
            parse_uuid(&employee_id, "employeeId")?,
            parse_uuid(&leave_type_id, "leaveTypeId")?,
            year,
            today,
            &reason,
            &reviewed.0,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(delta.to_string())
    }
    async fn enroll_leave_accrual_baseline(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        leave_type_id: ID,
        year: i32,
        through: Option<chrono::NaiveDate>,
        prior_carry: String,
        reason: String,
        reviewed: async_graphql::Json<serde_json::Value>,
    ) -> Result<bool> {
        require_leave_admin(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let tenant = require_tenant_id(ctx)?;
        let today = TenantBusinessClock::load(ops_db(ctx)?, tenant)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant).await?;
        crate::services::policy_accrual::enroll_reviewed_baseline(
            &db,
            tenant,
            actor,
            parse_uuid(&employee_id, "employeeId")?,
            parse_uuid(&leave_type_id, "leaveTypeId")?,
            year,
            today,
            through,
            parse_dec(&prior_carry, "priorCarry")?,
            &reason,
            &reviewed.0,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }
    async fn provision_leave_balances_page(
        &self,
        ctx: &Context<'_>,
        year: i32,
        after: Option<ID>,
    ) -> Result<Vec<super::types::LeaveAccrualOutcome>> {
        require_leave_admin(ctx)?;
        let tenant = require_tenant_id(ctx)?;
        let today = TenantBusinessClock::load(ops_db(ctx)?, tenant)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant).await?;
        let cursor = after
            .as_ref()
            .map(|id| parse_uuid(id, "after"))
            .transpose()?;
        let rows =
            crate::services::policy_accrual::run_batch(&db, tenant, year, today, cursor, 200)
                .await
                .map_err(KabiPayError::into_graphql)?;
        Ok(rows
            .into_iter()
            .map(|row| super::types::LeaveAccrualOutcome {
                employee_id: ID(row.employee_id.to_string()),
                balances_updated: row.balances_updated as i32,
                review: row.review,
            })
            .collect())
    }
    async fn decide_automatic_comp_off_earning(
        &self, ctx: &Context<'_>, source_id: ID, expected_version: i64,
        expected_snapshot: async_graphql::Json<serde_json::Value>, approve: bool, reason: String,
    ) -> Result<bool> {
        require_leave_admin(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let tenant = require_tenant_id(ctx)?;
        let clock = TenantBusinessClock::load(ops_db(ctx)?, tenant).await.map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::comp_off_earning_approval::decide(&db, tenant, clock,
            crate::services::comp_off_earning_approval::EarningDecision { source_id: parse_uuid(&source_id,"sourceId")?, actor,
                expected_version, expected_snapshot: &expected_snapshot.0, approve, reason: &reason }).await.map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }
    async fn retain_reviewed_comp_off_credit(
        &self,
        ctx: &Context<'_>,
        source_id: ID,
        expected_version: i64,
        expected_snapshot: async_graphql::Json<serde_json::Value>,
        reason: String,
    ) -> Result<bool> {
        require_leave_admin(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let tenant = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::comp_off_automatic::retain_reviewed_credit(
            &db,
            tenant,
            parse_uuid(&source_id, "sourceId")?,
            actor,
            expected_version,
            &expected_snapshot.0,
            &reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }
    async fn submit_comp_off_claim(
        &self,
        ctx: &Context<'_>,
        input: SubmitCompOffClaimInput,
    ) -> Result<CompOffClaimDto> {
        require_leave_submit(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let today = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = kabipay_common::subgraph::resolve_client_employee_id(ctx, &db, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let units = parse_dec(&input.units, "units")?;
        Ok(crate::services::comp_off::submit_claim(
            &db,
            tenant_id,
            employee_id,
            today,
            input.worked_date,
            units,
            input.reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?
        .into())
    }

    async fn decide_comp_off_claim(
        &self,
        ctx: &Context<'_>,
        claim_id: ID,
        approve: bool,
        reason: Option<String>,
    ) -> Result<CompOffClaimDto> {
        let claims = require_client_claims(ctx)?;
        let scope = leave_approval_scope(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let actor = kabipay_common::client_data_scope::resolve_viewer_employee(ctx, &db, tenant_id)
            .await?
            .ok_or_else(|| {
                KabiPayError::Forbidden("Comp-off decisions require a linked employee.".into())
                    .into_graphql()
            })?;
        let id = parse_uuid(&claim_id, "claimId")?;
        crate::services::comp_off::claim_target(&db, tenant_id, id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let today = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        Ok(crate::services::comp_off::decide_claim(
            &db,
            tenant_id,
            id,
            claims.sub,
            actor.employee_id,
            scope,
            today,
            approve,
            reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?
        .into())
    }

    async fn cancel_comp_off_claim(
        &self,
        ctx: &Context<'_>,
        claim_id: ID,
    ) -> Result<CompOffClaimDto> {
        require_leave_submit(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = kabipay_common::subgraph::resolve_client_employee_id(ctx, &db, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(crate::services::comp_off::cancel_claim(
            &db,
            tenant_id,
            parse_uuid(&claim_id, "claimId")?,
            employee_id,
        )
        .await
        .map_err(KabiPayError::into_graphql)?
        .into())
    }

    async fn upsert_comp_off_policy(
        &self,
        ctx: &Context<'_>,
        input: UpsertCompOffPolicyInput,
    ) -> Result<CompOffPolicyDto> {
        require_leave_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let parse_opt =
            |value: &Option<ID>, field| value.as_ref().map(|v| parse_uuid(v, field)).transpose();
        Ok(crate::services::comp_off::upsert_policy(
            &db,
            tenant_id,
            parse_opt(&input.id, "id")?,
            parse_opt(&input.designation_id, "designationId")?,
            parse_opt(&input.employee_id, "employeeId")?,
            input.enabled,
            input.validity_days,
            input.claim_deadline_days,
            input
                .monthly_earning_limit
                .as_deref()
                .map(|v| parse_dec(v, "monthlyEarningLimit"))
                .transpose()?,
            input
                .yearly_earning_limit
                .as_deref()
                .map(|v| parse_dec(v, "yearlyEarningLimit"))
                .transpose()?,
            input
                .max_unused_balance
                .as_deref()
                .map(|v| parse_dec(v, "maxUnusedBalance"))
                .transpose()?,
            input.allow_approved_leave_cancellation,
            input.earning_approval_mode,
        )
        .await
        .map_err(KabiPayError::into_graphql)?
        .into())
    }

    async fn cancel_approved_comp_off_leave(
        &self,
        ctx: &Context<'_>,
        leave_request_id: ID,
    ) -> Result<LeaveRequestDto> {
        require_leave_admin(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let business_date = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant_id).await?;
        let model = leave_service::cancel_approved_comp_off_leave(
            &db,
            tenant_id,
            business_date,
            parse_uuid(&leave_request_id, "leaveRequestId")?,
            claims.sub,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(model.into())
    }

    /// Create a PENDING leave request and reserve days against the annual balance.
    async fn submit_leave_request(
        &self,
        ctx: &Context<'_>,
        input: SubmitLeaveRequestInput,
    ) -> Result<LeaveRequestDto> {
        require_leave_submit(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let business_date = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant_id).await?;
        let leave_type_id = parse_uuid(&input.leave_type_id, "leaveTypeId")?;
        let supporting_document_file_storage_id = input
            .supporting_document_file_storage_id
            .as_ref()
            .map(|id| parse_uuid(id, "supportingDocumentFileStorageId"))
            .transpose()?;
        let m = leave_service::submit_leave_request(
            &db,
            ops_db(ctx)?,
            tenant_id,
            business_date,
            claims.sub,
            claims.employee_id,
            leave_type_id,
            input.from_date,
            input.to_date,
            input.is_half_day,
            input.half_day_session,
            input.reason,
            input.supporting_document_reference,
            supporting_document_file_storage_id,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveRequestDto::from(m))
    }

    /// Set a PENDING request to APPROVED and credit used leave (see `submit_leave_request` balance flow).
    async fn approve_leave_request(
        &self,
        ctx: &Context<'_>,
        leave_request_id: ID,
        expected_workflow_step_id: ID,
    ) -> Result<LeaveRequestDto> {
        let claims = require_client_claims(ctx)?;
        let scope = leave_approval_scope(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let business_date = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant_id).await?;
        let id = parse_uuid(&leave_request_id, "leaveRequestId")?;
        let expected_step_id = parse_uuid(&expected_workflow_step_id, "expectedWorkflowStepId")?;
        let m = leave_service::approve_leave_request(
            &db,
            ops_db(ctx)?,
            tenant_id,
            business_date,
            id,
            expected_step_id,
            claims.sub,
            claims.employee_id,
            scope,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveRequestDto::from(m))
    }

    /// Reject a PENDING request and release the balance reservation.
    async fn reject_leave_request(
        &self,
        ctx: &Context<'_>,
        leave_request_id: ID,
        expected_workflow_step_id: ID,
        reason: Option<String>,
    ) -> Result<LeaveRequestDto> {
        let claims = require_client_claims(ctx)?;
        let scope = leave_approval_scope(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let business_date = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant_id).await?;
        let id = parse_uuid(&leave_request_id, "leaveRequestId")?;
        let expected_step_id = parse_uuid(&expected_workflow_step_id, "expectedWorkflowStepId")?;
        let m = leave_service::reject_leave_request(
            &db,
            tenant_id,
            business_date,
            id,
            expected_step_id,
            claims.sub,
            claims.employee_id,
            scope,
            reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveRequestDto::from(m))
    }

    /// Withdraw own **PENDING** leave request (releases balance hold; cancels workflow when present).
    async fn cancel_leave_request(
        &self,
        ctx: &Context<'_>,
        leave_request_id: ID,
    ) -> Result<LeaveRequestDto> {
        require_leave_submit(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let business_date = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let db = tenant_db(ctx, tenant_id).await?;
        let id = parse_uuid(&leave_request_id, "leaveRequestId")?;
        let m = leave_service::cancel_leave_request(
            &db,
            tenant_id,
            business_date,
            id,
            claims.sub,
            claims.employee_id,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveRequestDto::from(m))
    }

    async fn upsert_leave_type(
        &self,
        ctx: &Context<'_>,
        input: UpsertLeaveTypeInput,
    ) -> Result<LeaveTypeDto> {
        require_leave_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let id = input
            .id
            .as_ref()
            .map(|i| parse_uuid(i, "leaveTypeId"))
            .transpose()?;
        let m = leave_admin::upsert_leave_type(
            &db,
            tenant_id,
            id,
            input.name,
            input.code,
            input.is_paid,
            input.carry_forward,
            input.max_carry_forward_days,
            input.sandwich_rule,
            input.half_day_allowed,
            input.requires_document,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveTypeDto::from(m))
    }

    async fn delete_leave_type(
        &self,
        ctx: &Context<'_>,
        leave_type_id: ID,
    ) -> Result<LeaveTypeDto> {
        require_leave_admin(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let id = parse_uuid(&leave_type_id, "leaveTypeId")?;
        let deleted_by = Some(claims.sub);
        let m = leave_admin::soft_delete_leave_type(&db, tenant_id, id, deleted_by)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveTypeDto::from(m))
    }

    async fn upsert_leave_policy(
        &self,
        ctx: &Context<'_>,
        input: UpsertLeavePolicyInput,
    ) -> Result<LeavePolicyDto> {
        require_leave_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let id = input
            .id
            .as_ref()
            .map(|i| parse_uuid(i, "leavePolicyId"))
            .transpose()?;
        let lt = parse_uuid(&input.leave_type_id, "leaveTypeId")?;
        let accrual_days = match &input.accrual_days {
            None => None,
            Some(s) if s.trim().is_empty() => None,
            Some(s) => Some(parse_dec(s, "accrualDays")?),
        };
        let m = leave_admin::upsert_leave_policy(
            &db,
            tenant_id,
            id,
            lt,
            input.applicable_to,
            input.annual_entitlement,
            input.accrual_frequency,
            accrual_days,
            input.max_consecutive_days,
            input.min_notice_days,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeavePolicyDto::from(m))
    }

    async fn delete_leave_policy(&self, ctx: &Context<'_>, leave_policy_id: ID) -> Result<bool> {
        require_leave_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let id = parse_uuid(&leave_policy_id, "leavePolicyId")?;
        leave_admin::delete_leave_policy(&db, tenant_id, id)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    async fn upsert_leave_balance(
        &self,
        ctx: &Context<'_>,
        input: UpsertLeaveBalanceInput,
    ) -> Result<LeaveBalanceDto> {
        require_leave_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let emp = parse_uuid(&input.employee_id, "employeeId")?;
        let lt = parse_uuid(&input.leave_type_id, "leaveTypeId")?;
        let entitled = parse_dec(&input.entitled_days, "entitledDays")?;
        let used = parse_dec(&input.used_days, "usedDays")?;
        let pending = parse_dec(&input.pending_days, "pendingDays")?;
        let carried = parse_dec(&input.carried_forward_days, "carriedForwardDays")?;
        let m = leave_service::upsert_leave_balance(
            &db, tenant_id, emp, lt, input.year, entitled, used, pending, carried,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveBalanceDto::from(m))
    }

    async fn adjust_leave_balance_entitlement(
        &self,
        ctx: &Context<'_>,
        input: AdjustLeaveBalanceEntitlementInput,
    ) -> Result<LeaveBalanceDto> {
        require_leave_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let emp = parse_uuid(&input.employee_id, "employeeId")?;
        let lt = parse_uuid(&input.leave_type_id, "leaveTypeId")?;
        let delta = parse_dec(&input.entitled_delta, "entitledDelta")?;
        let m = leave_service::adjust_leave_balance_entitlement(
            &db, tenant_id, emp, lt, input.year, delta,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(LeaveBalanceDto::from(m))
    }

    /// Upsert **leave_balance** rows for **all** active employees from published leave policies
    /// (annual entitlement, or MONTHLY accrual Ãƒâ€” 12). Returns how many employee/type/year rows were written.
    async fn provision_leave_balances_from_policies(
        &self,
        ctx: &Context<'_>,
        year: i32,
    ) -> Result<i32> {
        require_leave_admin(ctx)?;
        let _ = year;
        Err(KabiPayError::Validation(
            "use the paged leave accrual action to see employee review outcomes".into(),
        )
        .into_graphql())
    }
}

#[cfg(test)]
mod authorization_tests {
    use super::*;
    use async_graphql::{EmptySubscription, Object, Request, Schema};
    use kabipay_common::context::{
        ClientClaims, CLIENT_JWT_ISSUER, PERM_LEAVE_MANAGE, PERM_LEAVE_READ, PERM_LEAVE_SUBMIT,
    };
    use kabipay_common::subgraph::TenantId;
    use std::collections::HashMap;
    use uuid::Uuid;

    struct TestQuery;

    #[Object]
    impl TestQuery {
        async fn api_version(&self) -> &str {
            "test"
        }
    }

    fn claims(permission: Option<&str>, scope: Option<&str>) -> ClientClaims {
        let permissions = permission.into_iter().map(str::to_owned).collect();
        let permission_scopes = permission
            .zip(scope)
            .map(|(permission, scope)| HashMap::from([(permission.to_owned(), scope.to_owned())]))
            .unwrap_or_default();
        ClientClaims {
            sub: Uuid::new_v4(),
            iss: CLIENT_JWT_ISSUER.into(),
            exp: 0,
            iat: 0,
            tenant_id: Uuid::new_v4(),
            email: String::new(),
            employee_id: Some(Uuid::new_v4()),
            must_change_password: false,
            roles: vec![],
            permissions,
            permission_scopes,
            resource_scopes: HashMap::new(),
        }
    }

    async fn execute_mutation(claims: ClientClaims, mutation: &str) -> async_graphql::Response {
        let tenant_id = claims.tenant_id;
        Schema::build(TestQuery, MutationRoot, EmptySubscription)
            .data(TenantId(tenant_id))
            .data(claims)
            .finish()
            .execute(Request::new(mutation))
            .await
    }

    fn mutation_inventory() -> Vec<(&'static str, String)> {
        let id = Uuid::new_v4();
        vec![
            (PERM_LEAVE_MANAGE, format!("mutation {{ correctLeaveHistory(employeeId: \"{id}\", leaveTypeId: \"{id}\", policyCorrectionIds: [\"{id}\"], requestId: \"{id}\", reason: \"Reviewed correction\", reviewed: {{}}) }}")),
            (PERM_LEAVE_MANAGE, format!("mutation {{ reviewLeavePolicyCorrection(input: {{ originalVersionId: \"{id}\", mode: \"MONTHLY\", rate: \"1.5\", carryEnabled: true, maxCarryDays: \"1\", expiryMode: \"STANDARD\", reason: \"Reviewed correction\" }}) }}")),
            (PERM_LEAVE_MANAGE, format!("mutation {{ decideAutomaticCompOffEarning(sourceId: \"{id}\", expectedVersion: 1, expectedSnapshot: {{}}, approve: true, reason: \"Reviewed earning\") }}")),
            (
                PERM_LEAVE_MANAGE,
                format!("mutation {{ activateHalfDayLeaveSummary(employeeId: \"{id}\", leaveTypeId: \"{id}\", year: 2026, requestId: \"{id}\", reason: \"Reviewed legacy opening\", reviewed: {{}}) }}"),
            ),
            (
                PERM_LEAVE_SUBMIT,
                format!(
                    "mutation {{ submitLeaveRequest(input: {{ leaveTypeId: \"{id}\", fromDate: \"2026-08-27\", toDate: \"2026-08-27\", isHalfDay: false }}) {{ id }} }}"
                ),
            ),
            (
                PERM_LEAVE_APPROVE,
                format!(
                    "mutation {{ approveLeaveRequest(leaveRequestId: \"{id}\", expectedWorkflowStepId: \"{id}\") {{ id }} }}"
                ),
            ),
            (
                PERM_LEAVE_APPROVE,
                format!(
                    "mutation {{ rejectLeaveRequest(leaveRequestId: \"{id}\", expectedWorkflowStepId: \"{id}\", reason: \"invalid\") {{ id }} }}"
                ),
            ),
            (
                PERM_LEAVE_SUBMIT,
                format!("mutation {{ cancelLeaveRequest(leaveRequestId: \"{id}\") {{ id }} }}"),
            ),
            (
                PERM_LEAVE_MANAGE,
                "mutation { upsertLeaveType(input: { name: \"Annual\", code: \"AL\", isPaid: true, carryForward: false, sandwichRule: false, halfDayAllowed: true, requiresDocument: false }) { id } }".into(),
            ),
            (
                PERM_LEAVE_MANAGE,
                format!("mutation {{ deleteLeaveType(leaveTypeId: \"{id}\") {{ id }} }}"),
            ),
            (
                PERM_LEAVE_MANAGE,
                format!(
                    "mutation {{ upsertLeavePolicy(input: {{ leaveTypeId: \"{id}\" }}) {{ id }} }}"
                ),
            ),
            (
                PERM_LEAVE_MANAGE,
                format!("mutation {{ deleteLeavePolicy(leavePolicyId: \"{id}\") }}"),
            ),
            (
                PERM_LEAVE_MANAGE,
                format!(
                    "mutation {{ upsertLeaveBalance(input: {{ employeeId: \"{id}\", leaveTypeId: \"{id}\", year: 2026, entitledDays: \"12\", usedDays: \"0\", pendingDays: \"0\", carriedForwardDays: \"0\" }}) {{ id }} }}"
                ),
            ),
            (
                PERM_LEAVE_MANAGE,
                format!(
                    "mutation {{ adjustLeaveBalanceEntitlement(input: {{ employeeId: \"{id}\", leaveTypeId: \"{id}\", year: 2026, entitledDelta: \"1\" }}) {{ id }} }}"
                ),
            ),
            (
                PERM_LEAVE_MANAGE,
                "mutation { provisionLeaveBalancesPage(year: 2026) { employeeId balancesUpdated review } }".into(),
            ),
        ]
    }

    fn assert_exact_permission_denied_before_db(
        response: &async_graphql::Response,
        permission: &str,
    ) {
        assert_eq!(
            response.errors.len(),
            1,
            "unexpected response: {response:?}"
        );
        let message = &response.errors[0].message;
        assert!(
            message.contains(permission),
            "expected exact {permission} denial, got: {message}"
        );
        assert!(!message.contains("TenantDbCache"));
        assert!(!message.contains("database"));
    }

    fn assert_authorization_reached_db(response: &async_graphql::Response, permission: &str) {
        assert_eq!(
            response.errors.len(),
            1,
            "unexpected response: {response:?}"
        );
        let message = &response.errors[0].message;
        assert!(
            !message.contains(permission),
            "valid exact authority was rejected: {message}"
        );
        let code = response.errors[0]
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.get("code"))
            .cloned();
        assert_eq!(
            code,
            Some(async_graphql::Value::from("INTERNAL_ERROR")),
            "valid authority did not reach the tenant database boundary: {message}"
        );
    }

    #[tokio::test]
    async fn closing_comp_off_review_requires_exact_leave_manage_all_before_database_access() {
        let mutation = "mutation { closeAutomaticCompOffReview(sourceId: \"00000000-0000-0000-0000-000000000001\", expectedVersion: 1, expectedSnapshot: {}, reason: \"reviewed\") }";
        for scope in [None, Some("SELF"), Some("TEAM")] {
            let response = execute_mutation(claims(Some(PERM_LEAVE_MANAGE), scope), mutation).await;
            assert_exact_permission_denied_before_db(&response, PERM_LEAVE_MANAGE);
        }
        let response = execute_mutation(claims(None, None), mutation).await;
        assert_exact_permission_denied_before_db(&response, PERM_LEAVE_MANAGE);
        let response = execute_mutation(claims(Some(PERM_LEAVE_MANAGE), Some("ALL")), mutation).await;
        assert_authorization_reached_db(&response, PERM_LEAVE_MANAGE);
    }

    #[tokio::test]
    async fn retaining_comp_off_requires_exact_leave_manage_all_before_database_access() {
        let mutation = "mutation { retainReviewedCompOffCredit(sourceId: \"00000000-0000-0000-0000-000000000001\", expectedVersion: 1, expectedSnapshot: {}, reason: \"reviewed\") }";
        for scope in [None, Some("SELF"), Some("TEAM")] {
            let response = execute_mutation(claims(Some(PERM_LEAVE_MANAGE), scope), mutation).await;
            assert_exact_permission_denied_before_db(&response, PERM_LEAVE_MANAGE);
        }
        let response = execute_mutation(claims(None, None), mutation).await;
        assert_exact_permission_denied_before_db(&response, PERM_LEAVE_MANAGE);
    }
    #[tokio::test]
    async fn listed_leave_mutations_deny_missing_and_sibling_permissions_before_db_access() {
        for (required_permission, mutation) in mutation_inventory() {
            let missing = execute_mutation(claims(None, None), &mutation).await;
            assert_exact_permission_denied_before_db(&missing, required_permission);

            let sibling =
                execute_mutation(claims(Some(PERM_LEAVE_READ), Some("ALL")), &mutation).await;
            assert_exact_permission_denied_before_db(&sibling, required_permission);
        }
    }

    #[tokio::test]
    async fn listed_leave_mutations_reject_missing_malformed_or_unsuitable_exact_scope() {
        for (required_permission, mutation) in mutation_inventory() {
            let unsuitable_scopes: &[Option<&str>] = match required_permission {
                PERM_LEAVE_SUBMIT => &[None, Some("INVALID"), Some("TEAM"), Some("ALL")],
                PERM_LEAVE_APPROVE => &[None, Some("INVALID"), Some("SELF"), Some("DEPARTMENT")],
                PERM_LEAVE_MANAGE => &[
                    None,
                    Some("INVALID"),
                    Some("SELF"),
                    Some("TEAM"),
                    Some("DEPARTMENT"),
                ],
                _ => unreachable!("inventory contains only leave mutation authorities"),
            };

            for scope in unsuitable_scopes {
                let response =
                    execute_mutation(claims(Some(required_permission), *scope), &mutation).await;
                assert_exact_permission_denied_before_db(&response, required_permission);
            }
        }
    }

    #[tokio::test]
    async fn suitable_exact_scope_allows_each_mutation_to_reach_its_loader_boundary() {
        assert_eq!(mutation_inventory().len(), 15);
        for (required_permission, mutation) in mutation_inventory() {
            let scope = match required_permission {
                PERM_LEAVE_SUBMIT => "SELF",
                PERM_LEAVE_APPROVE => "TEAM",
                PERM_LEAVE_MANAGE => "ALL",
                _ => unreachable!("inventory contains only leave mutation authorities"),
            };
            let response =
                execute_mutation(claims(Some(required_permission), Some(scope)), &mutation).await;
            assert_authorization_reached_db(&response, required_permission);
        }
    }

    #[tokio::test]
    async fn legacy_bulk_provisioning_requires_authority_and_redirects_without_writing() {
        let mutation = "mutation { provisionLeaveBalancesFromPolicies(year: 2026) }";
        for (permission, scope) in [
            (None, None),
            (Some(PERM_LEAVE_READ), Some("ALL")),
            (Some(PERM_LEAVE_MANAGE), None),
            (Some(PERM_LEAVE_MANAGE), Some("SELF")),
            (Some(PERM_LEAVE_MANAGE), Some("TEAM")),
        ] {
            let response = execute_mutation(claims(permission, scope), mutation).await;
            assert_exact_permission_denied_before_db(&response, PERM_LEAVE_MANAGE);
        }
        let response =
            execute_mutation(claims(Some(PERM_LEAVE_MANAGE), Some("ALL")), mutation).await;
        assert_eq!(
            response.errors.len(),
            1,
            "unexpected response: {response:?}"
        );
        assert_eq!(
            response.errors[0].message,
            "validation error: use the paged leave accrual action to see employee review outcomes"
        );
        assert_eq!(
            response.errors[0]
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.get("code")),
            Some(&async_graphql::Value::from("VALIDATION_ERROR"))
        );
    }

    #[tokio::test]
    async fn approval_mutations_accept_only_the_configured_team_or_all_authority() {
        for (_, mutation) in mutation_inventory()
            .into_iter()
            .filter(|(permission, _)| *permission == PERM_LEAVE_APPROVE)
        {
            for scope in ["TEAM", "ALL"] {
                let response =
                    execute_mutation(claims(Some(PERM_LEAVE_APPROVE), Some(scope)), &mutation)
                        .await;
                assert_authorization_reached_db(&response, PERM_LEAVE_APPROVE);
            }
        }
    }

    #[tokio::test]
    async fn approval_mutations_require_the_clients_expected_workflow_step() {
        let id = Uuid::new_v4();
        for mutation in [
            format!("mutation {{ approveLeaveRequest(leaveRequestId: \"{id}\") {{ id }} }}"),
            format!(
                "mutation {{ rejectLeaveRequest(leaveRequestId: \"{id}\", reason: \"invalid\") {{ id }} }}"
            ),
        ] {
            let response = execute_mutation(
                claims(Some(PERM_LEAVE_APPROVE), Some("TEAM")),
                &mutation,
            )
            .await;
            assert_eq!(response.errors.len(), 1, "unexpected response: {response:?}");
            assert!(
                response.errors[0].message.contains("expectedWorkflowStepId"),
                "expected required expectedWorkflowStepId validation, got: {:?}",
                response.errors[0]
            );
        }
    }

    #[tokio::test]
    async fn balance_adjustment_rejects_the_removed_also_credit_balance_field() {
        let id = Uuid::new_v4();
        let response = execute_mutation(
            claims(Some(PERM_LEAVE_MANAGE), Some("ALL")),
            &format!(
                "mutation {{ adjustLeaveBalanceEntitlement(input: {{ employeeId: \"{id}\", leaveTypeId: \"{id}\", year: 2026, entitledDelta: \"1\", alsoCreditBalance: true }}) {{ id }} }}"
            ),
        )
        .await;
        assert_eq!(
            response.errors.len(),
            1,
            "unexpected response: {response:?}"
        );
        assert!(
            response.errors[0].message.contains("alsoCreditBalance"),
            "removed field must fail GraphQL validation: {:?}",
            response.errors[0]
        );
        assert_ne!(
            response.errors[0]
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.get("code"))
                .cloned(),
            Some(async_graphql::Value::from("INTERNAL_ERROR")),
            "removed field must not reach the tenant database"
        );
    }
}
