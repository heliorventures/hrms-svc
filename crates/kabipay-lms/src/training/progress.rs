use super::{
    authority::{self, sql, text, unavailable},
    command,
    inputs::CompleteTrainingStepInput,
    models::CommandResult,
    programme::id,
    registry, repository,
    rules::{self, CompletionAuthority, CompletionKind, DeliveryMode},
};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use uuid::Uuid;

pub async fn complete(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: CompleteTrainingStepInput,
    instructor: bool,
    modules: &(dyn Fn(&str) -> bool + Sync),
) -> KabiPayResult<CommandResult> {
    let payload = serde_json::to_value(&input)?;
    let request = id(&input.request_id)?;
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    if instructor {
        authority.require_manage()?;
    } else {
        authority.require_self()?;
    }
    let operation = if instructor { "VERIFY" } else { "ACKNOWLEDGE" };
    if let Some(result) = command::replay(&tx, tenant, actor, request, operation, &payload).await? {
        return Ok(result);
    }
    let assignment = repository::assignment(&tx, tenant, id(&input.assignment_id)?).await?;
    if !matches!(assignment.status.as_str(), "ASSIGNED" | "COMPLETED") || assignment.revision != i64::from(input.expected_revision)
    {
        return Err(unavailable());
    }
    let subject = repository::employee_user(&tx, tenant, assignment.employee_id).await?;
    let subject_authority = authority::load(&tx, tenant, subject).await?;
    if subject_authority.require_self()? != assignment.employee_id {
        return Err(unavailable());
    }
    let mode = if assignment.mode == "SELF_PACED" {
        DeliveryMode::SelfPaced
    } else {
        DeliveryMode::InstructorLed
    };
    let kind = if instructor {
        CompletionKind::InstructorVerification
    } else {
        CompletionKind::Acknowledgement
    };
    rules::validate_completion(
        mode,
        kind,
        &CompletionAuthority {
            is_self: subject == actor,
            is_facilitator: assignment.facilitator_user_id == Some(actor),
            read_self: authority.permits("learning:read", &["SELF"]),
            manage_all: authority.permits("learning:manage", &["ALL"]),
        },
        input.acknowledged,
    )
    .map_err(|message| KabiPayError::Forbidden(message.into()))?;
    let evidence = text(&input.evidence, 2000)?;
    let step_id = id(&input.step_id)?;
    let step = repository::steps(&tx, tenant, assignment.programme_version_id)
        .await?
        .into_iter()
        .find(|step| step.id == step_id)
        .ok_or_else(unavailable)?;
    if assignment.status == "COMPLETED" && step.required {
        return Err(unavailable());
    }
    let registry = registry::current()?;
    if registry
        .pinned(
            &step.content_snapshot,
            &step.task_id,
            &step.content_version,
            &authority,
            modules,
        )?
        .is_none()
        || registry
            .pinned(
                &step.content_snapshot,
                &step.task_id,
                &step.content_version,
                &subject_authority,
                modules,
            )?
            .is_none()
    {
        return Err(KabiPayError::Forbidden(
            "the pinned material is unavailable or current material permissions are missing".into(),
        ));
    }
    if tx.query_one(sql("SELECT id FROM training_step_progress WHERE tenant_id=$1 AND assignment_id=$2 AND step_id=$3",vec![tenant.into(),assignment.id.into(),step.id.into()])).await?.is_some(){return Err(KabiPayError::Conflict("this assigned step already has immutable completion evidence".into()));}
    let progress = Uuid::new_v4();
    let kind = if instructor {
        "INSTRUCTOR_VERIFIED"
    } else {
        "SELF_ACKNOWLEDGED"
    };
    tx.execute(sql("INSERT INTO training_step_progress(id,tenant_id,assignment_id,programme_version_id,step_id,assignment_revision,kind,actor_user_id,evidence,request_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",vec![progress.into(),tenant.into(),assignment.id.into(),assignment.programme_version_id.into(),step.id.into(),assignment.revision.into(),kind.into(),actor.into(),evidence.as_str().into(),request.into()])).await?;
    let mut accepted_revision = assignment.revision;
    if assignment.status == "ASSIGNED" {
        let complete = tx.query_one(sql("SELECT NOT EXISTS (SELECT 1 FROM training_programme_step s WHERE s.tenant_id=$1 AND s.programme_version_id=$2 AND s.required AND NOT EXISTS (SELECT 1 FROM training_step_progress p WHERE p.tenant_id=s.tenant_id AND p.assignment_id=$3 AND p.step_id=s.id)) AS complete", vec![tenant.into(),assignment.programme_version_id.into(),assignment.id.into()])).await?.ok_or_else(unavailable)?.try_get::<bool>("", "complete")?;
        if complete {
            tx.execute(sql("UPDATE training_assignment SET status='COMPLETED',revision=revision+1,updated_at=now() WHERE tenant_id=$1 AND id=$2 AND status='ASSIGNED'",vec![tenant.into(),assignment.id.into()])).await?;
            let updated = repository::assignment(&tx, tenant, assignment.id).await?;
            repository::event(&tx, tenant, &updated, "COMPLETE", actor, request, &evidence).await?;
            accepted_revision = updated.revision;
        }
    }
    let mut result = CommandResult::new(request);
    result.assignment_ids.push(assignment.id);
    result.progress_id = Some(progress);
    result.accepted_revision = Some(accepted_revision);
    command::record(&tx, tenant, actor, operation, payload, &result).await?;
    tx.commit().await?;
    Ok(result)
}
