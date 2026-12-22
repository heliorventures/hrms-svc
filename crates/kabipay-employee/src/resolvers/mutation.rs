//! GraphQL mutations for employees.

use async_graphql::{Context, Object, Result, ID};
use kabipay_common::{
    context::ClientClaims,
    password,
    subgraph::{
        ops_db, require_client_claims, require_tenant_id, resolve_client_employee_id, tenant_db,
    },
    tenant_business_clock::TenantBusinessClock,
    KabiPayError,
};
use uuid::Uuid;

use crate::resolvers::query::enrich_employee_dtos;
use crate::resolvers::scope::{assert_employee_in_data_scope, require_tenant_rbac_admin};
use crate::resolvers::types::{
    ClearanceChecklistItemDto, CompanyDocumentDto, CreateCompanyDocumentInput, CreateEmployeeInput,
    EmployeeAadhaarRecordDto, EmployeeBankAccountDto, EmployeeDocumentDto, EmployeeDto,
    EmployeeEducationDto, EmployeePanRecordDto, EmployeeProfileChangeRequestDto,
    EmployeeWorkExperienceDto, EmploymentHistoryRecordDto, MyGuidanceStateDto,
    OnboardingChecklistItemDto, PermissionScopeAssignmentInput, ProvisionEmployeeLoginInput,
    ResetEmployeePasswordInput, SeparationDto, SetEmployeeCompensationInput,
    StagedCompanyDocumentUploadDto, SubmitEmployeeProfileChangeInput, SubmitSeparationInput,
    UpdateEmployeeInput, UpdateEmployeePersonalProfileInput, UpdateEmployeeSelfServiceProfileInput,
    UploadCompanyDocumentFileInput, UploadEmployeeDocumentInput, UploadTenantFileInput,
    UploadedTenantFileDto, UpsertEmployeeEducationInput, UpsertEmployeePrimaryAadhaarInput,
    UpsertEmployeePrimaryBankInput, UpsertEmployeePrimaryPanInput,
    UpsertEmployeeWorkExperienceInput,
};
use crate::services::company_document_service;
use crate::services::document_file_service;
use crate::services::document_service;
use crate::services::employee_service::{
    self, EmployeePatch, NewEmployee, PersonalProfilePatch, SelfServiceProfilePatch,
};
use crate::services::employment_history_service;
use crate::services::offboarding_fnf_service;
use crate::services::onboarding_service;
use crate::services::profile_change_service::{self, NewProfileChange};
use crate::services::profile_extras_service;
use crate::services::profile_record_service::{
    self, EducationRecordInput, WorkExperienceRecordInput,
};
use crate::services::separation_service;
use rust_decimal::Decimal;

use crate::entities::d0008_document_system::{document_type, employee_document};
use crate::entities::d0017_onboarding_offboarding::onboarding_checklist;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};

async fn enrich_employee_document_dto(
    db: &DatabaseConnection,
    tenant_id: Uuid,
    m: employee_document::Model,
) -> Result<EmployeeDocumentDto> {
    let dto = EmployeeDocumentDto::from(m.clone());
    let (ofn, mime, ub) = if let Some(fid) = m.file_storage_id {
        let map = document_service::map_file_storage_rows(db, tenant_id, &[fid])
            .await
            .map_err(KabiPayError::into_graphql)?;
        let fs = map.get(&fid);
        (
            fs.and_then(|f| f.original_filename.clone()),
            fs.and_then(|f| f.mime_type.clone()),
            fs.and_then(|f| f.uploaded_by),
        )
    } else {
        (None, None, None)
    };
    let dt_map = document_service::map_document_type_rows(db, tenant_id, &[m.document_type_id])
        .await
        .map_err(KabiPayError::into_graphql)?;
    let dt = dt_map.get(&m.document_type_id);
    Ok(dto.with_file_and_type(
        ofn,
        mime,
        ub,
        dt.map(|d| d.name.clone()),
        dt.and_then(|d| d.category.clone()),
    ))
}

async fn upload_profile_document(
    db: &DatabaseConnection,
    tenant_id: Uuid,
    uploader_user_id: Uuid,
    hr_auto_approve: bool,
    input: UploadEmployeeDocumentInput,
) -> Result<employee_document::Model> {
    let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
    let document_type_id = parse_uuid(&input.document_type_id, "documentTypeId")?;
    if document_type::Entity::find_by_id(document_type_id)
        .filter(document_type::Column::TenantId.eq(tenant_id))
        .filter(document_type::Column::IsDeleted.eq(false))
        .one(db)
        .await
        .map_err(|error: sea_orm::DbErr| KabiPayError::from(error).into_graphql())?
        .is_none()
    {
        return Err(KabiPayError::NotFound {
            entity: "documentType",
            id: document_type_id.to_string(),
        }
        .into_graphql());
    }
    let bytes = STANDARD
        .decode(input.content_base64.as_bytes())
        .map_err(|error| {
            KabiPayError::Validation(format!("contentBase64: {error}")).into_graphql()
        })?;
    document_file_service::upload_employee_document(
        db,
        tenant_id,
        employee_id,
        document_type_id,
        Some(uploader_user_id),
        input.file_name,
        input.mime_type,
        bytes,
        hr_auto_approve,
    )
    .await
    .map_err(KabiPayError::into_graphql)
}

async fn education_dto(
    db: &DatabaseConnection,
    tenant_id: Uuid,
    row: crate::entities::d0050_employee_self_service::employee_education::Model,
) -> Result<EmployeeEducationDto> {
    let evidence_ids = profile_record_service::education_evidence_ids(db, tenant_id, row.id)
        .await
        .map_err(KabiPayError::into_graphql)?;
    Ok(EmployeeEducationDto::from_model(row, evidence_ids))
}

async fn work_experience_dto(
    db: &DatabaseConnection,
    tenant_id: Uuid,
    row: crate::entities::d0050_employee_self_service::employee_work_experience::Model,
) -> Result<EmployeeWorkExperienceDto> {
    let evidence_ids = profile_record_service::work_evidence_ids(db, tenant_id, row.id)
        .await
        .map_err(KabiPayError::into_graphql)?;
    Ok(EmployeeWorkExperienceDto::from_model(row, evidence_ids))
}

fn parse_uuid(id: &ID, field: &'static str) -> Result<Uuid> {
    Uuid::parse_str(id.as_str())
        .map_err(|e| KabiPayError::Validation(format!("invalid {field}: {e}")).into_graphql())
}

fn opt_uuid(id: &Option<ID>, field: &'static str) -> Result<Option<Uuid>> {
    match id {
        None => Ok(None),
        Some(i) => Ok(Some(parse_uuid(i, field)?)),
    }
}

const MIN_PASSWORD_LEN: usize = 8;

pub(super) fn validate_admin_password(raw: String, field: &'static str) -> Result<String> {
    let trimmed = raw.trim().to_string();
    if trimmed.len() < MIN_PASSWORD_LEN {
        return Err(KabiPayError::Validation(format!(
            "{field} must be at least {MIN_PASSWORD_LEN} characters"
        ))
        .into_graphql());
    }
    Ok(trimmed)
}

fn parse_role_ids(role_ids: Option<Vec<ID>>) -> Result<Vec<Uuid>> {
    let mut parsed = Vec::new();
    for id in role_ids.unwrap_or_default() {
        parsed.push(parse_uuid(&id, "roleId")?);
    }
    Ok(parsed)
}

