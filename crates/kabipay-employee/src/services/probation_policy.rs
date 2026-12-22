//! Calendar-month probation eligibility for versioned company policies.
use chrono::{Months, NaiveDate};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;

#[derive(Debug)]
pub struct Policy {
    pub id: Uuid,
    pub version: i32,
    pub duration_months: i32,
    pub topology: String,
    pub workflow_id: Option<Uuid>,
    pub applicability_mode: String,
    pub employment_types: Vec<String>,
    pub effective_from: NaiveDate,
}

pub fn eligibility_date(joining: NaiveDate, months: u32) -> KabiPayResult<NaiveDate> {
    if !matches!(months, 3 | 6) {
        return Err(KabiPayError::Validation(
            "probation duration must be three or six months".into(),
        ));
    }
    joining
        .checked_add_months(Months::new(months))
        .ok_or_else(|| {
            KabiPayError::Validation(
                "probation eligibility date is outside the supported calendar".into(),
            )
        })
}

pub async fn current<C: ConnectionTrait>(db: &C, tenant: Uuid) -> KabiPayResult<Option<Policy>> {
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,version,duration_months,topology,workflow_id,effective_from,applicability_mode,employment_types FROM probation_policy_version WHERE tenant_id=$1 ORDER BY version DESC LIMIT 1",
        [tenant.into()])).await?;
    row.map(|row| {
        Ok(Policy {
            id: row.try_get("", "id")?,
            version: row.try_get("", "version")?,
            duration_months: row.try_get("", "duration_months")?,
            topology: row.try_get("", "topology")?,
            workflow_id: row.try_get("", "workflow_id")?,
            applicability_mode: row.try_get("", "applicability_mode")?,
            employment_types: serde_json::from_value(row.try_get("", "employment_types")?).map_err(|_| KabiPayError::Internal("invalid stored probation applicability".into()))?,
            effective_from: row.try_get("", "effective_from")?,
        })
    })
    .transpose()
}

pub async fn configure(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    expected: i32,
    duration_months: i32,
    topology: &str,
    workflow_id: Option<Uuid>,
    applicability_mode: &str,
    employment_types: &[String],
    effective_from: NaiveDate,
    reason: &str,
) -> KabiPayResult<Policy> {
    if (applicability_mode == "NO_NEW_HIRES") != workflow_id.is_none() {
        return Err(KabiPayError::Validation("probation workflow is required only for applicable hires".into()));
    }
    if !matches!(duration_months, 3 | 6)
        || !matches!(topology, "HOD_HR" | "HR_ONLY")
        || reason.trim().is_empty()
        || reason.chars().count() > 500
    {
        return Err(KabiPayError::Validation(
            "invalid probation policy duration or topology".into(),
        ));
    }
    let tx = db.begin().await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("company-account-admin:{tenant}").into()])).await?;
    super::probation_admission::lock_policy(&tx, tenant).await?;
    let mut normalized_types = Vec::with_capacity(employment_types.len());
    for value in employment_types {
        normalized_types.push(super::probation_applicability::normalize_in_db(&tx, value).await?);
    }
    let employment_types = super::probation_applicability::normalize_rule(applicability_mode, &normalized_types)?;
    let authorised = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres, r#"
        SELECT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id
        JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted
        JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id
        JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action
        WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted
          AND p.resource='employee' AND p.action='probation_manage' AND ps.scope_type='ALL'
        LIMIT 1 FOR SHARE OF u,ur,r,rp,p,ps"#, [tenant.into(),actor.into()])).await?;
    if authorised.is_none() {
        return Err(KabiPayError::Forbidden(
            "current probation policy authority is required".into(),
        ));
    }
    if let Some(workflow_id) = workflow_id {
    let workflow = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id FROM workflow WHERE tenant_id=$1 AND id=$2 AND entity_type='PROBATION_CONFIRMATION' AND is_active FOR SHARE", [tenant.into(),workflow_id.into()])).await?;
    if workflow.is_none() {
        return Err(KabiPayError::Validation(
            "an active probation workflow is required".into(),
        ));
    }
    let steps = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT approver_permission,approver_type,can_skip FROM workflow_step WHERE tenant_id=$1 AND workflow_id=$2 ORDER BY sequence_order FOR SHARE", [tenant.into(),workflow_id.into()])).await?;
    let expected_permissions: &[&str] = if topology == "HOD_HR" {
        &["employee:probation_hod", "employee:probation_hr"]
    } else {
        &["employee:probation_hr"]
    };
    if steps.len() != expected_permissions.len() {
        return Err(KabiPayError::Validation(
            "workflow stages do not match probation topology".into(),
        ));
    }
    for (step, expected_permission) in steps.iter().zip(expected_permissions) {
        if step
            .try_get::<Option<String>>("", "approver_permission")?
            .as_deref()
            != Some(*expected_permission)
            || step
                .try_get::<Option<String>>("", "approver_type")?
                .as_deref()
                != Some("PERMISSION")
            || step.try_get::<bool>("", "can_skip")?
        {
            return Err(KabiPayError::Validation(
                "probation workflow requires non-skippable HOD and HR permission stages".into(),
            ));
        }
    }
    }
    let previous = current(&tx, tenant).await?;
    if previous.as_ref().map_or(0, |p| p.version) != expected {
        return Err(KabiPayError::Conflict(
            "probation policy changed; refresh before saving".into(),
        ));
    }
    if previous
        .as_ref()
        .is_some_and(|p| effective_from < p.effective_from)
    {
        return Err(KabiPayError::Validation(
            "policy effective date cannot precede the latest version".into(),
        ));
    }
    let version = expected
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("probation policy version exhausted".into()))?;
    let id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO probation_policy_version(id,tenant_id,version,duration_months,topology,workflow_id,effective_from,reason,created_by,applicability_mode,employment_types) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        [id.into(), tenant.into(), version.into(), duration_months.into(), topology.into(), workflow_id.into(), effective_from.into(), reason.trim().into(), actor.into(), applicability_mode.into(), serde_json::json!(employment_types).into()])).await?;
    tx.commit().await?;
    Ok(Policy {
        id,
        version,
        duration_months,
        topology: topology.into(),
        workflow_id,
        applicability_mode: applicability_mode.into(),
        employment_types,
        effective_from,
    })
}
