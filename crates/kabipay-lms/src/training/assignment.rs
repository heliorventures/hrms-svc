use super::{
    arrangement,
    authority::{self, sql, text, unavailable},
    command,
    inputs::{
        ArrangeTrainingAssignmentInput, AssignTrainingProgrammeInput, CancelTrainingAssignmentInput,
    },
    models::CommandResult,
    programme::id,
    repository, rules,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use uuid::Uuid;

pub async fn assign(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: AssignTrainingProgrammeInput,
) -> KabiPayResult<CommandResult> {
    let payload = serde_json::to_value(&input)?;
    let request = id(&input.request_id)?;
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    authority.require_manage()?;
    if let Some(result) = command::replay(&tx, tenant, actor, request, "ASSIGN", &payload).await? {
        return Ok(result);
    }
    let reason = text(&input.reason, 2000)?;
    let mut employees = input
        .employee_ids
        .iter()
        .map(|value| id(value))
        .collect::<KabiPayResult<Vec<_>>>()?;
    rules::validate_selection(&employees)
        .map_err(|reason| KabiPayError::Validation(reason.into()))?;
    employees.sort_unstable();
    let programme = repository::programme(&tx, tenant, id(&input.programme_version_id)?).await?;
    let mut users = Vec::with_capacity(employees.len());
    for employee in &employees {
        users.push(repository::employee_user(&tx, tenant, *employee).await?);
    }
    let arrangement =
        arrangement::validate(&tx, tenant, &programme.mode, &input.arrangement, &users).await?;
    let mut result = CommandResult::new(request);
    for employee in employees {
        if tx.query_one(sql("SELECT id FROM training_assignment WHERE tenant_id=$1 AND employee_id=$2 AND programme_version_id=$3 AND status='ASSIGNED'",vec![tenant.into(),employee.into(),programme.id.into()])).await?.is_some(){return Err(KabiPayError::Conflict("a selected employee already has this programme version assigned".into()));}
        let assignment = Uuid::new_v4();
        tx.execute(sql("INSERT INTO training_assignment(id,tenant_id,employee_id,programme_version_id,mode,due_date,planned_start_at,planned_end_at,facilitator_user_id,assigned_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",vec![assignment.into(),tenant.into(),employee.into(),programme.id.into(),programme.mode.clone().into(),arrangement.due.into(),arrangement.start.into(),arrangement.end.into(),arrangement.facilitator.into(),actor.into()])).await?;
        repository::event(
            &tx,
            tenant,
            &repository::assignment(&tx, tenant, assignment).await?,
            "ASSIGN",
            actor,
            request,
            &reason,
        )
        .await?;
        result.assignment_ids.push(assignment);
    }
    command::record(&tx, tenant, actor, "ASSIGN", payload, &result).await?;
    tx.commit().await?;
    Ok(result)
}
pub async fn arrange(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: ArrangeTrainingAssignmentInput,
) -> KabiPayResult<CommandResult> {
    let payload = serde_json::to_value(&input)?;
    let request = id(&input.request_id)?;
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    authority.require_manage()?;
    if let Some(result) = command::replay(&tx, tenant, actor, request, "ARRANGE", &payload).await? {
        return Ok(result);
    }
    let reason = text(&input.reason, 2000)?;
    let assignment = repository::assignment(&tx, tenant, id(&input.assignment_id)?).await?;
    if assignment.status != "ASSIGNED" || assignment.revision != i64::from(input.expected_revision)
    {
        return Err(unavailable());
    }
    let user = repository::employee_user(&tx, tenant, assignment.employee_id).await?;
    let arrangement =
        arrangement::validate(&tx, tenant, &assignment.mode, &input.arrangement, &[user]).await?;
    tx.execute(sql("UPDATE training_assignment SET due_date=$3,planned_start_at=$4,planned_end_at=$5,facilitator_user_id=$6,revision=revision+1,updated_at=now() WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),assignment.id.into(),arrangement.due.into(),arrangement.start.into(),arrangement.end.into(),arrangement.facilitator.into()])).await?;
    let updated = repository::assignment(&tx, tenant, assignment.id).await?;
    repository::event(&tx, tenant, &updated, "ARRANGE", actor, request, &reason).await?;
    let mut result = CommandResult::new(request);
    result.assignment_ids.push(assignment.id);
    result.accepted_revision = Some(updated.revision);
    command::record(&tx, tenant, actor, "ARRANGE", payload, &result).await?;
    tx.commit().await?;
    Ok(result)
}
pub async fn cancel(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: CancelTrainingAssignmentInput,
) -> KabiPayResult<CommandResult> {
    let payload = serde_json::to_value(&input)?;
    let request = id(&input.request_id)?;
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    authority.require_manage()?;
    if let Some(result) = command::replay(&tx, tenant, actor, request, "CANCEL", &payload).await? {
        return Ok(result);
    }
    let reason = text(&input.reason, 2000)?;
    let assignment = repository::assignment(&tx, tenant, id(&input.assignment_id)?).await?;
    if assignment.status != "ASSIGNED" || assignment.revision != i64::from(input.expected_revision)
    {
        return Err(unavailable());
    }
    tx.execute(sql("UPDATE training_assignment SET status='CANCELLED',revision=revision+1,updated_at=now() WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),assignment.id.into()])).await?;
    let updated = repository::assignment(&tx, tenant, assignment.id).await?;
    repository::event(&tx, tenant, &updated, "CANCEL", actor, request, &reason).await?;
    let mut result = CommandResult::new(request);
    result.assignment_ids.push(assignment.id);
    result.accepted_revision = Some(updated.revision);
    command::record(&tx, tenant, actor, "CANCEL", payload, &result).await?;
    tx.commit().await?;
    Ok(result)
}