pub(super) async fn hash_password_async(plaintext: String) -> Result<String> {
    tokio::task::spawn_blocking(move || password::hash(&plaintext))
        .await
        .map_err(|error| {
            KabiPayError::Internal(format!("password hashing task failed: {error}")).into_graphql()
        })?
        .map_err(KabiPayError::into_graphql)
}

/// Enforce RBAC for directory-changing employee writes.
///
/// - Valid **client JWT** must include `employee:write` or `employee:manage`.
/// - **Dev only:** set `KABIPAY_EMPLOYEE_MUTATION_HEADER_OK=1` to allow unauthenticated
///   `x-tenant-id` (no claims) for local automation — never in production.
pub(super) fn require_employee_mutation_rbac(ctx: &Context<'_>) -> Result<()> {
    if ctx.data_opt::<ClientClaims>().is_none() {
        if std::env::var("KABIPAY_EMPLOYEE_MUTATION_HEADER_OK").as_deref() == Ok("1") {
            return Ok(());
        }
        return Err(KabiPayError::Unauthorised.into_graphql());
    }
    let claims = require_client_claims(ctx)?;
    if !claims.can_manage_employee_directory() {
        return Err(KabiPayError::Forbidden(
            "employee:write or employee:manage permission is required".into(),
        )
        .into_graphql());
    }
    Ok(())
}

/// Offboarding HR mutations: directory admins **or** `onboarding:manage`.
fn require_offboarding_hr_mutation(ctx: &Context<'_>) -> Result<()> {
    if ctx.data_opt::<ClientClaims>().is_none() {
        if std::env::var("KABIPAY_EMPLOYEE_MUTATION_HEADER_OK").as_deref() == Ok("1") {
            return Ok(());
        }
        return Err(KabiPayError::Unauthorised.into_graphql());
    }
    let claims = require_client_claims(ctx)?;
    if claims.can_manage_employee_directory() || claims.can_manage_onboarding_tenant() {
        return Ok(());
    }
    Err(
        KabiPayError::Forbidden("employee:write or onboarding:manage required".into())
            .into_graphql(),
    )
}

fn require_company_document_manager(claims: &ClientClaims) -> Result<()> {
    if claims.can_manage_employee_directory()
        || claims.can_manage_onboarding_tenant()
        || claims.can_manage_tenant_rbac()
    {
        return Ok(());
    }
    Err(KabiPayError::Forbidden(
        "employee:write, onboarding:manage, or role:manage is required to manage company documents"
            .into(),
    )
    .into_graphql())
}

pub struct MutationRoot;

