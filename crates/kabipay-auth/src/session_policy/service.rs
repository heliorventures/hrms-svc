use super::{
    authority::authorized_transaction, repository, PolicyUpdate, PolicyValues, PolicyView,
};
use crate::client_sessions::repository::policy;
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::DatabaseConnection;
use uuid::Uuid;

pub async fn read_policy(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
) -> KabiPayResult<PolicyView> {
    let tx = authorized_transaction(db, tenant, actor).await?;
    let result = repository::view(&tx, tenant).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn update_policy(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: PolicyUpdate,
) -> KabiPayResult<PolicyView> {
    let input = input.validated()?;
    let tx = authorized_transaction(db, tenant, actor).await?;
    let accepted = if let Some(previous) =
        repository::previous_request(&tx, tenant, input.request_id).await?
    {
        if previous.actor_user_id != actor
            || previous.reason != input.reason
            || previous.before_policy.version != input.expected_version
            || previous.after_policy != PolicyValues::from(input.next_policy()?)
        {
            return Err(KabiPayError::ConflictRule {
                code: "CLIENT_SESSION_POLICY_REQUEST_CONFLICT",
                message: "Request ID was already used for a different session policy change."
                    .into(),
            });
        }
        previous
    } else {
        let before = policy(&tx, tenant).await?;
        if before.version != input.expected_version {
            return Err(repository::version_conflict());
        }
        repository::persist(&tx, tenant, actor, &input, before).await?;
        repository::previous_request(&tx, tenant, input.request_id)
            .await?
            .ok_or_else(|| {
                KabiPayError::Internal("session policy revision missing after insert".into())
            })?
    };
    // Retried writes return the current readback and their immutable revision, without
    // reapplying an old version or creating another audit event.
    let mut result = repository::view(&tx, tenant).await?;
    result.accepted_revision = Some(accepted);
    tx.commit().await?;
    Ok(result)
}
