//! Transactional creation of a frozen probation case and workflow instance.
use super::{
    probation_authority::require_actor, probation_notifications, probation_policy::eligibility_date,
};
use chrono::{Days, NaiveDate};
use kabipay_common::{context::ScopeType, KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use uuid::Uuid;

pub struct StartedCase {
    pub id: Uuid,
    pub revision: i32,
    pub state: String,
    pub eligible_from: NaiveDate,
}

pub async fn start(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    employee: Uuid,
    expected_employee_revision: i32,
    today: NaiveDate,
) -> KabiPayResult<StartedCase> {
    let tx = db.begin().await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT pg_advisory_xact_lock(hashtextextended($1,0))", [format!("company-account-admin:{tenant}").into()])).await?;
    let result = start_in_transaction(
        &tx,
        tenant,
        actor,
        scope,
        employee,
        expected_employee_revision,
        today,
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

/// Supersedes an open revision and routes a fresh one atomically under its frozen policy.
pub async fn reroute(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    case_id: Uuid,
    expected_revision: i32,
    reason: &str,
    today: NaiveDate,
) -> KabiPayResult<StartedCase> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(KabiPayError::Validation(
            "routing reason must contain 1 to 500 characters".into(),
        ));
    }
    let tx = db.begin().await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT pg_advisory_xact_lock(hashtextextended($1,0))", [format!("company-account-admin:{tenant}").into()])).await?;
    let subject = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT employee_id FROM probation_case_revision WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), case_id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::NotFound {
            entity: "probation case",
            id: case_id.to_string(),
        })?
        .try_get::<Uuid>("", "employee_id")?;
    require_actor(&tx, tenant, actor, subject, "probation_manage", scope).await?;
    let row = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT c.revision,c.policy_id,c.admission_id,c.workflow_instance_id,e.probation_revision FROM probation_case_revision c JOIN employee e ON e.tenant_id=c.tenant_id AND e.id=c.employee_id WHERE c.tenant_id=$1 AND c.id=$2 AND c.state IN ('HOD_REVIEW','HR_REVIEW','BLOCKED') FOR UPDATE OF c",[tenant.into(),case_id.into()])).await?
        .ok_or_else(|| KabiPayError::Conflict("case is no longer open for rerouting".into()))?;
    if row.try_get::<i32>("", "revision")? != expected_revision {
        return Err(KabiPayError::Conflict(
            "probation case changed; refresh before rerouting".into(),
        ));
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE probation_case_revision SET state='SUPERSEDED',routing_actor_user_id=$3,routing_reason=$4 WHERE tenant_id=$1 AND id=$2",[tenant.into(),case_id.into(),actor.into(),reason.into()])).await?;
    if let Some(instance) = row.try_get::<Option<Uuid>>("", "workflow_instance_id")? {
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE workflow_instance SET status='CANCELLED',current_step_id=NULL,completed_at=now(),updated_at=now() WHERE tenant_id=$1 AND id=$2 AND status='IN_PROGRESS'",[tenant.into(),instance.into()])).await?;
    }
    let result = open_case(
        &tx,
        tenant,
        Some(actor),
        subject,
        row.try_get("", "probation_revision")?,
        today,
        Some(row.try_get("", "policy_id")?),
        row.try_get("", "admission_id")?,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn cancel(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    case_id: Uuid,
    expected_revision: i32,
    reason: &str,
) -> KabiPayResult<()> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(KabiPayError::Validation(
            "cancellation reason must contain 1 to 500 characters".into(),
        ));
    }
    let tx = db.begin().await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT pg_advisory_xact_lock(hashtextextended($1,0))", [format!("company-account-admin:{tenant}").into()])).await?;
    let subject = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT employee_id FROM probation_case_revision WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), case_id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::NotFound {
            entity: "probation case",
            id: case_id.to_string(),
        })?
        .try_get::<Uuid>("", "employee_id")?;
    require_actor(&tx, tenant, actor, subject, "probation_manage", scope).await?;
    let case=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT revision,workflow_instance_id FROM probation_case_revision WHERE tenant_id=$1 AND id=$2 AND state IN ('HOD_REVIEW','HR_REVIEW','BLOCKED') FOR UPDATE",[tenant.into(),case_id.into()])).await?
        .ok_or_else(|| KabiPayError::Conflict("case is no longer open for cancellation".into()))?;
    if case.try_get::<i32>("", "revision")? != expected_revision {
        return Err(KabiPayError::Conflict(
            "probation case changed; refresh before cancellation".into(),
        ));
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE probation_case_revision SET state='CANCELLED',routing_actor_user_id=$3,routing_reason=$4 WHERE tenant_id=$1 AND id=$2",[tenant.into(),case_id.into(),actor.into(),reason.into()])).await?;
    if let Some(instance) = case.try_get::<Option<Uuid>>("", "workflow_instance_id")? {
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE workflow_instance SET status='CANCELLED',current_step_id=NULL,completed_at=now(),updated_at=now() WHERE tenant_id=$1 AND id=$2 AND status='IN_PROGRESS'",[tenant.into(),instance.into()])).await?;
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO probation_outcome_event(id,tenant_id,employee_id,case_revision_id,outcome,release_status) VALUES($1,$2,$3,$4,'CANCELLED','NOT_REQUIRED')",[Uuid::new_v4().into(),tenant.into(),subject.into(),case_id.into()])).await?;
    probation_notifications::outcome(&tx, tenant, case_id, subject, "CANCELLED").await?;
    tx.commit().await?;
    Ok(())
}

async fn start_in_transaction(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    employee: Uuid,
    expected_employee_revision: i32,
    today: NaiveDate,
    frozen_policy: Option<Uuid>,
) -> KabiPayResult<StartedCase> {
    require_actor(tx, tenant, actor, employee, "probation_manage", scope).await?;
    let admission = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,policy_id,result FROM probation_admission WHERE tenant_id=$1 AND employee_id=$2", [tenant.into(),employee.into()])).await?;
    let admission_id = admission.as_ref().map(|row| row.try_get::<Uuid>("", "id")).transpose()?;
    let admitted_policy = match admission.as_ref() {
        Some(row) if row.try_get::<String>("", "result")? == "REQUIRED" => Some(row.try_get::<Uuid>("", "policy_id")?),
        _ => None,
    };
    open_case(tx, tenant, Some(actor), employee, expected_employee_revision, today, frozen_policy.or(admitted_policy), admission_id).await
}

/// Opens the case for a previously authorized, transaction-bound new-hire admission.
pub(crate) async fn start_admitted(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    local_actor: Option<Uuid>,
    employee: Uuid,
    today: NaiveDate,
    policy_id: Uuid,
    admission_id: Uuid,
) -> KabiPayResult<StartedCase> {
    open_case(tx, tenant, local_actor, employee, 0, today, Some(policy_id), Some(admission_id)).await
}

pub(crate) async fn open_case(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Option<Uuid>,
    employee: Uuid,
    expected_employee_revision: i32,
    today: NaiveDate,
    frozen_policy: Option<Uuid>,
    admission_id: Option<Uuid>,
) -> KabiPayResult<StartedCase> {
    let subject = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT date_of_joining,status,probation_revision,confirmation_date,confirmation_provenance,probation_classification,probation_end_date FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE", [tenant.into(),employee.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity:"employee", id:employee.to_string() })?;
    if subject.try_get::<i32>("", "probation_revision")? != expected_employee_revision {
        return Err(KabiPayError::Conflict(
            "probation record changed; refresh before starting".into(),
        ));
    }
    if subject.try_get::<String>("", "status")? != "PROBATION"
        || subject
            .try_get::<Option<NaiveDate>>("", "confirmation_date")?
            .is_some()
    {
        return Err(KabiPayError::Validation(
            "an unconfirmed employee on probation is required".into(),
        ));
    }
    let policy = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,duration_months,topology,workflow_id FROM probation_policy_version WHERE tenant_id=$1 AND effective_from<=$2 AND ($3::uuid IS NULL OR id=$3) ORDER BY effective_from DESC,version DESC LIMIT 1 FOR SHARE", [tenant.into(),today.into(),frozen_policy.into()])).await?
        .ok_or_else(|| KabiPayError::Validation("an effective probation policy is required".into()))?;
    let workflow: Uuid = policy.try_get("", "workflow_id")?;
    let active = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id FROM workflow WHERE tenant_id=$1 AND id=$2 AND entity_type='PROBATION_CONFIRMATION' AND is_active FOR SHARE", [tenant.into(),workflow.into()])).await?;
    if active.is_none() {
        return Err(KabiPayError::Validation(
            "the configured probation workflow is unavailable".into(),
        ));
    }
    let steps = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,approver_permission,approver_type,can_skip FROM workflow_step WHERE tenant_id=$1 AND workflow_id=$2 ORDER BY sequence_order FOR SHARE", [tenant.into(),workflow.into()])).await?;
    let topology: String = policy.try_get("", "topology")?;
    let required: &[&str] = if topology == "HOD_HR" {
        &["employee:probation_hod", "employee:probation_hr"]
    } else if topology == "HR_ONLY" {
        &["employee:probation_hr"]
    } else {
        return Err(KabiPayError::Validation(
            "invalid probation topology".into(),
        ));
    };
    if steps.len() != required.len() {
        return Err(KabiPayError::Validation(
            "probation workflow topology changed".into(),
        ));
    }
    for (step, permission) in steps.iter().zip(required) {
        if step
            .try_get::<Option<String>>("", "approver_permission")?
            .as_deref()
            != Some(*permission)
            || step
                .try_get::<Option<String>>("", "approver_type")?
                .as_deref()
                != Some("PERMISSION")
            || step.try_get::<bool>("", "can_skip")?
        {
            return Err(KabiPayError::Validation(
                "probation workflow stages are invalid".into(),
            ));
        }
    }
    let joining: NaiveDate = subject.try_get("", "date_of_joining")?;
    let baseline_eligible = eligibility_date(
        joining,
        policy.try_get::<i32>("", "duration_months")? as u32,
    )?;
    let existing_end: Option<NaiveDate> = subject.try_get("", "probation_end_date")?;
    let eligible_from = match existing_end {
        Some(end) => baseline_eligible.max(
            end.checked_add_days(Days::new(1))
                .ok_or_else(|| KabiPayError::Validation("invalid planned probation end".into()))?,
        ),
        None => baseline_eligible,
    };
    let planned_end = eligible_from
        .checked_sub_days(Days::new(1))
        .ok_or_else(|| KabiPayError::Validation("invalid probation end date".into()))?;
    let hod = if topology == "HOD_HR" {
        tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres, r#"
      SELECT h.id AS employee_id,u.id AS user_id FROM employee e JOIN department d ON d.tenant_id=e.tenant_id AND d.id=e.department_id AND NOT d.is_deleted
      JOIN employee h ON h.tenant_id=e.tenant_id AND h.id=d.head_employee_id AND NOT h.is_deleted AND h.status IN ('ACTIVE','PROBATION','ON_LEAVE')
      JOIN "user" u ON u.tenant_id=h.tenant_id AND u.id=h.user_id AND u.is_active AND NOT u.is_deleted
      WHERE e.tenant_id=$1 AND e.id=$2 AND h.id<>e.id FOR SHARE OF d,h,u"#, [tenant.into(),employee.into()])).await?
    } else {
        None
    };
    let (hod_employee, hod_user) = match hod {
        Some(row) => (
            Some(row.try_get::<Uuid>("", "employee_id")?),
            Some(row.try_get::<Uuid>("", "user_id")?),
        ),
        None => (None, None),
    };
    let mut hod_scope = None;
    if let Some(user) = hod_user.filter(|user| Some(*user) != actor) {
        let grants = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres, r#"
          SELECT ps.scope_type FROM "user" u JOIN user_role ur ON ur.user_id=u.id
          JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted
          JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id
          JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action
          WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted AND p.resource='employee' AND p.action='probation_hod'
          FOR SHARE OF u,ur,r,rp,p,ps"#, [tenant.into(),user.into()])).await?;
        let mut scopes = Vec::new();
        for grant in grants {
            if let Some(scope) = ScopeType::parse_loose(&grant.try_get::<String>("", "scope_type")?)
            {
                scopes.push(scope);
            }
        }
        scopes.sort_by_key(|scope| std::cmp::Reverse(scope.rank()));
        for candidate in scopes {
            match require_actor(tx, tenant, user, employee, "probation_hod", candidate).await {
                Ok(()) => {
                    hod_scope = Some(candidate.to_wire().to_owned());
                    break;
                }
                Err(KabiPayError::Forbidden(_)) => continue,
                Err(error) => return Err(error),
            }
        }
    }
    let mut state = if topology == "HOD_HR" && hod_scope.is_none() {
        "BLOCKED"
    } else if topology == "HOD_HR" {
        "HOD_REVIEW"
    } else {
        "HR_REVIEW"
    };
    let previous = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT COALESCE(MAX(revision),0) AS revision FROM probation_case_revision WHERE tenant_id=$1 AND employee_id=$2", [tenant.into(),employee.into()])).await?
        .ok_or_else(|| KabiPayError::Internal("probation revision unavailable".into()))?.try_get::<i32>("", "revision")?;
    let revision = previous
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("probation case revision exhausted".into()))?;
    let case_id = Uuid::new_v4();
    let instance = Uuid::new_v4();
    let first: Uuid = steps[0].try_get("", "id")?;
    let next = expected_employee_revision
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("probation revision exhausted".into()))?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE employee SET probation_end_date=$3,probation_classification='REQUIRED',probation_revision=$4,updated_at=now() WHERE tenant_id=$1 AND id=$2",[tenant.into(),employee.into(),planned_end.into(),next.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO workflow_instance(id,tenant_id,workflow_id,entity_type,entity_id,status,current_step_id,created_at,updated_at) VALUES($1,$2,$3,'PROBATION_CONFIRMATION',$4,'IN_PROGRESS',$5,now(),now())", [instance.into(),tenant.into(),workflow.into(),case_id.into(),first.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,hod_employee_id,hod_user_id,hod_scope,workflow_instance_id,state,created_by,admission_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",
        [case_id.into(),tenant.into(),employee.into(),revision.into(),policy.try_get::<Uuid>("", "id")?.into(),topology.into(),joining.into(),baseline_eligible.into(),eligible_from.into(),hod_employee.into(),hod_user.into(),hod_scope.into(),instance.into(),state.into(),actor.into(),admission_id.into()])).await?;
    match state {
        "HOD_REVIEW" => {
            probation_notifications::hod_task(
                tx,
                tenant,
                case_id,
                hod_user
                    .ok_or_else(|| KabiPayError::Internal("HOD routing identity missing".into()))?,
            )
            .await?
        }
        "HR_REVIEW" => {
            if probation_notifications::hr_tasks(
                tx,
                tenant,
                case_id,
                employee,
                actor,
                None,
                None,
            )
            .await?
                == 0
            {
                tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE probation_case_revision SET state='BLOCKED' WHERE tenant_id=$1 AND id=$2",[tenant.into(),case_id.into()])).await?;
                state = "BLOCKED";
                probation_notifications::routing_tasks(tx, tenant, case_id, employee).await?;
            }
        }
        _ => probation_notifications::routing_tasks(tx, tenant, case_id, employee).await?,
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_probation_audit(id,tenant_id,employee_id,revision,action,old_date,new_date,old_provenance,old_classification,reason,actor_user_id) VALUES($1,$2,$3,$4,'PLAN',$5,$6,$7,$8,'Probation case started',$9)",
       [Uuid::new_v4().into(),tenant.into(),employee.into(),next.into(),subject.try_get::<Option<NaiveDate>>("", "probation_end_date")?.into(),planned_end.into(),subject.try_get::<String>("", "confirmation_provenance")?.into(),subject.try_get::<String>("", "probation_classification")?.into(),actor.into()])).await?;
    Ok(StartedCase {
        id: case_id,
        revision,
        state: state.into(),
        eligible_from,
    })
}
