//! One transaction owns the identifier, employee/login and retry receipt.
use super::{
    employee_code_service as codes,
    employee_service::{self, NewEmployee, NewLoginAccount},
    rbac_admin_service,
};
use crate::entities::d0007_employee_core::employee;
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_organization_tenant::statement;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, TransactionTrait,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub struct EmployeeCreateCommand {
    pub request_id: Option<Uuid>,
    pub override_reason: Option<String>,
    pub override_authorized: bool,
}

fn fingerprint(
    data: &NewEmployee,
    login: Option<&NewLoginAccount>,
    reason: Option<&str>,
) -> String {
    // Credentials are intentionally absent. A replay never writes a new credential.
    let payload = serde_json::json!({
        "code":data.employee_code.trim().to_ascii_uppercase(),"firstName":data.first_name,
        "lastName":data.last_name,"doj":data.date_of_joining,"department":data.department_id,
        "designation":data.designation_id,"manager":data.reporting_manager_id,
        "employmentType":data.employment_type,"status":data.status,"user":data.user_id,
        "login":login.map(|l|serde_json::json!({"username":l.username,"email":l.email,"roles":l.role_ids})),
        "reason":reason.map(str::trim)
    });
    format!("{:x}", Sha256::digest(payload.to_string().as_bytes()))
}

pub async fn create_for_actor(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    mut data: NewEmployee,
    login: Option<NewLoginAccount>,
    command: EmployeeCreateCommand,
    entitlements: &kabipay_common::entitlements::Entitlements,
) -> KabiPayResult<employee::Model> {
    let legacy_reason = (command.request_id.is_none() && !data.employee_code.trim().is_empty())
        .then_some("Legacy supplied-code create");
    let reason = if data.employee_code.trim().is_empty() {
        None
    } else {
        command.override_reason.as_deref().or(legacy_reason)
    };
    let code = codes::validate_override(
        Some(&data.employee_code),
        reason,
        command.override_authorized,
    )?;
    if code.is_none() && command.request_id.is_none() {
        return Err(KabiPayError::Validation(
            "requestId is required for automatic employee code allocation".into(),
        ));
    }
    let digest = fingerprint(&data, login.as_ref(), reason);
    let tx = db.begin().await?;
    let result = async {
        entitlements.require_tenant(tenant)?;
        entitlements.require("EMPLOYEE")?;
        // Shared with role revocation/account administration; lock ordering is account, code.
        tx.execute(statement("SELECT pg_advisory_xact_lock(hashtextextended($1,0))",vec![format!("company-account-admin:{tenant}").into()])).await?;
        if codes::require_current_permission(&tx,tenant,actor,"write").await.is_err() {
            codes::require_current_permission(&tx,tenant,actor,"manage").await?;
        }
        if login.is_some() { rbac_admin_service::require_fresh_direct_rbac_admin(&tx,tenant,actor).await?; }
        if code.is_some() { codes::require_current_permission(&tx,tenant,actor,"code_override").await?; }
        codes::lock_allocation(&tx,tenant).await?;
        if let Some(request) = command.request_id {
            if let Some(row) = tx.query_one(statement("SELECT actor_id,fingerprint,employee_id FROM employee_create_receipt WHERE tenant_id=$1 AND request_id=$2",vec![tenant.into(),request.into()])).await? {
                if row.try_get::<Uuid>("","actor_id")? != actor || row.try_get::<String>("","fingerprint")? != digest {
                    return Err(KabiPayError::ConflictRule { code:"EMPLOYEE_CREATE_RETRY_CONFLICT",message:"requestId was already used with a different employee command".into() });
                }
                return employee::Entity::find_by_id(row.try_get::<Uuid>("","employee_id")?).filter(employee::Column::TenantId.eq(tenant)).one(&tx).await?
                    .ok_or_else(||KabiPayError::ConflictRule {code:"EMPLOYEE_CREATE_HISTORY_UNAVAILABLE",message:"the original employee history is unavailable; this request cannot create a replacement".into()});
            }
        }
        data.employee_code = codes::allocate(&tx,tenant,code).await?;
        if !matches!(data.status.as_str(), "ACTIVE" | "PROBATION") {
            return Err(KabiPayError::Validation("new hires must use active or probation status".into()));
        }
        let decision = super::probation_admission::decide(&tx, tenant, entitlements.business_date(), data.employment_type.as_deref()).await?;
        let employee_id = Uuid::new_v4();
        let admission_id = super::probation_admission::record(&tx, tenant, employee_id, super::probation_admission::Actor::Local(actor), &decision).await?;
        data.status = if decision.required { "PROBATION" } else { "ACTIVE" }.into();
        let roles=login.as_ref().map(|account|account.role_ids.clone());
        let created = match login {
            Some(account) => employee_service::create_with_login_and_id_in_transaction(&tx,tenant,employee_id,data,account).await?,
            None => employee_service::create_with_id(&tx,tenant,employee_id,data).await?,
        };
        if decision.required {
            super::probation_case::start_admitted(&tx, tenant, Some(actor), employee_id, decision.business_date, decision.policy_id, admission_id).await?;
        }
        if let Some(roles)=roles {
            super::tenant_role_delegation::validate_role_catalogue(&tx,tenant,&roles,entitlements).await?;
            let scopes=super::tenant_role_delegation::role_scopes(&tx,tenant,&roles).await?;
            let user=created.user_id.ok_or_else(||KabiPayError::Internal("created login link unavailable".into()))?;
            super::tenant_role_delegation::validate_for_recipients(&tx,tenant,actor,&scopes,&[user],entitlements).await?;
        }
        if let Some(request) = command.request_id {
            tx.execute(statement("INSERT INTO employee_create_receipt(tenant_id,request_id,actor_id,fingerprint,employee_id) VALUES($1,$2,$3,$4,$5)",vec![tenant.into(),request.into(),actor.into(),digest.into(),created.id.into()])).await?;
        }
        tx.execute(statement("INSERT INTO employee_code_audit(id,tenant_id,employee_id,actor_id,operation,reason,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7)",
            vec![Uuid::new_v4().into(),tenant.into(),created.id.into(),actor.into(),if reason.is_some() {"OVERRIDE"}else{"ALLOCATE"}.into(),reason.map(str::to_owned).into(),serde_json::json!({"employeeCode":created.employee_code,"requestId":command.request_id}).into()])).await?;
        Ok(created)
    }.await;
    match result {
        Ok(created) => {
            tx.commit().await?;
            Ok(created)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