#[Object]
impl MutationRoot {
    async fn start_probation_case(&self,ctx:&Context<'_>,input:super::probation_workflow::StartProbationCaseInput)->Result<ID> { super::probation_workflow::start(ctx,input).await }
    async fn review_probation_admission_facts(&self,ctx:&Context<'_>,input:super::probation_facts::ReviewProbationAdmissionFactsInput)->Result<ID> { super::probation_facts::review(ctx,input).await }
    async fn assess_probation_case(&self,ctx:&Context<'_>,input:super::probation_workflow::AssessProbationCaseInput)->Result<bool> { super::probation_workflow::assess(ctx,input).await }
    async fn decide_probation_case(&self,ctx:&Context<'_>,input:super::probation_workflow::DecideProbationCaseInput)->Result<bool> { super::probation_workflow::decide(ctx,input).await }
    async fn retry_probation_release(&self,ctx:&Context<'_>,input:super::probation_workflow::RetryProbationReleaseInput)->Result<bool> { super::probation_workflow::retry_release(ctx,input).await }
    async fn reroute_probation_case(&self,ctx:&Context<'_>,input:super::probation_workflow::RerouteProbationCaseInput)->Result<ID> { super::probation_workflow::reroute(ctx,input).await }
    async fn review_legacy_probation(&self,ctx:&Context<'_>,input:super::probation_workflow::ReviewLegacyProbationInput)->Result<bool> { super::probation_workflow::review_legacy(ctx,input).await }
    async fn delegate_probation_hod(&self,ctx:&Context<'_>,input:super::probation_workflow::DelegateProbationHodInput)->Result<bool> { super::probation_workflow::delegate_hod(ctx,input).await }
    async fn cancel_probation_case(&self,ctx:&Context<'_>,input:super::probation_workflow::RerouteProbationCaseInput)->Result<bool> { super::probation_workflow::cancel(ctx,input).await }
    async fn configure_probation_policy(&self, ctx: &Context<'_>, input: super::probation_policy::ConfigureProbationPolicyInput) -> Result<super::probation_policy::ProbationPolicy> {
        super::probation_policy::configure(ctx, input).await
    }
    async fn change_employee_probation(
        &self,
        ctx: &Context<'_>,
        input: super::types::ChangeEmployeeProbationInput,
    ) -> Result<super::types::EmployeeProbationState> {
        require_employee_mutation_rbac(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let tenant = require_tenant_id(ctx)?;
        let employee = parse_uuid(&input.employee_id, "employeeId")?;
        let db = tenant_db(ctx, tenant).await?;
        assert_employee_in_data_scope(ctx, &db, tenant, employee).await?;
        let today = TenantBusinessClock::load(ops_db(ctx)?, tenant)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        crate::services::probation::change(
            &db,
            tenant,
            employee,
            actor,
            &input.action,
            input.date,
            &input.reason,
            input.expected_revision,
            today,
        )
        .await
        .map(Into::into)
        .map_err(KabiPayError::into_graphql)
    }
    async fn rename_department(
        &self,
        ctx: &Context<'_>,
        id: ID,
        name: String,
    ) -> Result<super::types::DepartmentDto> {
        super::department_types::require_department_authority(ctx)?;
        let tenant = require_tenant_id(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::department_repository::rename(
            &db,
            tenant,
            actor,
            parse_uuid(&id, "id")?,
            &name,
        )
        .await
        .map(Into::into)
        .map_err(KabiPayError::into_graphql)
    }
    async fn create_department(
        &self,
        ctx: &Context<'_>,
        input: super::department_types::CreateDepartmentInput,
    ) -> Result<super::types::DepartmentDto> {
        super::department_types::require_department_authority(ctx)?;
        let tenant = require_tenant_id(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let parent_department_id = input
            .parent_department_id
            .as_ref()
            .map(|id| parse_uuid(id, "parentDepartmentId"))
            .transpose()?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::department_repository::create_generated(
            &db,
            tenant,
            actor,
            input.name,
            parent_department_id,
        )
        .await
        .map(Into::into)
        .map_err(KabiPayError::into_graphql)
    }

    async fn save_company_location(
        &self,
        ctx: &Context<'_>,
        input: super::company_location_types::SaveCompanyLocationInput,
    ) -> Result<super::company_location_types::CompanyLocation> {
        super::company_location_types::require_location_authority(ctx, false)?;
        let tenant = require_tenant_id(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let db = tenant_db(ctx, tenant).await?;
        let command = crate::services::company_location_repository::SaveLocationCommand {
            id: input
                .id
                .as_ref()
                .map(|id| parse_uuid(id, "id"))
                .transpose()?,
            expected_updated_at: input.expected_updated_at,
            name: input.name,
            address: input.address,
            city: input.city,
            state: input.state,
            country: input.country,
        };
        crate::services::company_location_repository::save_location(&db, tenant, actor, command)
            .await
            .map(Into::into)
            .map_err(KabiPayError::into_graphql)
    }
    async fn retire_company_location(
        &self,
        ctx: &Context<'_>,
        id: ID,
        expected_updated_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<super::company_location_types::CompanyLocation> {
        super::company_location_types::require_location_authority(ctx, false)?;
        let tenant = require_tenant_id(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let db = tenant_db(ctx, tenant).await?;
        let clock = TenantBusinessClock::load(ops_db(ctx)?, tenant)
            .await
            .map_err(KabiPayError::into_graphql)?;
        crate::services::company_location_repository::retire_location(
            &db,
            tenant,
            actor,
            parse_uuid(&id, "id")?,
            expected_updated_at,
            clock.now_date(),
        )
        .await
        .map(Into::into)
        .map_err(KabiPayError::into_graphql)
    }
    async fn assign_employee_location(
        &self,
        ctx: &Context<'_>,
        input: super::company_location_types::AssignEmployeeLocationInput,
    ) -> Result<super::company_location_types::EmployeeLocationAssignment> {
        super::company_location_types::require_location_authority(ctx, false)?;
        let tenant = require_tenant_id(ctx)?;
        let actor = require_client_claims(ctx)?.sub;
        let db = tenant_db(ctx, tenant).await?;
        let clock = TenantBusinessClock::load(ops_db(ctx)?, tenant)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let location = input
            .location_id
            .as_ref()
            .map(|id| parse_uuid(id, "locationId"))
            .transpose()?;
        let row = crate::services::company_location_repository::assign_employee_location(
            &db,
            tenant,
            parse_uuid(&input.employee_id, "employeeId")?,
            actor,
            location,
            input.effective_date,
            input.expected_revision,
            clock,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        let name = if let Some(id) = location {
            Some(
                crate::services::company_location_repository::active_location(&db, tenant, id)
                    .await
                    .map_err(KabiPayError::into_graphql)?
                    .name,
            )
        } else {
            None
        };
        Ok(super::company_location_types::EmployeeLocationAssignment {
            employee_id: input.employee_id,
            location_id: location.map(Into::into),
            location_name: name,
            effective_from: Some(row.effective_from),
            revision: row.revision,
            business_date: clock.now_date(),
        })
    }
    /// Idempotently dismiss the overview for the authenticated user.
    async fn dismiss_my_application_overview(
        &self,
        ctx: &Context<'_>,
    ) -> Result<MyGuidanceStateDto> {
        let (tenant_id, user_id) = super::query::authenticated_guidance_identity(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let overview_dismissed_at =
            crate::services::guidance_service::dismiss_overview(&db, tenant_id, user_id)
                .await
                .map_err(KabiPayError::into_graphql)?;
        Ok(MyGuidanceStateDto {
            overview_dismissed_at: Some(overview_dismissed_at),
        })
    }

    async fn save_prejoining_config(
        &self,
        ctx: &Context<'_>,
        config: async_graphql::Json<serde_json::Value>,
    ) -> Result<async_graphql::Json<serde_json::Value>> {
        super::prejoining::save_config(ctx, config).await
    }
    async fn invite_prejoining(
        &self,
        ctx: &Context<'_>,
        email: String,
        send_email: bool,
    ) -> Result<super::prejoining::PrejoiningInvitation> {
        super::prejoining::invite(ctx, email, send_email).await
    }
    async fn reissue_prejoining(
        &self,
        ctx: &Context<'_>,
        id: ID,
        revision: i32,
        send_email: bool,
    ) -> Result<super::prejoining::PrejoiningInvitation> {
        super::prejoining::reissue(ctx, id, revision, send_email).await
    }
    async fn request_prejoining_changes(
        &self,
        ctx: &Context<'_>,
        id: ID,
        revision: i32,
        feedback: String,
    ) -> Result<super::prejoining::PrejoiningCandidate> {
        super::prejoining::review(ctx, id, revision, "REQUEST_CHANGES", Some(feedback)).await
    }
    async fn approve_prejoining(
        &self,
        ctx: &Context<'_>,
        id: ID,
        revision: i32,
    ) -> Result<super::prejoining::PrejoiningCandidate> {
        super::prejoining::review(ctx, id, revision, "APPROVE", None).await
    }
    async fn cancel_prejoining(
        &self,
        ctx: &Context<'_>,
        id: ID,
        revision: i32,
    ) -> Result<super::prejoining::PrejoiningCandidate> {
        super::prejoining::review(ctx, id, revision, "CANCEL", None).await
    }
    async fn confirm_prejoining_joined(
        &self,
        ctx: &Context<'_>,
        input: super::prejoining::ConfirmPrejoiningInput,
    ) -> Result<super::prejoining::PrejoiningCandidate> {
        super::prejoining::confirm(ctx, input).await
    }
    async fn configure_employee_code_policy(&self,ctx:&Context<'_>,input:super::employee_controls::ConfigureEmployeeCodePolicyInput)->Result<super::employee_controls::EmployeeCodePolicy> {
        super::employee_controls::configure(ctx,input).await
    }

    async fn create_employee(
        &self,
        ctx: &Context<'_>,
        input: CreateEmployeeInput,
    ) -> Result<EmployeeDto> {
        require_employee_mutation_rbac(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;

        let login_account = input.login_account;
        let actor = require_client_claims(ctx)?.sub;
        let request_id = input.request_id.as_ref().map(|id|parse_uuid(id,"requestId")).transpose()?;
        let command = crate::services::employee_create::EmployeeCreateCommand {
            request_id,
            override_reason: input.code_override_reason,
            override_authorized: require_client_claims(ctx)?.has_any_permission(&["employee:code_override"])
                && require_client_claims(ctx)?.scope_for_permission("employee:code_override") == Some(kabipay_common::context::ScopeType::All),
        };
        let entitled=super::tenant_roles::entitlements(ctx).await?;
        if login_account.is_some() {
            require_tenant_rbac_admin(ctx)?;
        }

        let data = NewEmployee {
            employee_code: input.employee_code.unwrap_or_default(),
            first_name: input.first_name,
            last_name: input.last_name,
            date_of_joining: input.date_of_joining,
            department_id: opt_uuid(&input.department_id, "departmentId")?,
            designation_id: opt_uuid(&input.designation_id, "designationId")?,
            reporting_manager_id: opt_uuid(&input.reporting_manager_id, "reportingManagerId")?,
            employment_type: input.employment_type,
            status: input
                .status
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "ACTIVE".into()),
            user_id: opt_uuid(&input.user_id, "userId")?,
        };

        let m = if let Some(login) = login_account {
            let initial_password =
                validate_admin_password(login.initial_password, "initialPassword")?;
            let password_hash = hash_password_async(initial_password).await?;
            let role_ids = parse_role_ids(login.role_ids)?;
            crate::services::employee_create::create_for_actor(
                &db,
                tenant_id,
                actor,
                data,
                Some(employee_service::NewLoginAccount {
                    username: login.username,
                    email: login.email,
                    password_hash,
                    role_ids,
                }),
                command,
                &entitled,
            )
            .await
            .map_err(KabiPayError::into_graphql)?
        } else {
            crate::services::employee_create::create_for_actor(&db, tenant_id, actor, data, None, command, &entitled)
                .await
                .map_err(KabiPayError::into_graphql)?
        };
        let mut enriched = enrich_employee_dtos(&db, tenant_id, vec![EmployeeDto::from(m)]).await?;
        enriched.pop().ok_or_else(|| {
            KabiPayError::Internal("Employee presentation unavailable".into()).into_graphql()
        })
    }

    async fn provision_employee_login(
        &self,
        ctx: &Context<'_>,
        input: ProvisionEmployeeLoginInput,
    ) -> Result<EmployeeDto> {
        require_tenant_rbac_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        let initial_password = validate_admin_password(input.initial_password, "initialPassword")?;
        let password_hash = hash_password_async(initial_password).await?;
        let role_ids = parse_role_ids(input.role_ids)?;
        let entitled=super::tenant_roles::entitlements(ctx).await?;
        let m = crate::services::tenant_role_lifecycle::provision_login(
            &db,
            tenant_id,
            require_client_claims(ctx)?.sub,
            employee_id,
            employee_service::NewLoginAccount {
                username: input.username,
                email: input.email,
                password_hash,
                role_ids,
            },
            &entitled,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        let mut enriched = enrich_employee_dtos(&db, tenant_id, vec![EmployeeDto::from(m)]).await?;
        enriched.pop().ok_or_else(|| {
            KabiPayError::Internal("Employee presentation unavailable".into()).into_graphql()
        })
    }

    async fn reset_employee_password(
        &self,
        ctx: &Context<'_>,
        input: ResetEmployeePasswordInput,
    ) -> Result<bool> {
        require_tenant_rbac_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        let new_password = validate_admin_password(input.new_password, "newPassword")?;
        let password_hash = hash_password_async(new_password).await?;
        employee_service::reset_linked_user_password_for_actor(
            &db,
            tenant_id,
            employee_id,
            password_hash,
            Some(require_client_claims(ctx)?.sub),
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }

    async fn update_employee(
        &self,
        ctx: &Context<'_>,
        input: UpdateEmployeeInput,
    ) -> Result<EmployeeDto> {
        require_employee_mutation_rbac(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let eid = parse_uuid(&input.id, "id")?;
        let reporting_manager_id = match input.reporting_manager_id {
            None => None,
            Some(None) => Some(None),
            Some(Some(ref id)) => Some(Some(parse_uuid(id, "reportingManagerId")?)),
        };
        let patch = EmployeePatch {
            employee_code: input.employee_code,
            date_of_joining: input.date_of_joining,
            first_name: input.first_name,
            last_name: input.last_name,
            department_id: opt_uuid(&input.department_id, "departmentId")?,
            designation_id: opt_uuid(&input.designation_id, "designationId")?,
            reporting_manager_id,
            employment_type: input.employment_type,
            status: input.status,
            user_id: opt_uuid(&input.user_id, "userId")?,
            linked_user_email: input.linked_user_email,
        };
        let m = employee_service::update_for_actor(
            &db,
            tenant_id,
            eid,
            patch,
            ctx.data_opt::<ClientClaims>().map(|c| c.sub),
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        let mut enriched = enrich_employee_dtos(&db, tenant_id, vec![EmployeeDto::from(m)]).await?;
        enriched.pop().ok_or_else(|| {
            KabiPayError::Internal("Employee presentation unavailable".into()).into_graphql()
        })
    }

    /// HR: set or update monthly salary for an employee (`employment_history`), effective from a date.
    async fn set_employee_compensation(
        &self,
        ctx: &Context<'_>,
        input: SetEmployeeCompensationInput,
    ) -> Result<EmploymentHistoryRecordDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        let monthly = Decimal::from_str_exact(input.monthly_salary.trim()).map_err(|e| {
            KabiPayError::Validation(format!("monthlySalary: invalid decimal ({e})")).into_graphql()
        })?;
        let m = employment_history_service::set_monthly_salary(
            &db,
            tenant_id,
            claims.sub,
            eid,
            monthly,
            input.effective_from,
            input.change_reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(EmploymentHistoryRecordDto::from(m))
    }

    /// Upload a file to local `KABIPAY_LOCAL_FILE_ROOT` or object storage and attach `employee_document`.
    /// **Directory/HR** uploads are **`APPROVED`** immediately; others start **`PENDING`** for HR review.
    async fn upload_employee_document(
        &self,
        ctx: &Context<'_>,
        input: UploadEmployeeDocumentInput,
    ) -> Result<EmployeeDocumentDto> {
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        let claims = require_client_claims(ctx)?;
        let m = upload_profile_document(
            &db,
            tenant_id,
            claims.sub,
            claims.can_manage_employee_directory(),
            input,
        )
        .await?;
        enrich_employee_document_dto(&db, tenant_id, m).await
    }

    /// Upload a tenant-scoped file and return its reusable `file_storage.id`.
    async fn upload_tenant_file(
        &self,
        ctx: &Context<'_>,
        input: UploadTenantFileInput,
    ) -> Result<UploadedTenantFileDto> {
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let uploader = Some(require_client_claims(ctx)?.sub);
        let bytes = STANDARD
            .decode(input.content_base64.as_bytes())
            .map_err(|e| KabiPayError::Validation(format!("contentBase64: {e}")).into_graphql())?;
        let m = document_file_service::upload_tenant_file(
            &db,
            tenant_id,
            uploader,
            input.file_name,
            input.mime_type,
            bytes,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(UploadedTenantFileDto::from(m))
    }

    /// Stage a private company-document upload without exposing `file_storage` metadata.
    async fn upload_company_document_file(
        &self,
        ctx: &Context<'_>,
        input: UploadCompanyDocumentFileInput,
    ) -> Result<StagedCompanyDocumentUploadDto> {
        let claims = require_client_claims(ctx)?;
        require_company_document_manager(claims)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let bytes = STANDARD
            .decode(input.content_base64.as_bytes())
            .map_err(|error| {
                KabiPayError::Validation(format!("contentBase64: {error}")).into_graphql()
            })?;
        let staged = document_file_service::upload_company_document_file(
            &db,
            tenant_id,
            claims.sub,
            input.file_name,
            input.mime_type,
            bytes,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(StagedCompanyDocumentUploadDto::from_parts(
            staged.stage,
            staged.file,
        ))
    }

    /// HR/admin: publish a company policy, onboarding, or exit-formality document.
    async fn create_company_document(
        &self,
        ctx: &Context<'_>,
        input: CreateCompanyDocumentInput,
    ) -> Result<CompanyDocumentDto> {
        let claims = require_client_claims(ctx)?;
        require_company_document_manager(claims)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let staged_upload_id = parse_uuid(&input.staged_upload_id, "stagedUploadId")?;
        let created = company_document_service::create_company_document(
            &db,
            tenant_id,
            company_document_service::NewCompanyDocument {
                category: input.category,
                title: input.title,
                description: input.description,
                staged_upload_id,
                visible_to_employees: input.visible_to_employees,
                uploaded_by: claims.sub,
            },
        )
        .await;
        let (row, file) = match created {
            Ok(result) => result,
            Err(error) => {
                if let Err(cleanup_error) = document_file_service::cleanup_unlinked_company_upload(
                    &db,
                    tenant_id,
                    staged_upload_id,
                    claims.sub,
                )
                .await
                {
                    tracing::warn!(
                        tenant_id = %tenant_id,
                        code = cleanup_error.code(),
                        "company-document upload compensation failed"
                    );
                }
                return Err(error.into_graphql());
            }
        };
        Ok(CompanyDocumentDto::from(row).with_file(Some(&file)))
    }

    /// HR/admin: archive a company document without deleting its private file.
    async fn archive_company_document(
        &self,
        ctx: &Context<'_>,
        company_document_id: ID,
    ) -> Result<CompanyDocumentDto> {
        let claims = require_client_claims(ctx)?;
        require_company_document_manager(claims)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let document_id = parse_uuid(&company_document_id, "companyDocumentId")?;
        let row = company_document_service::archive_company_document(&db, tenant_id, document_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(CompanyDocumentDto::from(row))
    }

    /// HR/admin: permanently delete a company document and durably schedule its private file
    /// for physical deletion. Use `archiveCompanyDocument` when audit retention is required.
    async fn delete_company_document(
        &self,
        ctx: &Context<'_>,
        company_document_id: ID,
    ) -> Result<bool> {
        let claims = require_client_claims(ctx)?;
        require_company_document_manager(claims)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let document_id = parse_uuid(&company_document_id, "companyDocumentId")?;
        company_document_service::delete_company_document(&db, tenant_id, document_id, claims.sub)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// Demographics + emergency contact. Employee may edit **self**; HR may edit anyone in scope.
    async fn update_employee_personal_profile(
        &self,
        ctx: &Context<'_>,
        input: UpdateEmployeePersonalProfileInput,
    ) -> Result<EmployeeDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        let viewer = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer != Some(eid) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "use your own employee id or employee:write to update another profile".into(),
            )
            .into_graphql());
        }
        if viewer == Some(eid)
            && !claims.can_manage_employee_directory()
            && (input.first_name.is_some()
                || input.last_name.is_some()
                || input.date_of_birth.is_some())
        {
            return Err(KabiPayError::Forbidden(
                "legal name and date of birth changes require an HR-reviewed profile change request"
                    .into(),
            )
            .into_graphql());
        }
        let patch = PersonalProfilePatch {
            first_name: input.first_name,
            last_name: input.last_name,
            date_of_birth: input.date_of_birth,
            gender: input.gender,
            marital_status: input.marital_status,
            nationality: input.nationality,
            blood_group: input.blood_group,
            emergency_contact_name: input.emergency_contact_name,
            emergency_contact_phone: input.emergency_contact_phone,
            emergency_contact_relation: input.emergency_contact_relation,
        };
        let m = employee_service::update_personal_profile(&db, tenant_id, eid, patch)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let dto = EmployeeDto::from(m);
        let mut enriched = enrich_employee_dtos(&db, tenant_id, vec![dto]).await?;
        enriched.pop().ok_or_else(|| {
            KabiPayError::Internal("failed to enrich employee dto".into()).into_graphql()
        })
    }

    /// Direct self-service fields that do not change legal identity or organization assignment.
    async fn update_employee_self_service_profile(
        &self,
        ctx: &Context<'_>,
        input: UpdateEmployeeSelfServiceProfileInput,
    ) -> Result<EmployeeDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "use your own employee id or employee:write".into(),
            )
            .into_graphql());
        }
        let updated = employee_service::update_self_service_profile(
            &db,
            tenant_id,
            employee_id,
            SelfServiceProfilePatch {
                personal_phone: input.personal_phone,
                current_address: input.current_address,
                permanent_address: input.permanent_address,
                gender: input.gender,
                marital_status: input.marital_status,
                nationality: input.nationality,
                blood_group: input.blood_group,
                emergency_contact_name: input.emergency_contact_name,
                emergency_contact_phone: input.emergency_contact_phone,
                emergency_contact_relation: input.emergency_contact_relation,
            },
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        let mut enriched =
            enrich_employee_dtos(&db, tenant_id, vec![EmployeeDto::from(updated)]).await?;
        enriched.pop().ok_or_else(|| {
            KabiPayError::Internal("updated employee profile missing".into()).into_graphql()
        })
    }

    async fn submit_employee_profile_change(
        &self,
        ctx: &Context<'_>,
        input: SubmitEmployeeProfileChangeInput,
    ) -> Result<EmployeeProfileChangeRequestDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "use your own employee id or employee:write".into(),
            )
            .into_graphql());
        }
        let supporting_document_id = input
            .supporting_document_id
            .as_ref()
            .map(|id| parse_uuid(id, "supportingDocumentId"))
            .transpose()?;
        let row = profile_change_service::submit_request(
            &db,
            tenant_id,
            employee_id,
            claims.sub,
            NewProfileChange {
                request_type: input.request_type,
                first_name: input.first_name,
                last_name: input.last_name,
                date_of_birth: input.date_of_birth,
                pan_number: input.pan_number,
                aadhaar_number: input.aadhaar_number,
                bank_name: input.bank_name,
                account_number: input.account_number,
                ifsc_code: input.ifsc_code,
                account_type: input.account_type,
                supporting_document_id,
            },
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(EmployeeProfileChangeRequestDto::from(row))
    }

    async fn cancel_employee_profile_change(
        &self,
        ctx: &Context<'_>,
        request_id: ID,
    ) -> Result<EmployeeProfileChangeRequestDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let request_id = parse_uuid(&request_id, "requestId")?;
        let existing = profile_change_service::find_request(&db, tenant_id, request_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .ok_or_else(|| {
                KabiPayError::NotFound {
                    entity: "employeeProfileChangeRequest",
                    id: request_id.to_string(),
                }
                .into_graphql()
            })?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, existing.employee_id).await?;
        let row = profile_change_service::cancel_request(
            &db,
            tenant_id,
            request_id,
            claims.sub,
            claims.can_manage_employee_directory(),
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(EmployeeProfileChangeRequestDto::from(row))
    }

    async fn resolve_employee_profile_change(
        &self,
        ctx: &Context<'_>,
        request_id: ID,
        approved: bool,
        rejection_reason: Option<String>,
    ) -> Result<EmployeeProfileChangeRequestDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let request_id = parse_uuid(&request_id, "requestId")?;
        let existing = profile_change_service::find_request(&db, tenant_id, request_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .ok_or_else(|| {
                KabiPayError::NotFound {
                    entity: "employeeProfileChangeRequest",
                    id: request_id.to_string(),
                }
                .into_graphql()
            })?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, existing.employee_id).await?;
        let row = profile_change_service::resolve_request(
            &db,
            tenant_id,
            request_id,
            claims.sub,
            approved,
            rejection_reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(EmployeeProfileChangeRequestDto::from(row))
    }

    async fn upsert_employee_education(
        &self,
        ctx: &Context<'_>,
        input: UpsertEmployeeEducationInput,
    ) -> Result<EmployeeEducationDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "education records may only be changed by the employee or HR".into(),
            )
            .into_graphql());
        }
        let record_id = input
            .id
            .as_ref()
            .map(|id| parse_uuid(id, "educationId"))
            .transpose()?;
        let row = profile_record_service::save_education(
            &db,
            tenant_id,
            employee_id,
            record_id,
            EducationRecordInput {
                education_level: input.education_level,
                qualification: input.qualification,
                field_of_study: input.field_of_study,
                institution: input.institution,
                board_university: input.board_university,
                start_date: input.start_date,
                completion_year: input.completion_year,
                grade_score: input.grade_score,
                description: input.description,
            },
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        education_dto(&db, tenant_id, row).await
    }

    async fn delete_employee_education(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        education_id: ID,
    ) -> Result<bool> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "education records may only be deleted by the employee or HR".into(),
            )
            .into_graphql());
        }
        profile_record_service::delete_education(
            &db,
            tenant_id,
            employee_id,
            parse_uuid(&education_id, "educationId")?,
            claims.sub,
        )
        .await
        .map_err(KabiPayError::into_graphql)
    }

    async fn link_employee_education_evidence(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        education_id: ID,
        employee_document_id: ID,
    ) -> Result<EmployeeEducationDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "education evidence may only be linked by the employee or HR".into(),
            )
            .into_graphql());
        }
        let row = profile_record_service::link_education_evidence(
            &db,
            tenant_id,
            employee_id,
            parse_uuid(&education_id, "educationId")?,
            parse_uuid(&employee_document_id, "employeeDocumentId")?,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        education_dto(&db, tenant_id, row).await
    }

    async fn upload_employee_education_evidence(
        &self,
        ctx: &Context<'_>,
        education_id: ID,
        input: UploadEmployeeDocumentInput,
    ) -> Result<EmployeeEducationDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "education evidence may only be uploaded by the employee or HR".into(),
            )
            .into_graphql());
        }
        let record_id = parse_uuid(&education_id, "educationId")?;
        let document = upload_profile_document(
            &db,
            tenant_id,
            claims.sub,
            claims.can_manage_employee_directory(),
            input,
        )
        .await?;
        match profile_record_service::link_education_evidence(
            &db,
            tenant_id,
            employee_id,
            record_id,
            document.id,
        )
        .await
        {
            Ok(row) => education_dto(&db, tenant_id, row).await,
            Err(error) => {
                if let Err(cleanup_error) =
                    document_file_service::cleanup_unlinked_employee_document(
                        &db,
                        tenant_id,
                        document.id,
                    )
                    .await
                {
                    tracing::error!(
                        tenant_id = %tenant_id,
                        code = cleanup_error.code(),
                        "failed to compensate unlinked education evidence upload"
                    );
                }
                Err(error.into_graphql())
            }
        }
    }

    async fn resolve_employee_education(
        &self,
        ctx: &Context<'_>,
        education_id: ID,
        approved: bool,
        rejection_reason: Option<String>,
    ) -> Result<EmployeeEducationDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let education_id = parse_uuid(&education_id, "educationId")?;
        let existing = profile_record_service::find_education(&db, tenant_id, education_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .ok_or_else(|| {
                KabiPayError::NotFound {
                    entity: "employeeEducation",
                    id: education_id.to_string(),
                }
                .into_graphql()
            })?;
        if resolve_client_employee_id(ctx, &db, tenant_id).await.ok() == Some(existing.employee_id)
        {
            return Err(KabiPayError::Forbidden(
                "employees cannot verify their own education evidence".into(),
            )
            .into_graphql());
        }
        assert_employee_in_data_scope(ctx, &db, tenant_id, existing.employee_id).await?;
        let row = profile_record_service::review_education(
            &db,
            tenant_id,
            education_id,
            claims.sub,
            approved,
            rejection_reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        education_dto(&db, tenant_id, row).await
    }

    async fn upsert_employee_work_experience(
        &self,
        ctx: &Context<'_>,
        input: UpsertEmployeeWorkExperienceInput,
    ) -> Result<EmployeeWorkExperienceDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "work experience may only be changed by the employee or HR".into(),
            )
            .into_graphql());
        }
        let record_id = input
            .id
            .as_ref()
            .map(|id| parse_uuid(id, "workExperienceId"))
            .transpose()?;
        let row = profile_record_service::save_work_experience(
            &db,
            tenant_id,
            employee_id,
            record_id,
            WorkExperienceRecordInput {
                company: input.company,
                role_title: input.role_title,
                employment_type: input.employment_type,
                location: input.location,
                start_date: input.start_date,
                end_date: input.end_date,
                is_current: input.is_current,
                description: input.description,
            },
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        work_experience_dto(&db, tenant_id, row).await
    }

    async fn delete_employee_work_experience(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        work_experience_id: ID,
    ) -> Result<bool> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "work experience may only be deleted by the employee or HR".into(),
            )
            .into_graphql());
        }
        profile_record_service::delete_work_experience(
            &db,
            tenant_id,
            employee_id,
            parse_uuid(&work_experience_id, "workExperienceId")?,
            claims.sub,
        )
        .await
        .map_err(KabiPayError::into_graphql)
    }

    async fn link_employee_work_experience_evidence(
        &self,
        ctx: &Context<'_>,
        employee_id: ID,
        work_experience_id: ID,
        employee_document_id: ID,
    ) -> Result<EmployeeWorkExperienceDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "work evidence may only be linked by the employee or HR".into(),
            )
            .into_graphql());
        }
        let row = profile_record_service::link_work_evidence(
            &db,
            tenant_id,
            employee_id,
            parse_uuid(&work_experience_id, "workExperienceId")?,
            parse_uuid(&employee_document_id, "employeeDocumentId")?,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        work_experience_dto(&db, tenant_id, row).await
    }

    async fn upload_employee_work_experience_evidence(
        &self,
        ctx: &Context<'_>,
        work_experience_id: ID,
        input: UploadEmployeeDocumentInput,
    ) -> Result<EmployeeWorkExperienceDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, employee_id).await?;
        let viewer_id = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer_id != Some(employee_id) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "work evidence may only be uploaded by the employee or HR".into(),
            )
            .into_graphql());
        }
        let record_id = parse_uuid(&work_experience_id, "workExperienceId")?;
        let document = upload_profile_document(
            &db,
            tenant_id,
            claims.sub,
            claims.can_manage_employee_directory(),
            input,
        )
        .await?;
        match profile_record_service::link_work_evidence(
            &db,
            tenant_id,
            employee_id,
            record_id,
            document.id,
        )
        .await
        {
            Ok(row) => work_experience_dto(&db, tenant_id, row).await,
            Err(error) => {
                if let Err(cleanup_error) =
                    document_file_service::cleanup_unlinked_employee_document(
                        &db,
                        tenant_id,
                        document.id,
                    )
                    .await
                {
                    tracing::error!(
                        tenant_id = %tenant_id,
                        code = cleanup_error.code(),
                        "failed to compensate unlinked work evidence upload"
                    );
                }
                Err(error.into_graphql())
            }
        }
    }

    async fn resolve_employee_work_experience(
        &self,
        ctx: &Context<'_>,
        work_experience_id: ID,
        approved: bool,
        rejection_reason: Option<String>,
    ) -> Result<EmployeeWorkExperienceDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let work_experience_id = parse_uuid(&work_experience_id, "workExperienceId")?;
        let existing =
            profile_record_service::find_work_experience(&db, tenant_id, work_experience_id)
                .await
                .map_err(KabiPayError::into_graphql)?
                .ok_or_else(|| {
                    KabiPayError::NotFound {
                        entity: "employeeWorkExperience",
                        id: work_experience_id.to_string(),
                    }
                    .into_graphql()
                })?;
        if resolve_client_employee_id(ctx, &db, tenant_id).await.ok() == Some(existing.employee_id)
        {
            return Err(KabiPayError::Forbidden(
                "employees cannot verify their own work experience evidence".into(),
            )
            .into_graphql());
        }
        assert_employee_in_data_scope(ctx, &db, tenant_id, existing.employee_id).await?;
        let row = profile_record_service::review_work_experience(
            &db,
            tenant_id,
            work_experience_id,
            claims.sub,
            approved,
            rejection_reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        work_experience_dto(&db, tenant_id, row).await
    }

    /// Employee managers may save or explicitly clear the payroll identifier in their data scope.
    async fn set_employee_uan_number(
        &self,
        ctx: &Context<'_>,
        input: crate::resolvers::types::SetEmployeeUanNumberInput,
    ) -> Result<Option<String>> {
        require_employee_mutation_rbac(ctx)?;
        require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        super::query::require_payroll_sensitive_access(ctx, eid)?;
        let db = tenant_db(ctx, tenant_id).await?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        crate::services::employee_uan_service::set(&db, tenant_id, eid, &input.uan_number)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// Employee managers may save or explicitly clear the ESIC identifier in their data scope.
    async fn set_employee_esic_number(
        &self,
        ctx: &Context<'_>,
        input: crate::resolvers::types::SetEmployeeEsicNumberInput,
    ) -> Result<Option<String>> {
        require_employee_mutation_rbac(ctx)?;
        require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        super::query::require_payroll_sensitive_access(ctx, eid)?;
        let db = tenant_db(ctx, tenant_id).await?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        crate::services::employee_esic_service::set(&db, tenant_id, eid, &input.esic_number)
            .await
            .map_err(KabiPayError::into_graphql)
    }

    /// Upsert the primary bank row (self or **`employee:write`**).
    async fn upsert_employee_primary_bank(
        &self,
        ctx: &Context<'_>,
        input: UpsertEmployeePrimaryBankInput,
    ) -> Result<EmployeeBankAccountDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        let viewer = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer != Some(eid) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "use your own employee id or employee:write".into(),
            )
            .into_graphql());
        }
        let m = profile_extras_service::upsert_primary_bank(
            &db,
            tenant_id,
            eid,
            input.bank_name,
            input.account_number,
            input.ifsc_code,
            input.account_type,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(EmployeeBankAccountDto::from_model(&m))
    }

    /// Upsert primary PAN (self or **`employee:write`**). Clears verification until HR re-verifies.
    async fn upsert_employee_primary_pan(
        &self,
        ctx: &Context<'_>,
        input: UpsertEmployeePrimaryPanInput,
    ) -> Result<EmployeePanRecordDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        let viewer = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer != Some(eid) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "use your own employee id or employee:write".into(),
            )
            .into_graphql());
        }
        let m = profile_extras_service::upsert_primary_pan(&db, tenant_id, eid, input.pan_number)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(EmployeePanRecordDto::from_model(&m))
    }

    /// Upsert primary Aadhaar last‑4 (self or **`employee:write`**). Clears verification.
    async fn upsert_employee_primary_aadhaar(
        &self,
        ctx: &Context<'_>,
        input: UpsertEmployeePrimaryAadhaarInput,
    ) -> Result<EmployeeAadhaarRecordDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let eid = parse_uuid(&input.employee_id, "employeeId")?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, eid).await?;
        let viewer = resolve_client_employee_id(ctx, &db, tenant_id).await.ok();
        if viewer != Some(eid) && !claims.can_manage_employee_directory() {
            return Err(KabiPayError::Forbidden(
                "use your own employee id or employee:write".into(),
            )
            .into_graphql());
        }
        let m = profile_extras_service::upsert_primary_aadhaar(
            &db,
            tenant_id,
            eid,
            input.aadhaar_number,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(EmployeeAadhaarRecordDto::from_model(&m))
    }

    /// HR: approve or reject a **`PENDING`** employee document.
    async fn resolve_employee_document(
        &self,
        ctx: &Context<'_>,
        employee_document_id: ID,
        approved: bool,
    ) -> Result<EmployeeDocumentDto> {
        require_employee_mutation_rbac(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let doc_id = parse_uuid(&employee_document_id, "employeeDocumentId")?;
        let existing = employee_document::Entity::find_by_id(doc_id)
            .filter(employee_document::Column::TenantId.eq(tenant_id))
            .filter(employee_document::Column::IsDeleted.eq(false))
            .one(&db)
            .await
            .map_err(|e: sea_orm::DbErr| KabiPayError::from(e).into_graphql())?
            .ok_or_else(|| {
                KabiPayError::NotFound {
                    entity: "employeeDocument",
                    id: doc_id.to_string(),
                }
                .into_graphql()
            })?;
        assert_employee_in_data_scope(ctx, &db, tenant_id, existing.employee_id).await?;
        let m = document_service::resolve_employee_document_status(
            &db, tenant_id, doc_id, approved, claims.sub,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        enrich_employee_document_dto(&db, tenant_id, m).await
    }

    /// Mark an onboarding checklist row complete or incomplete. Employees may update **their own**
    /// tasks; HR / directory roles may update tasks for employees in their data scope.
    async fn set_onboarding_checklist_item_completed(
        &self,
        ctx: &Context<'_>,
        checklist_item_id: ID,
        is_completed: bool,
    ) -> Result<OnboardingChecklistItemDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let task_id = parse_uuid(&checklist_item_id, "checklistItemId")?;
        let row = onboarding_checklist::Entity::find_by_id(task_id)
            .filter(onboarding_checklist::Column::TenantId.eq(tenant_id))
            .one(&db)
            .await
            .map_err(|e: sea_orm::DbErr| KabiPayError::from(e).into_graphql())?
            .ok_or_else(|| {
                KabiPayError::NotFound {
                    entity: "onboardingChecklistItem",
                    id: task_id.to_string(),
                }
                .into_graphql()
            })?;
        let viewer = resolve_client_employee_id(ctx, &db, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let hr_or_onboarding =
            claims.can_manage_employee_directory() || claims.can_manage_onboarding_tenant();
        if hr_or_onboarding {
            assert_employee_in_data_scope(ctx, &db, tenant_id, row.employee_id).await?;
        } else if claims.can_use_onboarding_self_service() {
            if row.employee_id != viewer {
                return Err(KabiPayError::Forbidden(
                    "you can only update your own onboarding tasks".into(),
                )
                .into_graphql());
            }
        } else {
            return Err(
                KabiPayError::Forbidden("onboarding permission required".into()).into_graphql(),
            );
        }
        let m = onboarding_service::set_task_completed(&db, tenant_id, task_id, is_completed)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(OnboardingChecklistItemDto::from(m))
    }

    /// File a separation / exit request (self-service, or HR on behalf of another employee).
    async fn submit_separation(
        &self,
        ctx: &Context<'_>,
        input: SubmitSeparationInput,
    ) -> Result<SeparationDto> {
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let target_emp = if let Some(ref eid) = input.employee_id {
            let e = parse_uuid(eid, "employeeId")?;
            if claims.can_manage_employee_directory() || claims.can_manage_onboarding_tenant() {
                e
            } else {
                return Err(KabiPayError::Forbidden(
                    "employee directory or onboarding management permission is required to file for another employee".into(),
                )
                .into_graphql());
            }
        } else {
            if !claims.can_use_onboarding_self_service() {
                return Err(
                    KabiPayError::Forbidden("onboarding:self permission required".into())
                        .into_graphql(),
                );
            }
            resolve_client_employee_id(ctx, &db, tenant_id)
                .await
                .map_err(KabiPayError::into_graphql)?
        };
        employee_service::find_by_id(&db, tenant_id, target_emp)
            .await
            .map_err(KabiPayError::into_graphql)?
            .ok_or_else(|| {
                KabiPayError::NotFound {
                    entity: "employee",
                    id: target_emp.to_string(),
                }
                .into_graphql()
            })?;
        let m = separation_service::insert_separation(
            &db,
            tenant_id,
            target_emp,
            input.separation_type,
            input.resignation_date,
            input.last_working_date,
            input.reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(SeparationDto::from(m))
    }

    /// Approve a pending separation (HR / directory roles — same gate as `createEmployee`).
    async fn approve_separation(
        &self,
        ctx: &Context<'_>,
        separation_id: ID,
        finance_review_id: Option<ID>,
    ) -> Result<SeparationDto> {
        require_offboarding_hr_mutation(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let business_date = TenantBusinessClock::load(ops_db(ctx)?, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?
            .now_date();
        let sid = parse_uuid(&separation_id, "separationId")?;
        let review_id = finance_review_id
            .as_ref()
            .map(|id| parse_uuid(id, "financeReviewId"))
            .transpose()?;
        let m = crate::services::exit_approval::approve(
            &db,
            tenant_id,
            sid,
            claims,
            review_id,
            business_date,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(SeparationDto::from(m))
    }

    /// Reject a pending separation (HR / directory roles).
    async fn cancel_exit_approval(&self, ctx: &Context<'_>, operation_id: ID) -> Result<bool> {
        require_offboarding_hr_mutation(ctx)?;
        let claims = require_client_claims(ctx)?;
        if kabipay_common::client_data_scope::data_scope_from_claims(
            Some(claims),
            "onboarding:manage",
        )
        .map_err(KabiPayError::into_graphql)?
            != kabipay_common::context::ScopeType::All
        {
            return Err(KabiPayError::Forbidden(
                "Exit approval cancellation requires ALL HR scope".into(),
            )
            .into_graphql());
        }
        let tenant = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant).await?;
        crate::services::finance_operation::cancel(
            &db,
            tenant,
            parse_uuid(&operation_id, "operationId")?,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }

    /// Reject a pending separation (HR / directory roles).
    async fn reject_separation(
        &self,
        ctx: &Context<'_>,
        separation_id: ID,
    ) -> Result<SeparationDto> {
        require_offboarding_hr_mutation(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let sid = parse_uuid(&separation_id, "separationId")?;
        let m = separation_service::resolve_separation(
            &db,
            tenant_id,
            sid,
            false,
            claims.sub,
            chrono::Utc::now().date_naive(),
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(SeparationDto::from(m))
    }

    /// HR: create DRAFT FNF + default clearance for an `APPROVED` separation (e.g. legacy row before auto-seed).
    async fn ensure_separation_offboarding_artifacts(
        &self,
        ctx: &Context<'_>,
        separation_id: ID,
    ) -> Result<bool> {
        require_offboarding_hr_mutation(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let sid = parse_uuid(&separation_id, "separationId")?;
        offboarding_fnf_service::backfill_approved_artifacts(
            &db,
            tenant_id,
            sid,
            require_client_claims(ctx)?,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }

    /// HR: toggle a department clearance line.
    async fn set_clearance_item_cleared(
        &self,
        ctx: &Context<'_>,
        clearance_id: ID,
        is_cleared: bool,
    ) -> Result<ClearanceChecklistItemDto> {
        require_offboarding_hr_mutation(ctx)?;
        let claims = require_client_claims(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let cid = parse_uuid(&clearance_id, "clearanceId")?;
        let m = offboarding_fnf_service::set_clearance_cleared(
            &db, tenant_id, cid, is_cleared, claims.sub,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(ClearanceChecklistItemDto::from(m))
    }

    async fn create_tenant_role(&self,ctx:&Context<'_>,name:String,reason:String)->Result<super::tenant_roles::TenantRoleControl> {
        super::tenant_roles::change(ctx,None,Some(name),None,reason).await
    }
    async fn rename_tenant_role(&self,ctx:&Context<'_>,role_id:ID,name:String,expected_revision:i64,reason:String)->Result<super::tenant_roles::TenantRoleControl> {
        super::tenant_roles::change(ctx,Some(role_id),Some(name),Some(expected_revision),reason).await
    }
    async fn archive_tenant_role(&self,ctx:&Context<'_>,role_id:ID,expected_revision:i64,reason:String)->Result<bool> {
        super::tenant_roles::change(ctx,Some(role_id),None,Some(expected_revision),reason).await?;Ok(true)
    }

    /// Replace permissions and exact scopes atomically, preserving administrator availability.
    async fn set_role_access(
        &self,
        ctx: &Context<'_>,
        role_id: ID,
        permission_ids: Vec<ID>,
        scopes: Vec<PermissionScopeAssignmentInput>,
        expected_revision: Option<i64>,
        reason: Option<String>,
    ) -> Result<bool> {
        require_tenant_rbac_admin(ctx)?;
        let rid = parse_uuid(&role_id, "roleId")?;
        let pids = permission_ids
            .iter()
            .map(|id| parse_uuid(id, "permissionId"))
            .collect::<Result<Vec<_>>>()?;
        let scopes = scopes
            .into_iter()
            .map(|s| (s.resource, s.action, s.scope_type))
            .collect();
        super::tenant_roles::access(ctx,rid,Some(pids),Some(scopes),expected_revision,reason).await
    }

    /// Compatibility endpoint: new grants require scope via setRoleAccess.
    async fn set_role_permissions(
        &self,
        ctx: &Context<'_>,
        role_id: ID,
        permission_ids: Vec<ID>,
        expected_revision: Option<i64>,
        reason: Option<String>,
    ) -> Result<bool> {
        let _ = require_tenant_rbac_admin(ctx)?;
        let rid = parse_uuid(&role_id, "roleId")?;
        let mut pids = Vec::with_capacity(permission_ids.len());
        for id in permission_ids {
            pids.push(parse_uuid(&id, "permissionId")?);
        }
        super::tenant_roles::access(ctx,rid,Some(pids),None,expected_revision,reason).await
    }

    /// Replace `user_role` rows for a user. Caller must re-login to refresh JWT claims.
    async fn set_user_roles(
        &self,
        ctx: &Context<'_>,
        user_id: ID,
        role_ids: Vec<ID>,
    ) -> Result<bool> {
        let _ = require_tenant_rbac_admin(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let uid = parse_uuid(&user_id, "userId")?;
        let mut rids = Vec::with_capacity(role_ids.len());
        for id in role_ids {
            rids.push(parse_uuid(&id, "roleId")?);
        }
        let entitled=super::tenant_roles::entitlements(ctx).await?;
        crate::services::tenant_role_lifecycle::assign_user_roles(
            &db,
            tenant_id,
            require_client_claims(ctx)?.sub,
            uid,
            rids,
            &entitled,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(true)
    }

    /// Replace `permission_scope` rows for a role (list-filter scopes).
    async fn set_role_permission_scopes(
        &self,
        ctx: &Context<'_>,
        role_id: ID,
        scopes: Vec<PermissionScopeAssignmentInput>,
        expected_revision: Option<i64>,
        reason: Option<String>,
    ) -> Result<bool> {
        let _ = require_tenant_rbac_admin(ctx)?;
        let rid = parse_uuid(&role_id, "roleId")?;
        let tuples: Vec<(String, String, String)> = scopes
            .into_iter()
            .map(|s| (s.resource, s.action, s.scope_type))
            .collect();
        super::tenant_roles::access(ctx,rid,None,Some(tuples),expected_revision,reason).await
    }
}
