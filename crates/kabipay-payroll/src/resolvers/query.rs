//! Root query resolvers for kabipay-payroll.

use async_graphql::{Context, Object, Result, ID};
use kabipay_common::{
    client_data_scope::{
        data_scope_from_claims, resolve_employee_scope_filter, resolve_viewer_employee,
        EmployeeScopeFilter,
    },
    context::{
        ClientClaims, ScopeType, PERM_PAYROLL_MANAGE, PERM_PAYROLL_READ,
        PERM_PAYROLL_STATUTORY_EXPORT,
    },
    file_download_token::{file_download_claims, public_employee_file_download_url},
    subgraph::{ops_db, require_tenant_id, resolve_client_employee_id, tenant_db},
    tenant_business_clock::TenantBusinessClock,
    KabiPayError, KabiPayResult,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use crate::resolvers::types::{
    PayrollArrearDto, PayrollComplianceSettingDto, PayrollCycleDto, PayslipDetailDto,
    SalaryBreakupLineDto, SalaryBreakupPreviewDto, SalaryComponentDto, SalaryStructureComponentDto,
    SalaryStructureDto,
};
use crate::services::arrear_service;
use crate::services::payroll_service;

pub(crate) fn parse_uuid(id: &ID, field: &'static str) -> Result<Uuid> {
    Uuid::parse_str(id.as_str())
        .map_err(|e| KabiPayError::Validation(format!("invalid {field}: {e}")).into_graphql())
}

fn payroll_tenant_all_scope_from_claims(
    claims: Option<&ClientClaims>,
    permission: &'static str,
) -> KabiPayResult<ScopeType> {
    let scope = data_scope_from_claims(claims, permission)?;
    if scope != ScopeType::All {
        return Err(KabiPayError::Forbidden(format!(
            "{permission} permission requires ALL scope"
        )));
    }
    Ok(scope)
}

fn require_payroll_tenant_all_scope(ctx: &Context<'_>, permission: &'static str) -> Result<()> {
    payroll_tenant_all_scope_from_claims(ctx.data_opt::<ClientClaims>(), permission)
        .map(|_| ())
        .map_err(KabiPayError::into_graphql)
}

fn payroll_read_scope_from_claims(claims: Option<&ClientClaims>) -> KabiPayResult<ScopeType> {
    data_scope_from_claims(claims, PERM_PAYROLL_READ)
}

fn payroll_read_scope(ctx: &Context<'_>) -> Result<ScopeType> {
    payroll_read_scope_from_claims(ctx.data_opt::<ClientClaims>())
        .map_err(KabiPayError::into_graphql)
}

#[cfg(test)]
#[path = "role_permission_tests.rs"]
mod role_permission_tests;

fn require_payroll_target_scope(
    filter: &EmployeeScopeFilter,
    target_employee_id: Uuid,
) -> KabiPayResult<()> {
    if filter.allows_employee(target_employee_id) {
        return Ok(());
    }
    Err(KabiPayError::Forbidden(
        "payroll:read scope does not include target employee".into(),
    ))
}

async fn load_scoped_employee_target_with<
    T,
    ResolveJwtEmployee,
    ResolveJwtEmployeeFuture,
    ResolveViewer,
    ResolveViewerFuture,
    ResolveScope,
    ResolveScopeFuture,
    Load,
    LoadFuture,
>(
    requested_employee_id: Option<Uuid>,
    scope: ScopeType,
    resolve_jwt_employee: ResolveJwtEmployee,
    resolve_viewer: ResolveViewer,
    resolve_scope: ResolveScope,
    load: Load,
) -> Result<T>
where
    ResolveJwtEmployee: FnOnce() -> ResolveJwtEmployeeFuture,
    ResolveJwtEmployeeFuture: std::future::Future<Output = Result<Uuid>>,
    ResolveViewer: FnOnce() -> ResolveViewerFuture,
    ResolveViewerFuture:
        std::future::Future<Output = Result<Option<kabipay_common::context::ClientViewerEmployee>>>,
    ResolveScope: FnOnce(
        ScopeType,
        Option<kabipay_common::context::ClientViewerEmployee>,
    ) -> ResolveScopeFuture,
    ResolveScopeFuture: std::future::Future<Output = Result<EmployeeScopeFilter>>,
    Load: FnOnce(Uuid) -> LoadFuture,
    LoadFuture: std::future::Future<Output = Result<T>>,
{
    let target_employee_id = match requested_employee_id {
        Some(employee_id) => employee_id,
        None => resolve_jwt_employee().await?,
    };
    let viewer = if scope == ScopeType::All {
        None
    } else {
        resolve_viewer().await?
    };
    let filter = resolve_scope(scope, viewer).await?;
    require_payroll_target_scope(&filter, target_employee_id)
        .map_err(KabiPayError::into_graphql)?;
    load(target_employee_id).await
}

pub struct PayrollQueryRoot;

#[Object]
impl PayrollQueryRoot {
    async fn payroll_review_cycles(&self, ctx: &Context<'_>) -> Result<async_graphql::Json<serde_json::Value>> {
        use sea_orm::{ConnectionTrait, DbBackend, Statement};
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        let permission = crate::services::payroll_approval::read_permission(claims, tenant).map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::payroll_approval::require_current(&db, tenant, claims.sub, permission).await.map_err(KabiPayError::into_graphql)?;
        let rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT jsonb_build_object('id',c.id,'name',c.name,'month',c.month,'year',c.year,'status',c.status,'paymentDate',c.payment_date,'revision',d.revision,'reviewStatus',COALESCE(r.status,'DRAFT')) AS row FROM payroll_cycle c LEFT JOIN payroll_draft_calculation d ON d.tenant_id=c.tenant_id AND d.cycle_id=c.id LEFT JOIN payroll_review_state r ON r.tenant_id=d.tenant_id AND r.cycle_id=d.cycle_id AND r.revision=d.revision WHERE c.tenant_id=$1 ORDER BY c.year DESC,c.month DESC,c.id DESC LIMIT 120",
            [tenant.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        let values = rows.into_iter().map(|r| r.try_get::<serde_json::Value>("", "row")).collect::<std::result::Result<Vec<_>, _>>().map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        Ok(async_graphql::Json(serde_json::json!(values)))
    }
    async fn payroll_review_policy(&self, ctx: &Context<'_>) -> Result<async_graphql::Json<crate::services::payroll_review_policy::ReviewPolicy>> {
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        let permission = if crate::services::payroll_approval::require_claims(claims, tenant, crate::services::payroll_approval::CONFIGURE).is_ok() { crate::services::payroll_approval::CONFIGURE } else { crate::services::payroll_approval::read_permission(claims, tenant).map_err(KabiPayError::into_graphql)? };
        let db = tenant_db(ctx, tenant).await?;
        crate::services::payroll_approval::require_current(&db, tenant, claims.sub, permission).await.map_err(KabiPayError::into_graphql)?;
        crate::services::payroll_review_policy::load(&db, tenant).await.map(async_graphql::Json).map_err(KabiPayError::into_graphql)
    }
    async fn payroll_register_page(&self, ctx: &Context<'_>, cycle_id: ID, draft_revision: i32, offset: i32, limit: i32) -> Result<async_graphql::Json<crate::services::payroll_register::PayrollRegister>> {
        let draft = self.payroll_draft(ctx, cycle_id).await?.ok_or_else(|| KabiPayError::Validation("calculate payroll before reviewing its muster".into()).into_graphql())?.0;
        if draft.revision != draft_revision || offset < 0 || limit < 1 { return Err(KabiPayError::Conflict("payroll revision or page changed; reload".into()).into_graphql()); }
        crate::services::payroll_register::project(&draft).and_then(|register| crate::services::payroll_register::page(register, offset as usize, limit as usize)).map(async_graphql::Json).map_err(KabiPayError::into_graphql)
    }
    async fn payroll_register_csv(&self, ctx: &Context<'_>, cycle_id: ID, draft_revision: i32, fingerprint: String) -> Result<String> {
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        crate::services::payroll_approval::require_claims(claims, tenant, crate::services::payroll_approval::EXPORT).map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::payroll_approval::require_current(&db, tenant, claims.sub, crate::services::payroll_approval::EXPORT).await.map_err(KabiPayError::into_graphql)?;
        let draft = crate::services::payroll_draft::find(&db, tenant, ctx.data::<kabipay_common::entitlements::Entitlements>()?, parse_uuid(&cycle_id, "cycleId")?).await.map_err(KabiPayError::into_graphql)?.ok_or_else(|| KabiPayError::Validation("calculate payroll before exporting its muster".into()).into_graphql())?;
        if draft.revision != draft_revision || draft.fingerprint != fingerprint { return Err(KabiPayError::Conflict("payroll revision changed; reload before exporting".into()).into_graphql()); }
        crate::services::payroll_register::project(&draft).and_then(|r| crate::services::payroll_register::csv(&r)).map_err(KabiPayError::into_graphql)
    }
    async fn payroll_draft(
        &self,
        ctx: &Context<'_>,
        cycle_id: ID,
    ) -> Result<Option<async_graphql::Json<crate::services::payroll_draft::PayrollDraft>>> {
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        let permission = crate::services::payroll_approval::read_permission(claims, tenant).map_err(KabiPayError::into_graphql)?;
        let entitlements = ctx.data::<kabipay_common::entitlements::Entitlements>()?;
        entitlements
            .require_tenant(tenant)
            .map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::payroll_approval::require_current(&db, tenant, claims.sub, permission).await.map_err(KabiPayError::into_graphql)?;
        crate::services::payroll_draft::find(
            &db,
            tenant,
            entitlements,
            parse_uuid(&cycle_id, "cycleId")?,
        )
            .await
            .map(|value| value.map(async_graphql::Json))
            .map_err(KabiPayError::into_graphql)
    }
    async fn company_payroll_policies(
        &self,
        ctx: &Context<'_>,
    ) -> Result<async_graphql::Json<Vec<crate::services::contribution_policy_store::PolicyVersion>>>
    {
        payroll_tenant_all_scope_from_claims(ctx.data_opt::<ClientClaims>(), PERM_PAYROLL_MANAGE)
            .map_err(KabiPayError::into_graphql)?;
        let tenant = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::contribution_policy_store::list(&db, tenant)
            .await
            .map(async_graphql::Json)
            .map_err(KabiPayError::into_graphql)
    }
    async fn payroll_approved_lwp_review(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        year: i32,
        month: i32,
    ) -> Result<async_graphql::Json<serde_json::Value>> {
        use sea_orm::TransactionTrait;
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        crate::services::payroll_approval::require_claims(claims, tenant, crate::services::payroll_approval::PREPARE).map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::payroll_approval::require_current(&db, tenant, claims.sub, crate::services::payroll_approval::PREPARE).await.map_err(KabiPayError::into_graphql)?;
        let transaction = db
            .begin()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        let review = crate::services::imported_lwp::review(
            &transaction,
            tenant,
            parse_uuid(&employee_id, "employeeId")?,
            year,
            month,
            false,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        transaction
            .rollback()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(async_graphql::Json(review))
    }
    async fn payslip_presentation(
        &self,
        ctx: &Context<'_>,
        payslip_id: ID,
    ) -> Result<Option<crate::services::payslip_presentation::PayslipPresentation>> {
        let tenant = require_tenant_id(ctx)?;
        let scope = payroll_read_scope(ctx)?;
        let db = tenant_db(ctx, tenant).await?;
        let viewer = resolve_viewer_employee(ctx, &db, tenant).await?;
        let filter = resolve_employee_scope_filter(&db, tenant, scope, viewer)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let row = payroll_service::find_scoped_payslip_detail(
            &db,
            tenant,
            parse_uuid(&payslip_id, "payslipId")?,
            &filter,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        let Some((slip, lines)) = row else {
            return Ok(None);
        };
        Ok(Some(
            crate::services::payslip_presentation::load(&db, tenant, &slip, &lines)
                .await
                .map_err(KabiPayError::into_graphql)?,
        ))
    }
    async fn payroll_period_input(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        year: i32,
        month: i32,
    ) -> Result<Option<async_graphql::Json<serde_json::Value>>> {
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        crate::services::payroll_approval::require_claims(claims, tenant, crate::services::payroll_approval::PREPARE).map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::payroll_approval::require_current(&db, tenant, claims.sub, crate::services::payroll_approval::PREPARE).await.map_err(KabiPayError::into_graphql)?;
        let row = crate::services::payroll_period_input::find(
            &db,
            tenant,
            parse_uuid(&employee_id, "employeeId")?,
            year,
            month,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        let employee = parse_uuid(&employee_id, "employeeId")?;
        if self.payroll_period_locked(ctx, year, month).await? {
            return Ok(row.map(|value| {
                async_graphql::Json(serde_json::json!({
                    "id":value.id,"input":value.input,"revision":value.revision,
                    "ready":value.ready,"derived":false,"validationError":null
                }))
            }));
        }
        let input = match &row {
            Some(value) => serde_json::from_value(value.input.clone()).map_err(|_| {
                KabiPayError::Validation("stored monthly input is invalid".into()).into_graphql()
            })?,
            None => crate::services::automatic_period::new_input(year, month)
                .map_err(KabiPayError::into_graphql)?,
        };
        let prepared =
            crate::services::prepare_payroll::prepare(&db, tenant, employee, &input).await;
        let error = prepared.as_ref().err().map(|error| match error {
            KabiPayError::Validation(message) | KabiPayError::Conflict(message) => message.clone(),
            _ => "Unable to calculate this employee. Check configuration or contact support.".into(),
        });
        let display = prepared
            .as_ref()
            .map(|value| &value.input)
            .unwrap_or(&input);
        Ok(Some(async_graphql::Json(serde_json::json!({
            "id":row.as_ref().map(|value|value.id),"input":display,
            "revision":row.as_ref().map(|value|value.revision),
            "ready":prepared.is_ok() && row.as_ref().is_none_or(|value|value.ready || input.automatic.is_some()),
            "derived":row.is_none(),"validationError":error
        }))))
    }
    async fn employee_payroll_eligibility(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        as_of: chrono::NaiveDate,
    ) -> Result<
        Option<async_graphql::Json<crate::services::employee_eligibility::EligibilitySetting>>,
    > {
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_MANAGE)?;
        let tenant = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant).await?;
        Ok(crate::services::employee_eligibility::find(
            &db,
            tenant,
            parse_uuid(&employee_id, "employeeId")?,
            as_of,
        )
        .await
        .map_err(KabiPayError::into_graphql)?
        .map(async_graphql::Json))
    }
    async fn payroll_period_locked(
        &self,
        ctx: &Context<'_>,
        year: i32,
        month: i32,
    ) -> Result<bool> {
        use kabipay_db_entities::tenant::d0012_payroll::payroll_cycle;
        let tenant = require_tenant_id(ctx)?;
        let claims = ctx.data::<ClientClaims>()?;
        crate::services::payroll_approval::require_claims(claims, tenant, crate::services::payroll_approval::PREPARE).map_err(KabiPayError::into_graphql)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::payroll_approval::require_current(&db, tenant, claims.sub, crate::services::payroll_approval::PREPARE).await.map_err(KabiPayError::into_graphql)?;
        let cycle = payroll_cycle::Entity::find()
            .filter(payroll_cycle::Column::TenantId.eq(tenant))
            .filter(payroll_cycle::Column::Year.eq(year))
            .filter(payroll_cycle::Column::Month.eq(month))
            .one(&db)
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(cycle.is_some_and(|row| row.status != "DRAFT"))
    }
    async fn payroll_unpaid_leave_policy(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<super::types::PayrollUnpaidLeavePolicy>> {
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_MANAGE)?;
        let tenant = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant).await?;
        Ok(crate::services::unpaid_leave_policy::find(&db, tenant)
            .await
            .map_err(KabiPayError::into_graphql)?
            .map(Into::into))
    }

    async fn payslip_unpaid_leave(
        &self,
        ctx: &Context<'_>,
        payslip_id: ID,
    ) -> Result<Option<super::types::PayslipUnpaidLeave>> {
        let tenant = require_tenant_id(ctx)?;
        let scope = payroll_read_scope(ctx)?;
        let id = parse_uuid(&payslip_id, "payslipId")?;
        let db = tenant_db(ctx, tenant).await?;
        let viewer = resolve_viewer_employee(ctx, &db, tenant).await?;
        let filter = resolve_employee_scope_filter(&db, tenant, scope, viewer)
            .await
            .map_err(KabiPayError::into_graphql)?;
        if payroll_service::find_scoped_payslip_detail(&db, tenant, id, &filter)
            .await
            .map_err(KabiPayError::into_graphql)?
            .is_none()
        {
            return Ok(None);
        }
        use kabipay_db_entities::tenant::d0077_unpaid_leave_payroll::payslip_unpaid_leave as snapshot;
        Ok(snapshot::Entity::find()
            .filter(snapshot::Column::TenantId.eq(tenant))
            .filter(snapshot::Column::PayslipId.eq(id))
            .one(&db)
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?
            .map(Into::into))
    }
    async fn payroll_health(&self) -> &'static str {
        "ok"
    }

    /// List salary components (earnings/deductions) for the caller's tenant.
    async fn salary_components(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = true)] active_only: bool,
        #[graphql(default = 100)] limit: u64,
    ) -> Result<Vec<SalaryComponentDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_MANAGE)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let rows = payroll_service::list_components(&db, tenant_id, active_only, limit)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let visibility = crate::services::component_display::catalog(&db, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let visible = visibility
                    .get(&row.id)
                    .copied()
                    .unwrap_or(row.r#type != "EMPLOYER_CONTRIBUTION");
                let mut dto = SalaryComponentDto::from(row);
                dto.show_on_payslip = visible;
                dto
            })
            .collect())
    }

    async fn salary_structures(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 100)] limit: u64,
    ) -> Result<Vec<SalaryStructureDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_MANAGE)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let rows = payroll_service::list_salary_structures(&db, tenant_id, limit)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows
            .into_iter()
            .map(|(structure, components)| {
                let component_dtos = components
                    .into_iter()
                    .map(|(line, component)| {
                        SalaryStructureComponentDto::from_parts(line, component)
                    })
                    .collect();
                SalaryStructureDto::from_head(structure, component_dtos)
            })
            .collect())
    }

    async fn employee_salary_breakup_preview(
        &self,
        ctx: &Context<'_>,
        employee_id: Option<ID>,
        as_of: Option<chrono::NaiveDate>,
    ) -> Result<Option<SalaryBreakupPreviewDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        let scope = payroll_read_scope(ctx)?;
        let requested_employee_id = employee_id
            .as_ref()
            .map(|id| parse_uuid(id, "employeeId"))
            .transpose()?;
        let db = tenant_db(ctx, tenant_id).await?;
        let as_of = match as_of {
            Some(date) => date,
            None => TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
                .await
                .map_err(KabiPayError::into_graphql)?
                .now_date(),
        };
        let jwt_db = &db;
        let viewer_db = &db;
        let scope_db = &db;
        let load_db = &db;
        let preview = load_scoped_employee_target_with(
            requested_employee_id,
            scope,
            || async move {
                resolve_client_employee_id(ctx, jwt_db, tenant_id)
                    .await
                    .map_err(KabiPayError::into_graphql)
            },
            || async move { resolve_viewer_employee(ctx, viewer_db, tenant_id).await },
            |resolved_scope, viewer| async move {
                resolve_employee_scope_filter(scope_db, tenant_id, resolved_scope, viewer)
                    .await
                    .map_err(KabiPayError::into_graphql)
            },
            |target_employee_id| async move {
                payroll_service::preview_employee_salary_breakup(
                    load_db,
                    tenant_id,
                    target_employee_id,
                    as_of,
                )
                .await
                .map_err(KabiPayError::into_graphql)
            },
        )
        .await?;
        let Some(preview) = preview else {
            return Ok(None);
        };
        Ok(Some(SalaryBreakupPreviewDto {
            financials: crate::services::salary_financials::for_assignment(
                &db,
                tenant_id,
                preview.employee_salary_structure_id,
            )
            .await
            .map_err(KabiPayError::into_graphql)?
            .map(async_graphql::Json),
            employee_id: ID(preview.employee_id.to_string()),
            employee_salary_structure_id: preview
                .employee_salary_structure_id
                .map(|id| ID(id.to_string())),
            annual_ctc: preview.annual_ctc.to_string(),
            monthly_gross: preview.monthly_gross.to_string(),
            monthly_deductions: preview.monthly_deductions.to_string(),
            monthly_net_before_statutory: preview.monthly_net_before_statutory.to_string(),
            lines: preview
                .lines
                .into_iter()
                .map(|line| SalaryBreakupLineDto {
                    salary_component_id: ID(line.salary_component_id.to_string()),
                    component_name: line.component_name,
                    component_code: line.component_code,
                    component_type: line.component_type,
                    calculation_basis: line.calculation_basis,
                    calculation_value: line.calculation_value.to_string(),
                    annual_amount: line.annual_amount.to_string(),
                    monthly_amount: line.monthly_amount.to_string(),
                    is_override: line.is_override,
                })
                .collect(),
        }))
    }

    /// List payroll cycles for the caller's tenant, most recent first.
    async fn payroll_cycles(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 24)] limit: u64,
    ) -> Result<Vec<PayrollCycleDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_MANAGE)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let rows = payroll_service::list_cycles(&db, tenant_id, limit)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows.into_iter().map(PayrollCycleDto::from).collect())
    }

    /// Employer TAN, payslip branding, component codes (optional row per tenant).
    /// Requires `payroll:read` so employees can render branded payslips;
    /// `upsertPayrollComplianceSetting` remains a separately authorized mutation.
    async fn payroll_compliance_setting(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<PayrollComplianceSettingDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        payroll_read_scope(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let row = payroll_service::find_payroll_compliance_setting(&db, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(row.map(PayrollComplianceSettingDto::from))
    }

    /// HMAC URL for **`GET /files/employee-document?token=…`** on **kabipay-employee** (same as document downloads).
    /// Only issued when **`fileStorageId`** equals **`payroll_compliance_setting.payslip_logo_file_storage_id`**.
    async fn payslip_logo_signed_read_url(
        &self,
        ctx: &Context<'_>,
        file_storage_id: ID,
        #[graphql(default = 600)] ttl_seconds: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        payroll_read_scope(ctx)?;
        let wanted = parse_uuid(&file_storage_id, "fileStorageId")?;
        let db = tenant_db(ctx, tenant_id).await?;
        let compliance = payroll_service::find_payroll_compliance_setting(&db, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let Some(row) = compliance else {
            return Err(KabiPayError::Validation(
                "payroll compliance setting is not configured for this tenant".into(),
            )
            .into_graphql());
        };
        let Some(logo_id) = row.payslip_logo_file_storage_id else {
            return Err(
                KabiPayError::Validation("tenant has no payslip logo configured".into())
                    .into_graphql(),
            );
        };
        if logo_id != wanted {
            return Err(KabiPayError::Forbidden(
                "file id does not match the tenant payslip logo".into(),
            )
            .into_graphql());
        }
        let mime_type = crate::services::directory_projection::logo_mime(tenant_id, logo_id)
            .into_tuple::<Option<String>>()
            .one(&db)
            .await
            .map_err(|e: sea_orm::DbErr| KabiPayError::from(e).into_graphql())?
            .ok_or_else(|| {
                KabiPayError::NotFound {
                    entity: "fileStorage",
                    id: logo_id.to_string(),
                }
                .into_graphql()
            })?;
        let ttl = ttl_seconds.clamp(60, 86_400) as i64;
        let claims = file_download_claims(tenant_id, logo_id, mime_type, ttl);
        public_employee_file_download_url(&claims).map_err(KabiPayError::into_graphql)
    }

    /// One payslip with `lines` = `payslip_component` rows.
    async fn payslip(&self, ctx: &Context<'_>, id: ID) -> Result<Option<PayslipDetailDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        let scope = payroll_read_scope(ctx)?;
        let sid = parse_uuid(&id, "id")?;
        let db = tenant_db(ctx, tenant_id).await?;
        let viewer = resolve_viewer_employee(ctx, &db, tenant_id).await?;
        let filt = resolve_employee_scope_filter(&db, tenant_id, scope, viewer)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let row = payroll_service::find_scoped_payslip_detail(&db, tenant_id, sid, &filt)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let Some((p, c)) = row else {
            return Ok(None);
        };
        let cycles = payroll_service::payroll_cycles_by_ids(&db, tenant_id, &[p.payroll_cycle_id])
            .await
            .map_err(KabiPayError::into_graphql)?;
        let cycle = cycles.get(&p.payroll_cycle_id).ok_or_else(|| {
            KabiPayError::NotFound {
                entity: "payroll_cycle",
                id: p.payroll_cycle_id.to_string(),
            }
            .into_graphql()
        })?;
        Ok(Some(PayslipDetailDto::from_head(p, cycle, c)))
    }

    /// When `employeeId` is omitted, uses the signed-in user’s employee id from the JWT
    /// (or `user` → `employee` link). Pass `employeeId` to view a specific person (e.g. HR).
    async fn payslips(
        &self,
        ctx: &Context<'_>,
        employee_id: Option<ID>,
        #[graphql(default = 24)] limit: u64,
    ) -> Result<Vec<PayslipDetailDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        let scope = payroll_read_scope(ctx)?;
        let requested_employee_id = employee_id
            .as_ref()
            .map(|id| parse_uuid(id, "employeeId"))
            .transpose()?;
        let db = tenant_db(ctx, tenant_id).await?;
        let jwt_db = &db;
        let viewer_db = &db;
        let scope_db = &db;
        let load_db = &db;
        load_scoped_employee_target_with(
            requested_employee_id,
            scope,
            || async move {
                resolve_client_employee_id(ctx, jwt_db, tenant_id)
                    .await
                    .map_err(KabiPayError::into_graphql)
            },
            || async move { resolve_viewer_employee(ctx, viewer_db, tenant_id).await },
            |resolved_scope, viewer| async move {
                resolve_employee_scope_filter(scope_db, tenant_id, resolved_scope, viewer)
                    .await
                    .map_err(KabiPayError::into_graphql)
            },
            |target_employee_id| async move {
                let list = payroll_service::list_payslips(
                    load_db,
                    tenant_id,
                    Some(target_employee_id),
                    limit,
                )
                .await
                .map_err(KabiPayError::into_graphql)?;
                let ids: Vec<Uuid> = list.iter().map(|p| p.id).collect();
                let cycle_ids: Vec<Uuid> = list.iter().map(|p| p.payroll_cycle_id).collect();
                let cycles = payroll_service::payroll_cycles_by_ids(load_db, tenant_id, &cycle_ids)
                    .await
                    .map_err(KabiPayError::into_graphql)?;
                let lines = payroll_service::payslip_lines_by_payslip_ids(load_db, tenant_id, &ids)
                    .await
                    .map_err(KabiPayError::into_graphql)?;
                Ok(list
                    .into_iter()
                    .map(|p| -> Result<PayslipDetailDto> {
                        let c = lines.get(&p.id).cloned().unwrap_or_default();
                        let cycle = cycles.get(&p.payroll_cycle_id).ok_or_else(|| {
                            KabiPayError::NotFound {
                                entity: "payroll_cycle",
                                id: p.payroll_cycle_id.to_string(),
                            }
                            .into_graphql()
                        })?;
                        Ok(PayslipDetailDto::from_head(p, cycle, c))
                    })
                    .collect::<Result<Vec<_>>>()?)
            },
        )
        .await
    }

    /// **India — monthly TDS summary (CSV).** All payslips for the payroll cycle matching
    /// `month` + `calendar year`. Requires `payroll:statutory_export`.
    /// Stub for statutory filing prep — not a filed Form 24Q; values come from `payslip.tds_amount`.
    async fn india_tds_monthly_summary_csv(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let db = tenant_db(ctx, tenant_id).await?;
        payroll_service::india_tds_monthly_summary_csv(&db, tenant_id, month, year)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// **India — monthly PF / ESI summary (CSV).** Payslip statutory columns (`pfEmployee`, `esiEmployee`, UAN, ESIC, …)
    /// for every payslip in the payroll cycle matching `month` + `year`. Same RBAC as TDS export; not ECR / challan output.
    async fn india_pf_esi_monthly_summary_csv(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let db = tenant_db(ctx, tenant_id).await?;
        payroll_service::india_pf_esi_monthly_summary_csv(&db, tenant_id, month, year)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// **Payroll — bank transfer list (CSV).** Net pay and primary `employee_bank` for each payslip
    /// in the cycle for `month` + `year`. Same RBAC as India statutory exports; not a specific bank’s
    /// upload file format.
    async fn payroll_bank_transfer_csv(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let _ = (tenant_id, month, year);
        Err(KabiPayError::Validation("Prepare and download a frozen bank payment batch from Bank CSV & Payments".into()).into_graphql())
    }

    /// **India — NEFT / bulk salary credit prep (CSV).** Multi-beneficiary style columns (IFSC, account,
    /// narration, optional value date from cycle). Same RBAC as other payroll bank/statutory exports.
    async fn payroll_india_bulk_neft_credit_csv(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let _ = (tenant_id, month, year);
        Err(KabiPayError::Validation("Prepare and download a frozen bank payment batch from Bank CSV & Payments".into()).into_graphql())
    }

    /// **India FY — per-employee aggregated payslip totals (CSV).** Rolls up all payslips in cycles whose
    /// India FY matches `fyStartYear`. Stub for annual compliance prep (e.g. Form 16). Same RBAC as TDS export.
    async fn india_fy_payroll_employee_totals_csv(
        &self,
        ctx: &Context<'_>,
        fy_start_year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let db = tenant_db(ctx, tenant_id).await?;
        payroll_service::india_fy_payroll_employee_totals_csv(&db, tenant_id, fy_start_year)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// **India FY quarter — employee totals (CSV).** Same measures as **`indiaFyPayrollEmployeeTotalsCsv`**, scoped to FY **Q1**–**Q4** months only — quarterly reconciliation prep (e.g. 24Q), not filed layout.
    async fn india_fy_quarter_payroll_employee_totals_csv(
        &self,
        ctx: &Context<'_>,
        fy_start_year: i32,
        quarter: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let db = tenant_db(ctx, tenant_id).await?;
        payroll_service::india_fy_quarter_payroll_employee_totals_csv(
            &db,
            tenant_id,
            fy_start_year,
            quarter,
        )
        .await
        .map_err(KabiPayError::into_graphql)
    }

    /// **India FY — Form 16 Part B prep (stub CSV).** Aggregates with Part B–oriented headers; blank employer TAN/name placeholders.
    async fn india_form16_part_b_fy_prep_stub_csv(
        &self,
        ctx: &Context<'_>,
        fy_start_year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let db = tenant_db(ctx, tenant_id).await?;
        payroll_service::india_form16_part_b_fy_prep_stub_csv(&db, tenant_id, fy_start_year)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// **India — Form 24Q salary payment month stub (CSV).** Annex-style **prep** for reconciliations —
    /// not TRACES **Form 24Q** upload; `gross` is a notional Section **192** salary base; TDS from payslip.
    async fn india_form24q_salary_payment_monthly_stub_csv(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let db = tenant_db(ctx, tenant_id).await?;
        payroll_service::india_form24q_salary_payment_monthly_stub_csv(&db, tenant_id, month, year)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// **India — EPFO ECR-style monthly contribution prep (CSV).** UAN, capped EPF wage stub, EE/ER from
    /// payslip — not official Unified EPF **ECR** file format.
    async fn india_epf_monthly_ecr_prep_stub_csv(
        &self,
        ctx: &Context<'_>,
        month: i32,
        year: i32,
    ) -> Result<String> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_STATUTORY_EXPORT)?;
        let db = tenant_db(ctx, tenant_id).await?;
        payroll_service::india_epf_monthly_ecr_prep_stub_csv(&db, tenant_id, month, year)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// `PENDING` payroll arrear accruals (oldest first by `createdAt` desc in service order).
    /// Requires exact `payroll:manage` permission.
    async fn payroll_arrears(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 100)] limit: u64,
    ) -> Result<Vec<PayrollArrearDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        require_payroll_tenant_all_scope(ctx, PERM_PAYROLL_MANAGE)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let rows = arrear_service::list_pending_tenant(&db, tenant_id, limit)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows.into_iter().map(PayrollArrearDto::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_graphql::{EmptyMutation, EmptySubscription, Request, Schema};
    use kabipay_common::client_data_scope::{
        resolve_employee_scope_filter_with_connection, EmployeeScopeFilter,
    };
    use kabipay_common::context::{
        ClientClaims, ScopeType, CLIENT_JWT_ISSUER, EMPLOYMENT_STATUS_ACTIVE,
        EMPLOYMENT_STATUS_PROBATION, PERM_EMPLOYEE_READ, PERM_PAYROLL_MANAGE, PERM_PAYROLL_READ,
        PERM_PAYROLL_STATUTORY_EXPORT,
    };
    use kabipay_common::subgraph::TenantId;
    use sea_orm::entity::prelude::async_trait;
    use sea_orm::{
        Database, DatabaseConnection, DbBackend, DbErr, ProxyDatabaseTrait, ProxyExecResult,
        ProxyRow, Statement,
    };
    use std::cell::RefCell;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::{Arc, Mutex};

    fn claims(permission: &str, scope: Option<&str>) -> ClientClaims {
        let permission_scopes = scope
            .map(|scope| HashMap::from([(permission.to_string(), scope.to_string())]))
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
            permissions: vec![permission.into()],
            permission_scopes,
            resource_scopes: HashMap::new(),
        }
    }

    fn claims_without_permissions() -> ClientClaims {
        let mut claims = claims("unrelated:read", Some("ALL"));
        claims.permissions.clear();
        claims.permission_scopes.clear();
        claims
    }

    async fn execute_query(claims: ClientClaims, query: &str) -> async_graphql::Response {
        let tenant_id = claims.tenant_id;
        Schema::build(PayrollQueryRoot, EmptyMutation, EmptySubscription)
            .data(TenantId(tenant_id))
            .data(claims)
            .finish()
            .execute(Request::new(query))
            .await
    }

    fn assert_permission_denied_before_db(
        response: &async_graphql::Response,
        expected_message: &str,
    ) {
        assert_eq!(
            response.errors.len(),
            1,
            "unexpected response: {response:?}"
        );
        let message = &response.errors[0].message;
        assert!(
            message.contains(expected_message),
            "unexpected denial: {message}"
        );
        assert!(!message.contains("TenantDbCache"));
        assert!(!message.contains("database"));
    }

    #[test]
    fn payroll_schema_exposes_period_metadata_and_self_salary_target_is_optional() {
        let schema = Schema::build(PayrollQueryRoot, EmptyMutation, EmptySubscription)
            .finish()
            .sdl();

        assert!(schema.contains("periodMonth: Int!"));
        assert!(schema.contains("periodYear: Int!"));
        assert!(schema.contains("employeeSalaryBreakupPreview(employeeId: ID, asOf: NaiveDate)"));
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum TargetBoundaryOperation {
        ResolveJwtEmployee,
        ResolveViewer,
        ResolveScope(ScopeType, Option<Uuid>),
        Load(Uuid),
    }

    #[derive(Debug)]
    struct ScopeProxy {
        rows: Vec<ProxyRow>,
        statements: Arc<Mutex<Vec<Statement>>>,
    }

    #[async_trait::async_trait]
    impl ProxyDatabaseTrait for ScopeProxy {
        async fn query(&self, statement: Statement) -> std::result::Result<Vec<ProxyRow>, DbErr> {
            self.statements
                .lock()
                .expect("scope statement recorder lock")
                .push(statement);
            Ok(self.rows.clone())
        }

        async fn execute(
            &self,
            _statement: Statement,
        ) -> std::result::Result<ProxyExecResult, DbErr> {
            Err(DbErr::Custom(
                "scope resolver unexpectedly executed a write statement".into(),
            ))
        }
    }

    struct TargetBoundaryFixture {
        tenant_id: Uuid,
        jwt_employee_id: Option<Uuid>,
        viewer: Option<kabipay_common::context::ClientViewerEmployee>,
        scope_db: DatabaseConnection,
        scope_statements: Arc<Mutex<Vec<Statement>>>,
        operations: RefCell<Vec<TargetBoundaryOperation>>,
    }

    impl TargetBoundaryFixture {
        async fn new(
            jwt_employee_id: Option<Uuid>,
            viewer: Option<kabipay_common::context::ClientViewerEmployee>,
            team_employee_ids: Vec<Uuid>,
        ) -> Self {
            let rows: Vec<ProxyRow> = team_employee_ids
                .into_iter()
                .map(|employee_id| {
                    ProxyRow::new(BTreeMap::from([("id".into(), employee_id.into())]))
                })
                .collect();
            let scope_statements = Arc::new(Mutex::new(Vec::new()));
            let scope_db = Database::connect_proxy(
                DbBackend::Postgres,
                Arc::new(Box::new(ScopeProxy {
                    rows,
                    statements: Arc::clone(&scope_statements),
                })),
            )
            .await
            .expect("PostgreSQL scope proxy connection");
            Self {
                tenant_id: Uuid::new_v4(),
                jwt_employee_id,
                viewer,
                scope_db,
                scope_statements,
                operations: RefCell::new(Vec::new()),
            }
        }

        fn operations(&self) -> Vec<TargetBoundaryOperation> {
            self.operations.borrow().clone()
        }

        async fn resolve_scope(
            &self,
            scope: ScopeType,
            viewer: Option<kabipay_common::context::ClientViewerEmployee>,
        ) -> Result<EmployeeScopeFilter> {
            self.operations
                .borrow_mut()
                .push(TargetBoundaryOperation::ResolveScope(
                    scope,
                    viewer.map(|v| v.employee_id),
                ));
            resolve_employee_scope_filter_with_connection(
                &self.scope_db,
                self.tenant_id,
                scope,
                viewer,
            )
            .await
            .map_err(KabiPayError::into_graphql)
        }

        fn scope_statements(&self) -> Vec<Statement> {
            self.scope_statements
                .lock()
                .expect("scope statement recorder lock")
                .clone()
        }

        async fn execute(
            &self,
            requested_employee_id: Option<Uuid>,
            scope: ScopeType,
        ) -> Result<Uuid> {
            load_scoped_employee_target_with(
                requested_employee_id,
                scope,
                || async {
                    self.operations
                        .borrow_mut()
                        .push(TargetBoundaryOperation::ResolveJwtEmployee);
                    self.jwt_employee_id.ok_or_else(|| {
                        KabiPayError::Forbidden("JWT-bound employee required".into()).into_graphql()
                    })
                },
                || async {
                    self.operations
                        .borrow_mut()
                        .push(TargetBoundaryOperation::ResolveViewer);
                    Ok(self.viewer)
                },
                |scope, viewer| async move { self.resolve_scope(scope, viewer).await },
                |target_employee_id| async move {
                    self.operations
                        .borrow_mut()
                        .push(TargetBoundaryOperation::Load(target_employee_id));
                    Ok(target_employee_id)
                },
            )
            .await
        }
    }

    #[tokio::test]
    async fn payroll_boundary_explicit_all_succeeds_without_linked_employee() {
        let target_id = Uuid::new_v4();
        let fixture = TargetBoundaryFixture::new(None, None, Vec::new()).await;

        assert_eq!(
            fixture
                .execute(Some(target_id), ScopeType::All)
                .await
                .expect("explicit ALL target reaches payroll service"),
            target_id
        );
        assert_eq!(
            fixture.operations(),
            vec![
                TargetBoundaryOperation::ResolveScope(ScopeType::All, None),
                TargetBoundaryOperation::Load(target_id),
            ]
        );
    }

    #[tokio::test]
    async fn payroll_boundary_omitted_target_requires_jwt_employee() {
        let fixture = TargetBoundaryFixture::new(None, None, Vec::new()).await;

        let error = fixture
            .execute(None, ScopeType::All)
            .await
            .expect_err("omitted target must require JWT employee binding");

        assert!(error.message.contains("JWT-bound employee required"));
        assert_eq!(
            fixture.operations(),
            vec![TargetBoundaryOperation::ResolveJwtEmployee]
        );
    }

    #[tokio::test]
    async fn payroll_boundary_omitted_target_uses_jwt_employee_then_loads() {
        let jwt_employee_id = Uuid::new_v4();
        let fixture = TargetBoundaryFixture::new(Some(jwt_employee_id), None, Vec::new()).await;

        assert_eq!(
            fixture
                .execute(None, ScopeType::All)
                .await
                .expect("JWT-bound employee reaches payroll service"),
            jwt_employee_id
        );
        assert_eq!(
            fixture.operations(),
            vec![
                TargetBoundaryOperation::ResolveJwtEmployee,
                TargetBoundaryOperation::ResolveScope(ScopeType::All, None),
                TargetBoundaryOperation::Load(jwt_employee_id),
            ]
        );
    }

    #[tokio::test]
    async fn payroll_boundary_self_and_team_without_viewer_deny_before_service() {
        for scope in [ScopeType::Self_, ScopeType::Team] {
            let target_id = Uuid::new_v4();
            let fixture = TargetBoundaryFixture::new(None, None, Vec::new()).await;

            let error = fixture
                .execute(Some(target_id), scope)
                .await
                .expect_err("viewer-bound scope must deny without a viewer");

            assert!(error
                .message
                .contains("scope does not include target employee"));
            assert_eq!(
                fixture.operations(),
                vec![
                    TargetBoundaryOperation::ResolveViewer,
                    TargetBoundaryOperation::ResolveScope(scope, None),
                ]
            );
        }
    }

    #[tokio::test]
    async fn payroll_boundary_team_uses_recursive_reporting_hierarchy() {
        let manager_id = Uuid::new_v4();
        let direct_report_id = Uuid::new_v4();
        let descendant_id = Uuid::new_v4();
        let fixture = TargetBoundaryFixture::new(
            None,
            Some(kabipay_common::context::ClientViewerEmployee {
                employee_id: manager_id,
                department_id: None,
            }),
            vec![manager_id, direct_report_id, descendant_id],
        )
        .await;
        let tenant_id = fixture.tenant_id;

        assert_eq!(
            fixture
                .execute(Some(descendant_id), ScopeType::Team)
                .await
                .expect("recursive TEAM descendant reaches payroll service"),
            descendant_id
        );
        assert_eq!(
            fixture.operations(),
            vec![
                TargetBoundaryOperation::ResolveViewer,
                TargetBoundaryOperation::ResolveScope(ScopeType::Team, Some(manager_id)),
                TargetBoundaryOperation::Load(descendant_id),
            ]
        );
        let statements = fixture.scope_statements();
        assert_eq!(statements.len(), 1);
        let statement = &statements[0];
        assert_eq!(statement.db_backend, DbBackend::Postgres);
        assert!(statement.sql.contains("WITH RECURSIVE team"));
        assert!(statement.sql.contains("root.tenant_id = $1"));
        assert!(statement.sql.contains("child.tenant_id = $1"));
        assert_eq!(
            statement
                .values
                .as_ref()
                .expect("bound TEAM query values")
                .0,
            vec![
                tenant_id.into(),
                manager_id.into(),
                EMPLOYMENT_STATUS_ACTIVE.into(),
                EMPLOYMENT_STATUS_PROBATION.into(),
            ]
        );
    }

    #[tokio::test]
    async fn payroll_boundary_out_of_scope_target_skips_service() {
        let manager_id = Uuid::new_v4();
        let direct_report_id = Uuid::new_v4();
        let outside_id = Uuid::new_v4();
        let fixture = TargetBoundaryFixture::new(
            None,
            Some(kabipay_common::context::ClientViewerEmployee {
                employee_id: manager_id,
                department_id: None,
            }),
            vec![manager_id, direct_report_id],
        )
        .await;
        let tenant_id = fixture.tenant_id;

        fixture
            .execute(Some(outside_id), ScopeType::Team)
            .await
            .expect_err("outside target must be rejected");

        assert_eq!(
            fixture.operations(),
            vec![
                TargetBoundaryOperation::ResolveViewer,
                TargetBoundaryOperation::ResolveScope(ScopeType::Team, Some(manager_id)),
            ]
        );
        let statements = fixture.scope_statements();
        assert_eq!(statements.len(), 1);
        assert_eq!(
            statements[0]
                .values
                .as_ref()
                .expect("bound TEAM query values")
                .0,
            vec![
                tenant_id.into(),
                manager_id.into(),
                EMPLOYMENT_STATUS_ACTIVE.into(),
                EMPLOYMENT_STATUS_PROBATION.into(),
            ]
        );
    }

    #[test]
    fn payroll_read_gate_requires_its_own_valid_exact_scope() {
        for (wire_scope, expected) in [
            ("SELF", ScopeType::Self_),
            ("TEAM", ScopeType::Team),
            ("DEPARTMENT", ScopeType::Department),
            ("ALL", ScopeType::All),
        ] {
            assert_eq!(
                payroll_read_scope_from_claims(Some(&claims(PERM_PAYROLL_READ, Some(wire_scope),)))
                    .expect("valid exact payroll read scope"),
                expected
            );
        }

        for denied_claims in [
            claims(PERM_PAYROLL_READ, None),
            claims(PERM_PAYROLL_READ, Some("INVALID")),
            claims(PERM_PAYROLL_MANAGE, Some("ALL")),
            claims(PERM_PAYROLL_STATUTORY_EXPORT, Some("ALL")),
        ] {
            assert!(matches!(
                payroll_read_scope_from_claims(Some(&denied_claims)),
                Err(KabiPayError::Forbidden(_))
            ));
        }
    }

    #[test]
    fn tenant_wide_payroll_permissions_require_exact_all_scope() {
        for permission in [PERM_PAYROLL_MANAGE, PERM_PAYROLL_STATUTORY_EXPORT] {
            assert!(payroll_tenant_all_scope_from_claims(
                Some(&claims(permission, Some("ALL"),)),
                permission
            )
            .is_ok());

            for scope in [
                None,
                Some("INVALID"),
                Some("SELF"),
                Some("TEAM"),
                Some("DEPARTMENT"),
            ] {
                assert!(matches!(
                    payroll_tenant_all_scope_from_claims(
                        Some(&claims(permission, scope)),
                        permission,
                    ),
                    Err(KabiPayError::Forbidden(_))
                ));
            }
        }

        assert!(matches!(
            payroll_tenant_all_scope_from_claims(
                Some(&claims(PERM_PAYROLL_READ, Some("ALL"))),
                PERM_PAYROLL_MANAGE,
            ),
            Err(KabiPayError::Forbidden(_))
        ));
    }

    #[test]
    fn payroll_target_scope_enforces_self_team_all_and_empty_filters() {
        let viewer_id = Uuid::new_v4();
        let descendant_id = Uuid::new_v4();
        let outside_id = Uuid::new_v4();
        let self_filter = EmployeeScopeFilter::EmployeeIds(vec![viewer_id]);
        let team_filter = EmployeeScopeFilter::EmployeeIds(vec![viewer_id, descendant_id]);

        assert!(require_payroll_target_scope(&self_filter, viewer_id).is_ok());
        assert!(matches!(
            require_payroll_target_scope(&self_filter, descendant_id),
            Err(KabiPayError::Forbidden(_))
        ));
        assert!(require_payroll_target_scope(&team_filter, descendant_id).is_ok());
        assert!(matches!(
            require_payroll_target_scope(&team_filter, outside_id),
            Err(KabiPayError::Forbidden(_))
        ));
        assert!(
            require_payroll_target_scope(&EmployeeScopeFilter::Unrestricted, outside_id).is_ok()
        );
        assert!(matches!(
            require_payroll_target_scope(&EmployeeScopeFilter::Empty, outside_id),
            Err(KabiPayError::Forbidden(_))
        ));
    }

    #[tokio::test]
    async fn explicit_payroll_target_allows_all_without_viewer_and_denies_self_or_team() {
        let tenant_id = Uuid::new_v4();
        let target_id = Uuid::new_v4();

        let all = resolve_employee_scope_filter(
            &DatabaseConnection::Disconnected,
            tenant_id,
            ScopeType::All,
            None,
        )
        .await
        .expect("ALL scope does not need a viewer");
        assert!(require_payroll_target_scope(&all, target_id).is_ok());

        for scope in [ScopeType::Self_, ScopeType::Team] {
            let filter = resolve_employee_scope_filter(
                &DatabaseConnection::Disconnected,
                tenant_id,
                scope,
                None,
            )
            .await
            .expect("missing viewer resolves to an empty target scope");
            assert!(matches!(filter, EmployeeScopeFilter::Empty));
            assert!(matches!(
                require_payroll_target_scope(&filter, target_id),
                Err(KabiPayError::Forbidden(_))
            ));
        }
    }

    #[tokio::test]
    async fn every_protected_payroll_query_uses_its_exact_permission_before_db_access() {
        let employee_id = Uuid::new_v4();
        let record_id = Uuid::new_v4();
        let fields = vec![
            (
                "{ payrollUnpaidLeavePolicy { enabled } }".to_string(),
                PERM_PAYROLL_MANAGE,
                PERM_PAYROLL_READ,
                true,
            ),
            (
                format!("{{ payslipUnpaidLeave(payslipId: \"{record_id}\") {{ amount }} }}"),
                PERM_PAYROLL_READ,
                PERM_EMPLOYEE_READ,
                false,
            ),
            (
                "{ salaryComponents { __typename } }".to_string(),
                PERM_PAYROLL_MANAGE,
                PERM_PAYROLL_READ,
                true,
            ),
            (
                "{ salaryStructures { __typename } }".to_string(),
                PERM_PAYROLL_MANAGE,
                PERM_PAYROLL_STATUTORY_EXPORT,
                true,
            ),
            (
                format!(
                    "{{ employeeSalaryBreakupPreview(employeeId: \"{employee_id}\") {{ __typename }} }}"
                ),
                PERM_PAYROLL_READ,
                PERM_PAYROLL_MANAGE,
                false,
            ),
            (
                "{ payrollCycles { __typename } }".to_string(),
                PERM_PAYROLL_MANAGE,
                PERM_PAYROLL_READ,
                true,
            ),
            (
                "{ payrollComplianceSetting { __typename } }".to_string(),
                PERM_PAYROLL_READ,
                PERM_PAYROLL_MANAGE,
                false,
            ),
            (
                format!("{{ payslipLogoSignedReadUrl(fileStorageId: \"{record_id}\") }}"),
                PERM_PAYROLL_READ,
                PERM_PAYROLL_MANAGE,
                false,
            ),
            (
                format!("{{ payslip(id: \"{record_id}\") {{ __typename }} }}"),
                PERM_PAYROLL_READ,
                PERM_EMPLOYEE_READ,
                false,
            ),
            (
                format!("{{ payslips(employeeId: \"{employee_id}\") {{ __typename }} }}"),
                PERM_PAYROLL_READ,
                PERM_EMPLOYEE_READ,
                false,
            ),
            (
                "{ indiaTdsMonthlySummaryCsv(month: 8, year: 2026) }".to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ indiaPfEsiMonthlySummaryCsv(month: 8, year: 2026) }".to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ payrollBankTransferCsv(month: 8, year: 2026) }".to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ payrollIndiaBulkNeftCreditCsv(month: 8, year: 2026) }".to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ indiaFyPayrollEmployeeTotalsCsv(fyStartYear: 2026) }".to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ indiaFyQuarterPayrollEmployeeTotalsCsv(fyStartYear: 2026, quarter: 1) }"
                    .to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ indiaForm16PartBFyPrepStubCsv(fyStartYear: 2026) }".to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ indiaForm24QSalaryPaymentMonthlyStubCsv(month: 8, year: 2026) }"
                    .to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ indiaEpfMonthlyEcrPrepStubCsv(month: 8, year: 2026) }".to_string(),
                PERM_PAYROLL_STATUTORY_EXPORT,
                PERM_PAYROLL_MANAGE,
                true,
            ),
            (
                "{ payrollArrears { __typename } }".to_string(),
                PERM_PAYROLL_MANAGE,
                PERM_PAYROLL_STATUTORY_EXPORT,
                true,
            ),
        ];

        for (query, required_permission, sibling_permission, requires_all_scope) in fields {
            for denied_claims in [
                claims_without_permissions(),
                claims(sibling_permission, Some("ALL")),
            ] {
                let response = execute_query(denied_claims, &query).await;
                assert_permission_denied_before_db(
                    &response,
                    &format!("{required_permission} permission required"),
                );
            }

            for scope in [None, Some("INVALID")] {
                let response = execute_query(claims(required_permission, scope), &query).await;
                assert_permission_denied_before_db(
                    &response,
                    &format!("{required_permission} permission requires an explicit valid scope"),
                );
            }

            if requires_all_scope {
                for scope in ["SELF", "TEAM", "DEPARTMENT"] {
                    let response =
                        execute_query(claims(required_permission, Some(scope)), &query).await;
                    assert_permission_denied_before_db(
                        &response,
                        &format!("{required_permission} permission requires ALL scope"),
                    );
                }
            }
        }
    }
}
