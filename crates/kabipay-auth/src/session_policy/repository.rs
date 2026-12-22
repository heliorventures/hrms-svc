use super::{PolicyRevision, PolicyUpdate, PolicyValues, PolicyView};
use crate::client_sessions::{
    policy::SessionPolicy,
    repository::{exec, one, policy},
};
use chrono::{DateTime, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use uuid::Uuid;

#[derive(FromQueryResult)]
struct RevisionRow {
    id: Uuid,
    version: i64,
    actor_user_id: Uuid,
    request_id: Uuid,
    reason: String,
    before_policy: serde_json::Value,
    after_policy: serde_json::Value,
    created_at: DateTime<Utc>,
}

#[derive(FromQueryResult)]
struct PolicySource {
    configured: bool,
}

impl RevisionRow {
    fn revision(self) -> KabiPayResult<PolicyRevision> {
        Ok(PolicyRevision {
            id: self.id,
            version: self.version,
            actor_user_id: self.actor_user_id,
            request_id: self.request_id,
            reason: self.reason,
            before_policy: serde_json::from_value(self.before_policy)?,
            after_policy: serde_json::from_value(self.after_policy)?,
            created_at: self.created_at,
        })
    }
}

pub async fn previous_request<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    request: Uuid,
) -> KabiPayResult<Option<PolicyRevision>> {
    one::<RevisionRow, _>(
        db,
        "SELECT * FROM client_session_policy_revision WHERE tenant_id=$1 AND request_id=$2",
        vec![tenant.into(), request.into()],
    )
    .await?
    .map(RevisionRow::revision)
    .transpose()
}

pub async fn view<C: ConnectionTrait>(db: &C, tenant: Uuid) -> KabiPayResult<PolicyView> {
    let effective = policy(db, tenant).await?;
    let source = one::<PolicySource, _>(
        db,
        "SELECT EXISTS(SELECT 1 FROM client_session_policy WHERE tenant_id=$1) AS configured",
        vec![tenant.into()],
    )
    .await?
    .ok_or_else(|| KabiPayError::Internal("policy source read failed".into()))?;
    let rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT * FROM client_session_policy_revision WHERE tenant_id=$1 ORDER BY version DESC LIMIT 20", vec![tenant.into()])).await?;
    let revisions = rows
        .iter()
        .map(|row| RevisionRow::from_query_result(row, "")?.revision())
        .collect::<KabiPayResult<Vec<_>>>()?;
    Ok(PolicyView {
        policy: effective.into(),
        source: if source.configured {
            "TENANT"
        } else {
            "DEFAULT"
        },
        revisions,
        accepted_revision: None,
    })
}

pub fn version_conflict() -> KabiPayError {
    KabiPayError::ConflictRule {
        code: "CLIENT_SESSION_POLICY_VERSION_CONFLICT",
        message: "Session policy changed; reload and review before saving.".into(),
    }
}

pub async fn persist<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    actor: Uuid,
    input: &PolicyUpdate,
    before: SessionPolicy,
) -> KabiPayResult<()> {
    let after = input.next_policy()?;
    let affected = exec(db,"INSERT INTO client_session_policy(tenant_id,version,absolute_ttl_seconds,idle_ttl_seconds,access_ttl_seconds) VALUES($1,$2,$3,$4,$5) ON CONFLICT(tenant_id) DO UPDATE SET version=EXCLUDED.version,absolute_ttl_seconds=EXCLUDED.absolute_ttl_seconds,idle_ttl_seconds=EXCLUDED.idle_ttl_seconds,access_ttl_seconds=EXCLUDED.access_ttl_seconds,updated_at=now() WHERE client_session_policy.version=$6",
        vec![tenant.into(),after.version.into(),after.absolute_ttl_seconds.into(),after.idle_ttl_seconds.into(),after.access_ttl_seconds.into(),input.expected_version.into()]).await?;
    if affected != 1 {
        return Err(version_conflict());
    }
    exec(db,"INSERT INTO client_session_policy_revision(id,tenant_id,version,actor_user_id,request_id,reason,before_policy,after_policy) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        vec![Uuid::new_v4().into(),tenant.into(),after.version.into(),actor.into(),input.request_id.into(),input.reason.clone().into(),serde_json::to_value(PolicyValues::from(before))?.into(),serde_json::to_value(PolicyValues::from(after))?.into()]).await?;
    Ok(())
}
