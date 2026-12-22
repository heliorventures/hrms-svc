//! Staged probation decisions. Callers authenticate and pass the exact claim scope.
use super::{probation_authority::{current_delegation, require_actor}, probation_notifications};
use chrono::{Days, NaiveDate};
use kabipay_common::{context::ScopeType, KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use uuid::Uuid;

fn statement(sql: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}
fn required_text(value: &str) -> KabiPayResult<&str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 2000 {
        return Err(KabiPayError::Validation(
            "decision details must contain 1 to 2000 characters".into(),
        ));
    }
    Ok(value)
}

/// Records a human review before returning a parked release to the worker.
pub async fn retry_release(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    case_id: Uuid,
    revision: i32,
    reason: &str,
) -> KabiPayResult<()> {
    let reason = required_text(reason)?;
    if reason.chars().count() > 500 {
        return Err(KabiPayError::Validation(
            "review reason must contain at most 500 characters".into(),
        ));
    }
    let tx = db.begin().await?;
    let row = tx
        .query_one(statement(
            "SELECT employee_id FROM probation_case_revision WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), case_id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::NotFound {
            entity: "probation case",
            id: case_id.to_string(),
        })?;
    let subject: Uuid = row.try_get("", "employee_id")?;
    require_actor(&tx, tenant, actor, subject, "probation_hr", scope).await?;
    let event = tx.query_one(statement(r#"SELECT o.id,o.confirmation_revision,o.release_reason,o.next_year,c.revision
        FROM probation_outcome_event o JOIN probation_case_revision c ON c.tenant_id=o.tenant_id AND c.id=o.case_revision_id
        JOIN employee e ON e.tenant_id=c.tenant_id AND e.id=c.employee_id
        WHERE o.tenant_id=$1 AND o.case_revision_id=$2 AND o.outcome='CONFIRMED' AND o.release_status='REVIEW_REQUIRED'
        AND c.state='CONFIRMED' AND e.status='ACTIVE' AND e.probation_revision=o.confirmation_revision
        AND e.confirmation_provenance='HR_CONFIRMED' AND e.confirmation_date=c.confirmation_date
        FOR UPDATE OF o,c"#,vec![tenant.into(),case_id.into()])).await?
        .ok_or_else(|| KabiPayError::Conflict("release is not awaiting review or confirmation changed".into()))?;
    if event.try_get::<i32>("", "revision")? != revision {
        return Err(KabiPayError::Conflict(
            "probation case changed; refresh before review".into(),
        ));
    }
    let event_id: Uuid = event.try_get("", "id")?;
    tx.execute(statement("INSERT INTO probation_release_review_action(id,tenant_id,case_revision_id,actor_user_id,reason,observed_reason,observed_next_year,confirmation_revision) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",vec![Uuid::new_v4().into(),tenant.into(),case_id.into(),actor.into(),reason.into(),event.try_get::<Option<String>>("", "release_reason")?.into(),event.try_get::<Option<i32>>("", "next_year")?.into(),event.try_get::<i32>("", "confirmation_revision")?.into()])).await?;
    tx.execute(statement("UPDATE probation_outcome_event SET release_status='PENDING',release_reason=NULL,claim_token=NULL,claim_until=NULL,updated_at=now() WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),event_id.into()])).await?;
    tx.commit().await?;
    Ok(())
}
async fn lock_case(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    case_id: Uuid,
    actor: Uuid,
    scope: ScopeType,
    permission: &str,
    expected_revision: i32,
    step: Uuid,
) -> KabiPayResult<sea_orm::QueryResult> {
    let subject = tx
        .query_one(statement(
            "SELECT employee_id FROM probation_case_revision WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), case_id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::NotFound {
            entity: "probation case",
            id: case_id.to_string(),
        })?
        .try_get::<Uuid>("", "employee_id")?;
    require_actor(tx, tenant, actor, subject, permission, scope).await?;
    let row = tx.query_one(statement(r#"SELECT c.*,e.department_id,e.date_of_joining AS current_joining,e.status AS employee_status,
        e.probation_revision,e.confirmation_date AS old_confirmation_date,e.confirmation_provenance,e.probation_classification FROM probation_case_revision c
        JOIN employee e ON e.tenant_id=c.tenant_id AND e.id=c.employee_id
        WHERE c.tenant_id=$1 AND c.id=$2 FOR UPDATE OF c"#, vec![tenant.into(),case_id.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity: "probation case", id: case_id.to_string() })?;
    if row.try_get::<i32>("", "revision")? != expected_revision {
        return Err(KabiPayError::Conflict(
            "probation case changed; refresh before deciding".into(),
        ));
    }
    if row.try_get::<Option<Uuid>>("", "created_by")? == Some(actor) {
        return Err(KabiPayError::Forbidden(
            "the requester cannot decide their own probation case".into(),
        ));
    }
    let instance: Option<Uuid> = row.try_get("", "workflow_instance_id")?;
    let instance = instance
        .ok_or_else(|| KabiPayError::Validation("probation workflow is not configured".into()))?;
    let workflow = tx
        .query_one(statement(
            r#"SELECT s.approver_permission FROM workflow_instance w JOIN workflow_step s
       ON s.tenant_id=w.tenant_id AND s.id=w.current_step_id AND s.workflow_id=w.workflow_id
       WHERE w.tenant_id=$1 AND w.id=$2 AND w.entity_type='PROBATION_CONFIRMATION'
       AND w.entity_id=$3 AND w.status='IN_PROGRESS' AND s.id=$4 FOR UPDATE OF w,s"#,
            vec![tenant.into(), instance.into(), case_id.into(), step.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Conflict("probation workflow step changed".into()))?;
    let expected_permission = format!("employee:{permission}");
    if workflow
        .try_get::<Option<String>>("", "approver_permission")?
        .as_deref()
        != Some(expected_permission.as_str())
    {
        return Err(KabiPayError::Forbidden(
            "workflow step permission does not match probation stage".into(),
        ));
    }
    Ok(row)
}

pub async fn delegate_hod(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    case_id: Uuid,
    revision: i32,
    step: Uuid,
    delegate: Uuid,
    delegate_scope: ScopeType,
    valid_from: NaiveDate,
    valid_through: NaiveDate,
    reason: &str,
    today: NaiveDate,
) -> KabiPayResult<()> {
    let reason = required_text(reason)?;
    if reason.chars().count() > 500
        || valid_from < today
        || valid_through < valid_from
        || (valid_through - valid_from).num_days() > 90
    {
        return Err(KabiPayError::Validation(
            "delegation requires a reason and a current or future interval of at most 90 days"
                .into(),
        ));
    }
    let tx = db.begin().await?;
    let case = lock_case(
        &tx,
        tenant,
        case_id,
        actor,
        scope,
        "probation_hod",
        revision,
        step,
    )
    .await?;
    if case.try_get::<String>("", "state")? != "HOD_REVIEW"
        || case.try_get::<Option<Uuid>>("", "hod_user_id")? != Some(actor)
        || case.try_get::<Option<String>>("", "hod_scope")?.as_deref() != Some(scope.to_wire())
        || delegate == actor
        || case.try_get::<Option<Uuid>>("", "created_by")? == Some(delegate)
    {
        return Err(KabiPayError::Forbidden(
            "only the assigned HOD may delegate to an eligible reviewer".into(),
        ));
    }
    let subject: Uuid = case.try_get("", "employee_id")?;
    require_actor(
        &tx,
        tenant,
        delegate,
        subject,
        "probation_hod",
        delegate_scope,
    )
    .await?;
    let assignment=tx.query_one(statement(r#"SELECT d.id FROM employee e JOIN department d ON d.tenant_id=e.tenant_id AND d.id=e.department_id AND NOT d.is_deleted JOIN employee h ON h.tenant_id=e.tenant_id AND h.id=d.head_employee_id AND NOT h.is_deleted AND h.status IN ('ACTIVE','PROBATION','ON_LEAVE') JOIN "user" u ON u.tenant_id=h.tenant_id AND u.id=h.user_id AND u.is_active AND NOT u.is_deleted WHERE e.tenant_id=$1 AND e.id=$2 AND h.id=$3 AND u.id=$4 FOR SHARE OF d,h,u"#,vec![tenant.into(),subject.into(),case.try_get::<Uuid>("", "hod_employee_id")?.into(),actor.into()])).await?;
    if assignment.is_none() {
        return Err(KabiPayError::Conflict(
            "HOD assignment changed; reroute the case".into(),
        ));
    }
    tx.execute(statement("INSERT INTO probation_hod_delegation(id,tenant_id,case_revision_id,delegator_user_id,delegate_user_id,delegate_scope,valid_from,valid_through,reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",vec![Uuid::new_v4().into(),tenant.into(),case_id.into(),actor.into(),delegate.into(),delegate_scope.to_wire().into(),valid_from.into(),valid_through.into(),reason.into()])).await?;
    probation_notifications::hod_task(&tx, tenant, case_id, delegate).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn assess(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    case_id: Uuid,
    revision: i32,
    step: Uuid,
    assessment: &str,
    recommendation: &str,
    reason: &str,
    today: NaiveDate,
) -> KabiPayResult<()> {
    let assessment = required_text(assessment)?;
    let reason = required_text(reason)?;
    if !matches!(recommendation, "CONFIRM" | "REJECT" | "EXTEND") {
        return Err(KabiPayError::Validation(
            "invalid HOD recommendation".into(),
        ));
    }
    let tx = db.begin().await?;
    let assigned_hod: Option<Uuid> = tx.query_one(statement("SELECT hod_user_id FROM probation_case_revision WHERE tenant_id=$1 AND id=$2", vec![tenant.into(),case_id.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity: "probation case", id: case_id.to_string() })?
        .try_get("", "hod_user_id")?;
    let delegated = if assigned_hod == Some(actor) {
        None
    } else {
        Some(current_delegation(&tx, tenant, case_id, actor, today).await?
            .ok_or_else(|| KabiPayError::Forbidden("current HOD delegation is required".into()))?)
    };
    let effective_scope = delegated.as_ref().map_or(scope, |(_, delegated_scope, _)| *delegated_scope);
    let case = lock_case(
        &tx,
        tenant,
        case_id,
        actor,
        effective_scope,
        "probation_hod",
        revision,
        step,
    )
    .await?;
    if case.try_get::<String>("", "state")? != "HOD_REVIEW" {
        return Err(KabiPayError::Forbidden(
            "the current HOD must assess this case".into(),
        ));
    }
    let hod: Uuid = case.try_get("", "hod_user_id")?;
    let saved_scope = case
        .try_get::<Option<String>>("", "hod_scope")?
        .and_then(|s| ScopeType::parse_loose(&s))
        .ok_or_else(|| KabiPayError::Validation("HOD scope is missing".into()))?;
    let delegation: Option<Uuid> = if actor == hod {
        if saved_scope != scope {
            return Err(KabiPayError::Conflict(
                "HOD scope changed; a new case revision is required".into(),
            ));
        }
        None
    } else {
        require_actor(
            &tx,
            tenant,
            hod,
            case.try_get("", "employee_id")?,
            "probation_hod",
            saved_scope,
        )
        .await?;
        let (id, delegated_scope, delegator) = delegated.ok_or_else(|| KabiPayError::Forbidden("current HOD delegation is required".into()))?;
        if delegator != hod || delegated_scope != effective_scope {
            return Err(KabiPayError::Conflict("HOD delegation changed; refresh the case".into()));
        }
        Some(id)
    };
    let subject: Uuid = case.try_get("", "employee_id")?;
    let assignment = tx.query_one(statement(r#"SELECT d.id FROM employee e JOIN department d ON d.tenant_id=e.tenant_id AND d.id=e.department_id AND NOT d.is_deleted
       JOIN employee h ON h.tenant_id=e.tenant_id AND h.id=d.head_employee_id AND NOT h.is_deleted AND h.status IN ('ACTIVE','PROBATION','ON_LEAVE')
       JOIN "user" u ON u.tenant_id=h.tenant_id AND u.id=h.user_id AND u.is_active AND NOT u.is_deleted
       WHERE e.tenant_id=$1 AND e.id=$2 AND h.id=$3 AND u.id=$4 FOR SHARE OF d,h,u"#,
       vec![tenant.into(),subject.into(),case.try_get::<Option<Uuid>>("", "hod_employee_id")?.into(),hod.into()])).await?;
    if assignment.is_none() {
        return Err(KabiPayError::Conflict(
            "HOD assignment changed; reroute the case".into(),
        ));
    }
    let instance: Uuid = case.try_get("", "workflow_instance_id")?;
    let next_row = tx.query_one(statement(r#"SELECT n.id,n.approver_permission FROM workflow_step current JOIN workflow_step n ON n.tenant_id=current.tenant_id AND n.workflow_id=current.workflow_id AND n.sequence_order>current.sequence_order
       WHERE current.tenant_id=$1 AND current.id=$2 ORDER BY n.sequence_order LIMIT 1 FOR SHARE OF n"#,
       vec![tenant.into(),step.into()])).await?.ok_or_else(|| KabiPayError::Validation("HR workflow stage is unavailable".into()))?;
    if next_row
        .try_get::<Option<String>>("", "approver_permission")?
        .as_deref()
        != Some("employee:probation_hr")
    {
        return Err(KabiPayError::Validation(
            "the next workflow stage must be HR".into(),
        ));
    }
    let next: Uuid = next_row.try_get("", "id")?;
    tx.execute(statement("INSERT INTO workflow_action(id,tenant_id,instance_id,workflow_step_id,performed_by,action,remarks,acted_at,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'APPROVE',$6,now(),now(),now())",
        vec![Uuid::new_v4().into(),tenant.into(),instance.into(),step.into(),actor.into(),reason.into()])).await?;
    tx.execute(statement("UPDATE workflow_instance SET current_step_id=$3,updated_at=now() WHERE tenant_id=$1 AND id=$2", vec![tenant.into(),instance.into(),next.into()])).await?;
    let recipients = probation_notifications::hr_tasks(
        &tx,
        tenant,
        case_id,
        subject,
        case.try_get::<Option<Uuid>>("", "created_by")?,
        Some(actor),
        Some(hod),
    )
    .await?;
    let state = if recipients == 0 {
        "BLOCKED"
    } else {
        "HR_REVIEW"
    };
    tx.execute(statement("UPDATE probation_case_revision SET state=$3,assessment=$4,recommendation=$5,hod_actor_user_id=$6,hod_decided_at=now(),hod_delegation_id=$7,hod_decision_scope=$8 WHERE tenant_id=$1 AND id=$2",
        vec![tenant.into(),case_id.into(),state.into(),assessment.into(),recommendation.into(),actor.into(),delegation.into(),effective_scope.to_wire().into()])).await?;
    if recipients == 0 {
        probation_notifications::routing_tasks(&tx, tenant, case_id, subject).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn decide(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    case_id: Uuid,
    revision: i32,
    step: Uuid,
    outcome: &str,
    effective_date: Option<NaiveDate>,
    reason: &str,
    today: NaiveDate,
) -> KabiPayResult<()> {
    let reason = required_text(reason)?;
    if reason.chars().count() > 500 {
        return Err(KabiPayError::Validation(
            "decision reason must contain at most 500 characters".into(),
        ));
    }
    if !matches!(outcome, "CONFIRM" | "REJECT" | "EXTEND") {
        return Err(KabiPayError::Validation(
            "invalid HR probation outcome".into(),
        ));
    }
    let tx = db.begin().await?;
    let case = lock_case(
        &tx,
        tenant,
        case_id,
        actor,
        scope,
        "probation_hr",
        revision,
        step,
    )
    .await?;
    if case.try_get::<String>("", "state")? != "HR_REVIEW" {
        return Err(KabiPayError::Conflict(
            "probation case is not awaiting HR review".into(),
        ));
    }
    if case.try_get::<Option<Uuid>>("", "hod_actor_user_id")? == Some(actor)
        || case.try_get::<Option<Uuid>>("", "hod_user_id")? == Some(actor)
    {
        return Err(KabiPayError::Forbidden(
            "HOD and HR decisions require different people".into(),
        ));
    }
    if case.try_get::<String>("", "topology")? == "HOD_HR"
        && (case
            .try_get::<Option<Uuid>>("", "hod_actor_user_id")?
            .is_none()
            || case.try_get::<Option<String>>("", "assessment")?.is_none())
    {
        return Err(KabiPayError::Validation(
            "HOD assessment is required before HR review".into(),
        ));
    }
    if case.try_get::<String>("", "topology")? == "HOD_HR" {
        let hod_user: Uuid = case.try_get("", "hod_user_id")?;
        let saved_scope = case
            .try_get::<Option<String>>("", "hod_scope")?
            .and_then(|s| ScopeType::parse_loose(&s))
            .ok_or_else(|| KabiPayError::Validation("HOD approval scope is missing".into()))?;
        require_actor(
            &tx,
            tenant,
            hod_user,
            case.try_get::<Uuid>("", "employee_id")?,
            "probation_hod",
            saved_scope,
        )
        .await?;
        if let Some(delegation) = case.try_get::<Option<Uuid>>("", "hod_delegation_id")? {
            let delegate: Uuid = case.try_get("", "hod_actor_user_id")?;
            let delegate_scope = case
                .try_get::<Option<String>>("", "hod_decision_scope")?
                .and_then(|s| ScopeType::parse_loose(&s))
                .ok_or_else(|| KabiPayError::Validation("delegate scope is missing".into()))?;
            require_actor(
                &tx,
                tenant,
                delegate,
                case.try_get("", "employee_id")?,
                "probation_hod",
                delegate_scope,
            )
            .await?;
            if tx.query_one(statement("SELECT id FROM probation_hod_delegation WHERE tenant_id=$1 AND id=$2 AND case_revision_id=$3 AND delegator_user_id=$4 AND delegate_user_id=$5 AND delegate_scope=$6 AND valid_from<=$7 AND valid_through>=$7 FOR SHARE",vec![tenant.into(),delegation.into(),case_id.into(),hod_user.into(),delegate.into(),delegate_scope.to_wire().into(),today.into()])).await?.is_none() {
                return Err(KabiPayError::Conflict("HOD delegation expired or changed; a new assessment is required".into()));
            }
        }
        let current_hod = tx.query_one(statement(r#"SELECT d.id FROM employee e JOIN department d ON d.tenant_id=e.tenant_id AND d.id=e.department_id AND NOT d.is_deleted
            JOIN employee h ON h.tenant_id=e.tenant_id AND h.id=d.head_employee_id AND NOT h.is_deleted AND h.status IN ('ACTIVE','PROBATION','ON_LEAVE')
            JOIN "user" u ON u.tenant_id=h.tenant_id AND u.id=h.user_id AND u.is_active AND NOT u.is_deleted
            WHERE e.tenant_id=$1 AND e.id=$2 AND h.id=$3 AND u.id=$4 FOR SHARE OF d,h,u"#,
            vec![tenant.into(),case.try_get::<Uuid>("", "employee_id")?.into(),case.try_get::<Option<Uuid>>("", "hod_employee_id")?.into(),case.try_get::<Option<Uuid>>("", "hod_user_id")?.into()])).await?;
        if current_hod.is_none() {
            return Err(KabiPayError::Conflict(
                "HOD assignment changed; a new assessment is required".into(),
            ));
        }
    }
    if case.try_get::<NaiveDate>("", "joining_date")?
        != case.try_get::<NaiveDate>("", "current_joining")?
    {
        return Err(KabiPayError::Conflict(
            "joining date changed; create a new case revision".into(),
        ));
    }
    let instance: Uuid = case.try_get("", "workflow_instance_id")?;
    if tx.query_one(statement(r#"SELECT n.id FROM workflow_step current JOIN workflow_step n ON n.tenant_id=current.tenant_id AND n.workflow_id=current.workflow_id AND n.sequence_order>current.sequence_order
        WHERE current.tenant_id=$1 AND current.id=$2 LIMIT 1"#, vec![tenant.into(),step.into()])).await?.is_some() {
        return Err(KabiPayError::Validation("HR must be the final workflow stage".into()));
    }
    if outcome == "CONFIRM" {
        let date = effective_date
            .ok_or_else(|| KabiPayError::Validation("confirmation date is required".into()))?;
        if date < case.try_get::<NaiveDate>("", "eligible_from")? || date > today {
            return Err(KabiPayError::Validation(
                "confirmation date must be within the eligible period".into(),
            ));
        }
        if case.try_get::<String>("", "employee_status")? != "PROBATION" {
            return Err(KabiPayError::Conflict(
                "employee is no longer on probation".into(),
            ));
        }
    } else if outcome == "EXTEND" {
        let date = effective_date
            .ok_or_else(|| KabiPayError::Validation("new eligibility date is required".into()))?;
        if date <= case.try_get::<NaiveDate>("", "eligible_from")? {
            return Err(KabiPayError::Validation(
                "extension must move eligibility later".into(),
            ));
        }
        if case.try_get::<String>("", "employee_status")? != "PROBATION" {
            return Err(KabiPayError::Conflict(
                "employee is no longer on probation".into(),
            ));
        }
        extend(&tx, tenant, actor, case_id, step, &case, date, reason).await?;
        tx.commit().await?;
        return Ok(());
    } else if effective_date.is_some() {
        return Err(KabiPayError::Validation(
            "rejection cannot include a confirmation date".into(),
        ));
    }
    let state = if outcome == "CONFIRM" {
        "CONFIRMED"
    } else {
        "REJECTED"
    };
    let subject: Uuid = case.try_get("", "employee_id")?;
    let old_revision: i32 = case.try_get("", "probation_revision")?;
    let next_revision = old_revision
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("probation revision exhausted".into()))?;
    tx.execute(statement("INSERT INTO workflow_action(id,tenant_id,instance_id,workflow_step_id,performed_by,action,remarks,acted_at,created_at,updated_at) VALUES($1,$2,$3,$4,$5,$6,$7,now(),now(),now())",
        vec![Uuid::new_v4().into(),tenant.into(),instance.into(),step.into(),actor.into(),if outcome=="CONFIRM" { "APPROVE" } else { "REJECT" }.into(),reason.into()])).await?;
    tx.execute(statement("UPDATE workflow_instance SET status=$3,current_step_id=NULL,completed_at=now(),updated_at=now() WHERE tenant_id=$1 AND id=$2",
        vec![tenant.into(),instance.into(),if outcome=="CONFIRM" { "COMPLETED" } else { "REJECTED" }.into()])).await?;
    tx.execute(statement("UPDATE probation_case_revision SET state=$3,confirmation_date=$4,hr_actor_user_id=$5,decided_at=now(),decision_reason=$6 WHERE tenant_id=$1 AND id=$2",
        vec![tenant.into(),case_id.into(),state.into(),effective_date.into(),actor.into(),reason.into()])).await?;
    tx.execute(statement("INSERT INTO probation_outcome_event(id,tenant_id,employee_id,case_revision_id,outcome,release_status,confirmation_revision) VALUES($1,$2,$3,$4,$5,$6,$7)",
        vec![Uuid::new_v4().into(),tenant.into(),subject.into(),case_id.into(),state.into(),if outcome=="CONFIRM" { "PENDING" } else { "NOT_REQUIRED" }.into(),(if outcome=="CONFIRM" {Some(next_revision)} else {None}).into()])).await?;
    if let Some(date) = effective_date {
        tx.execute(statement("UPDATE employee SET status='ACTIVE',confirmation_date=$3,confirmation_provenance='HR_CONFIRMED',probation_classification='REQUIRED',probation_revision=$4,updated_at=now() WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(),subject.into(),date.into(),next_revision.into()])).await?;
        tx.execute(statement("INSERT INTO employee_probation_audit(id,tenant_id,employee_id,revision,action,old_date,new_date,old_provenance,old_classification,reason,actor_user_id) VALUES($1,$2,$3,$4,'CONFIRM',$5,$6,$7,$8,$9,$10)",
            vec![Uuid::new_v4().into(),tenant.into(),subject.into(),next_revision.into(),case.try_get::<Option<NaiveDate>>("", "old_confirmation_date")?.into(),date.into(),case.try_get::<String>("", "confirmation_provenance")?.into(),case.try_get::<String>("", "probation_classification")?.into(),reason.into(),actor.into()])).await?;
    }
    probation_notifications::outcome(&tx, tenant, case_id, subject, state).await?;
    tx.commit().await?;
    Ok(())
}

async fn extend(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    case_id: Uuid,
    step: Uuid,
    case: &sea_orm::QueryResult,
    date: NaiveDate,
    reason: &str,
) -> KabiPayResult<()> {
    let end = date
        .checked_sub_days(Days::new(1))
        .ok_or_else(|| KabiPayError::Validation("invalid extension date".into()))?;
    let subject: Uuid = case.try_get("", "employee_id")?;
    let instance: Uuid = case.try_get("", "workflow_instance_id")?;
    let workflow = tx
        .query_one(statement(
            "SELECT workflow_id FROM workflow_instance WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), instance.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Conflict("workflow disappeared".into()))?
        .try_get::<Uuid>("", "workflow_id")?;
    let topology: String = case.try_get("", "topology")?;
    let steps = tx.query_all(statement("SELECT id,approver_permission,approver_type,can_skip FROM workflow_step WHERE tenant_id=$1 AND workflow_id=$2 ORDER BY sequence_order FOR SHARE", vec![tenant.into(),workflow.into()])).await?;
    let expected: &[&str] = if topology == "HOD_HR" {
        &["employee:probation_hod", "employee:probation_hr"]
    } else {
        &["employee:probation_hr"]
    };
    if steps.len() != expected.len()
        || steps.iter().zip(expected).any(|(s, p)| {
            s.try_get::<Option<String>>("", "approver_permission")
                .ok()
                .flatten()
                .as_deref()
                != Some(*p)
                || s.try_get::<Option<String>>("", "approver_type")
                    .ok()
                    .flatten()
                    .as_deref()
                    != Some("PERMISSION")
                || s.try_get::<bool>("", "can_skip").ok() != Some(false)
        })
    {
        return Err(KabiPayError::Conflict(
            "probation workflow topology changed".into(),
        ));
    }
    let next_revision = case
        .try_get::<i32>("", "revision")?
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("case revision exhausted".into()))?;
    let employee_revision = case
        .try_get::<i32>("", "probation_revision")?
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("probation revision exhausted".into()))?;
    let new_case = Uuid::new_v4();
    let new_instance = Uuid::new_v4();
    tx.execute(statement("INSERT INTO workflow_action(id,tenant_id,instance_id,workflow_step_id,performed_by,action,remarks,acted_at,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'APPROVE',$6,now(),now(),now())",vec![Uuid::new_v4().into(),tenant.into(),instance.into(),step.into(),actor.into(),reason.into()])).await?;
    tx.execute(statement("UPDATE workflow_instance SET status='COMPLETED',current_step_id=NULL,completed_at=now(),updated_at=now() WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),instance.into()])).await?;
    tx.execute(statement("UPDATE probation_case_revision SET state='EXTENDED',hr_actor_user_id=$3,decided_at=now(),decision_reason=$4 WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),case_id.into(),actor.into(),reason.into()])).await?;
    tx.execute(statement("INSERT INTO probation_outcome_event(id,tenant_id,employee_id,case_revision_id,outcome,release_status) VALUES($1,$2,$3,$4,'EXTENDED','NOT_REQUIRED')",vec![Uuid::new_v4().into(),tenant.into(),subject.into(),case_id.into()])).await?;
    tx.execute(statement("UPDATE employee SET probation_end_date=$3,probation_revision=$4,updated_at=now() WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),subject.into(),end.into(),employee_revision.into()])).await?;
    tx.execute(statement("INSERT INTO employee_probation_audit(id,tenant_id,employee_id,revision,action,old_date,new_date,old_provenance,old_classification,reason,actor_user_id) VALUES($1,$2,$3,$4,'PLAN',$5,$6,$7,$8,$9,$10)",vec![Uuid::new_v4().into(),tenant.into(),subject.into(),employee_revision.into(),case.try_get::<NaiveDate>("", "eligible_from")?.checked_sub_days(Days::new(1)).into(),end.into(),case.try_get::<String>("", "confirmation_provenance")?.into(),case.try_get::<String>("", "probation_classification")?.into(),reason.into(),actor.into()])).await?;
    tx.execute(statement("INSERT INTO workflow_instance(id,tenant_id,workflow_id,entity_type,entity_id,status,current_step_id,created_at,updated_at) VALUES($1,$2,$3,'PROBATION_CONFIRMATION',$4,'IN_PROGRESS',$5,now(),now())",vec![new_instance.into(),tenant.into(),workflow.into(),new_case.into(),steps[0].try_get::<Uuid>("", "id")?.into()])).await?;
    let mut state = if topology == "HOD_HR" {
        "HOD_REVIEW"
    } else {
        "HR_REVIEW"
    };
    tx.execute(statement("INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,hod_employee_id,hod_user_id,hod_scope,workflow_instance_id,state,created_by,admission_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",vec![new_case.into(),tenant.into(),subject.into(),next_revision.into(),case.try_get::<Uuid>("", "policy_id")?.into(),topology.into(),case.try_get::<NaiveDate>("", "joining_date")?.into(),case.try_get::<NaiveDate>("", "baseline_eligible_from")?.into(),date.into(),case.try_get::<Option<Uuid>>("", "hod_employee_id")?.into(),case.try_get::<Option<Uuid>>("", "hod_user_id")?.into(),case.try_get::<Option<String>>("", "hod_scope")?.into(),new_instance.into(),state.into(),actor.into(),case.try_get::<Option<Uuid>>("", "admission_id")?.into()])).await?;
    if state == "HOD_REVIEW" {
        probation_notifications::hod_task(tx, tenant, new_case, case.try_get("", "hod_user_id")?)
            .await?;
    } else if probation_notifications::hr_tasks(
        tx,
        tenant,
        new_case,
        subject,
        Some(actor),
        None,
        None,
    )
    .await?
        == 0
    {
        tx.execute(statement(
            "UPDATE probation_case_revision SET state='BLOCKED' WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), new_case.into()],
        ))
        .await?;
        state = "BLOCKED";
    }
    if state == "BLOCKED" {
        probation_notifications::routing_tasks(tx, tenant, new_case, subject).await?;
    }
    probation_notifications::outcome(tx, tenant, case_id, subject, "EXTENDED").await?;
    Ok(())
}
