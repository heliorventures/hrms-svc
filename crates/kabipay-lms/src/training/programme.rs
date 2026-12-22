use super::{
    authority::{self, sql, text, unavailable},
    command,
    inputs::PublishTrainingProgrammeInput,
    models::CommandResult,
    registry,
};
use kabipay_common::{master_code::master_code_candidate, KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use std::collections::HashSet;
use uuid::Uuid;

pub fn id(value: &str) -> KabiPayResult<Uuid> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or_else(|| KabiPayError::Validation("a valid non-empty UUID is required".into()))
}
pub async fn publish(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: PublishTrainingProgrammeInput,
) -> KabiPayResult<CommandResult> {
    let payload = serde_json::to_value(&input)?;
    let request = id(&input.request_id)?;
    let (tx, authority) = authority::transaction(db, tenant, actor).await?;
    authority.require_manage()?;
    if let Some(result) = command::replay(&tx, tenant, actor, request, "PUBLISH", &payload).await? {
        return Ok(result);
    }
    let title = text(&input.title, 255)?;
    let reason = text(&input.reason, 2000)?;
    if !matches!(input.mode.as_str(), "SELF_PACED" | "INSTRUCTOR_LED")
        || input.steps.is_empty()
        || input.steps.len() > 50
        || !input.steps.iter().any(|step| step.required)
    {
        return Err(KabiPayError::Validation(
            "select a valid delivery mode and 1 to 50 steps including a required step".into(),
        ));
    }
    let mut selected = HashSet::new();
    let snapshots = input
        .steps
        .iter()
        .map(|step| {
            if !selected.insert((&step.task_id, &step.content_version)) {
                return Err(KabiPayError::Validation(
                    "programme steps must be unique".into(),
                ));
            }
            registry::current()?.snapshot(&step.task_id, &step.content_version)
        })
        .collect::<KabiPayResult<Vec<_>>>()?;
    let programme = if let Some(value) = &input.programme_id {
        let programme = id(value)?;
        let changed = tx.execute(sql("UPDATE training_programme SET revision=revision+1 WHERE tenant_id=$1 AND id=$2 AND revision=$3", vec![tenant.into(), programme.into(), i64::from(input.expected_version).into()])).await?;
        if changed.rows_affected() != 1 {
            return Err(unavailable());
        }
        programme
    } else {
        if input.expected_version != 0 {
            return Err(unavailable());
        }
        let programme = Uuid::new_v4();
        let mut ordinal = 1;
        let code = loop {
            let code = master_code_candidate(&title, ordinal, 50)?;
            if tx
                .query_one(sql(
                    "SELECT id FROM training_programme WHERE tenant_id=$1 AND code=$2",
                    vec![tenant.into(), code.clone().into()],
                ))
                .await?
                .is_none()
            {
                break code;
            }
            ordinal += 1;
            if ordinal > 10000 {
                return Err(KabiPayError::Conflict(
                    "programme code allocation exhausted".into(),
                ));
            }
        };
        tx.execute(sql("INSERT INTO training_programme(id,tenant_id,code,revision,created_by) VALUES($1,$2,$3,1,$4)", vec![programme.into(), tenant.into(), code.into(), actor.into()])).await?;
        programme
    };
    let version = Uuid::new_v4();
    let revision = i64::from(input.expected_version) + 1;
    tx.execute(sql("INSERT INTO training_programme_version(id,tenant_id,programme_id,version,title,mode,published_by,reason,request_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)", vec![version.into(),tenant.into(),programme.into(),revision.into(),title.into(),input.mode.into(),actor.into(),reason.into(),request.into()])).await?;
    for (index, (step, snapshot)) in input.steps.iter().zip(snapshots).enumerate() {
        tx.execute(sql("INSERT INTO training_programme_step(id,tenant_id,programme_version_id,ordinal,task_id,content_version,required,content_snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", vec![Uuid::new_v4().into(),tenant.into(),version.into(),(index as i32+1).into(),step.task_id.clone().into(),step.content_version.clone().into(),step.required.into(),snapshot.into()])).await?;
    }
    let mut result = CommandResult::new(request);
    result.programme_id = Some(programme);
    result.programme_version_id = Some(version);
    result.accepted_revision = Some(revision);
    command::record(&tx, tenant, actor, "PUBLISH", payload, &result).await?;
    tx.commit().await?;
    Ok(result)
}
