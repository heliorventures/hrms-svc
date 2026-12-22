//! Policy selection for a new hire inside the writer's transaction.
use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

pub struct Decision {
    pub policy_id: Uuid,
    pub business_date: NaiveDate,
    pub employment_type: Option<String>,
    pub required: bool,
}

pub enum Actor {
    Local(Uuid),
    Organization {
        source_user: Uuid,
        source_tenant: Uuid,
        principal: Uuid,
        command: Uuid,
    },
}

/// Record an independently checked decision before inserting its employee.
pub async fn record(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    actor: Actor,
    decision: &Decision,
) -> KabiPayResult<Uuid> {
    let (kind, user, source_tenant, principal, command) = match actor {
        Actor::Local(user) => ("LOCAL", user, None, None, None),
        Actor::Organization {
            source_user,
            source_tenant,
            principal,
            command,
        } => (
            "ORGANIZATION",
            source_user,
            Some(source_tenant),
            Some(principal),
            Some(command),
        ),
    };
    let id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO probation_admission(id,tenant_id,employee_id,policy_id,business_date,employment_type,result,actor_kind,actor_user_id,source_tenant_id,organization_principal_id,organization_command_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        [id.into(),tenant.into(),employee.into(),decision.policy_id.into(),decision.business_date.into(),decision.employment_type.clone().into(),if decision.required { "REQUIRED" } else { "NOT_APPLICABLE" }.into(),kind.into(),user.into(),source_tenant.into(),principal.into(),command.into()])).await?;
    Ok(id)
}

/// Record a historical import only after checking the current importer's full authority.
pub async fn record_historical_import(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    actor: Uuid,
    business_date: NaiveDate,
    employment_type: Option<&str>,
) -> KabiPayResult<Uuid> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("company-account-admin:{tenant}").into()],
    ))
    .await?;
    for resource in ["employee", "payroll", "leave"] {
        super::employee_code_service::require_current_resource_permission(
            tx, tenant, actor, resource, "manage",
        )
        .await?;
    }
    let id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO probation_admission(id,tenant_id,employee_id,business_date,employment_type,result,actor_kind,actor_user_id) VALUES($1,$2,$3,$4,$5,'HISTORICAL_UNKNOWN','HISTORICAL_IMPORT',$6)",
        [id.into(),tenant.into(),employee.into(),business_date.into(),employment_type.map(str::to_owned).into(),actor.into()])).await?;
    Ok(id)
}

/// Admit a new-hire import using the same policy and case transaction as interactive creation.
pub async fn create_imported_hire(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    business_date: NaiveDate,
    mut data: super::employee_service::NewEmployee,
    override_reason: &str,
) -> KabiPayResult<kabipay_db_entities::tenant::d0007_employee_core::employee::Model> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("company-account-admin:{tenant}").into()],
    ))
    .await?;
    for resource in ["employee", "payroll", "leave"] {
        super::employee_code_service::require_current_resource_permission(
            tx, tenant, actor, resource, "manage",
        )
        .await?;
    }
    super::employee_code_service::require_current_permission(tx, tenant, actor, "code_override")
        .await?;
    let code = super::employee_code_service::validate_override(
        Some(&data.employee_code),
        Some(override_reason),
        true,
    )?
    .ok_or_else(|| {
        KabiPayError::Validation("a supplied employee code is required for import".into())
    })?;
    super::employee_code_service::lock_allocation(tx, tenant).await?;
    data.employee_code = super::employee_code_service::allocate(tx, tenant, Some(code)).await?;
    let decision = decide(tx, tenant, business_date, data.employment_type.as_deref()).await?;
    let employee_id = Uuid::new_v4();
    let admission_id = record(tx, tenant, employee_id, Actor::Local(actor), &decision).await?;
    data.status = if decision.required {
        "PROBATION"
    } else {
        "ACTIVE"
    }
    .into();
    let created = super::employee_service::create_with_id(tx, tenant, employee_id, data).await?;
    if decision.required {
        super::probation_case::start_admitted(
            tx,
            tenant,
            Some(actor),
            employee_id,
            business_date,
            decision.policy_id,
            admission_id,
        )
        .await?;
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_code_audit(id,tenant_id,employee_id,actor_id,operation,reason,snapshot) VALUES($1,$2,$3,$4,'OVERRIDE',$5,$6)",
        [Uuid::new_v4().into(),tenant.into(),employee_id.into(),actor.into(),override_reason.trim().into(),serde_json::json!({"employeeCode":created.employee_code,"source":"new_hire_import"}).into()])).await?;
    Ok(created)
}

/// Serialize policy selection and configuration before taking resource locks.
pub async fn lock_policy(tx: &DatabaseTransaction, tenant: Uuid) -> KabiPayResult<()> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("probation-policy:{tenant}").into()],
    ))
    .await?;
    Ok(())
}

/// Select and freeze the policy under the same lock used by policy configuration.
pub async fn decide(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    business_date: NaiveDate,
    employment_type: Option<&str>,
) -> KabiPayResult<Decision> {
    lock_policy(tx, tenant).await?;
    let row = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,applicability_mode,employment_types FROM probation_policy_version WHERE tenant_id=$1 AND effective_from<=$2 ORDER BY effective_from DESC,version DESC LIMIT 1 FOR SHARE",
        [tenant.into(),business_date.into()])).await?
        .ok_or_else(|| KabiPayError::Validation("configure probation applicability before creating a new employee".into()))?;
    let mode: String = row.try_get("", "applicability_mode")?;
    let types: Vec<String> = serde_json::from_value(row.try_get("", "employment_types")?)
        .map_err(|_| KabiPayError::Internal("invalid stored probation applicability".into()))?;
    let normalized = match (mode.as_str(), employment_type) {
        ("EMPLOYMENT_TYPES", Some(value)) => {
            Some(super::probation_applicability::normalize_in_db(tx, value).await?)
        }
        _ => None,
    };
    let required = super::probation_applicability::applies(&mode, &types, normalized.as_deref())?;
    Ok(Decision {
        policy_id: row.try_get("", "id")?,
        business_date,
        employment_type: employment_type.map(str::to_owned),
        required,
    })
}
