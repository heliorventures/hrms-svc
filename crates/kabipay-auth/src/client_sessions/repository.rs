//! Parameterized persistence, with all family mutations serialized by its row lock.
use super::policy::{SessionPolicy, SessionWindow};
use chrono::{DateTime, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement, Value};
use uuid::Uuid;

#[derive(Debug, FromQueryResult)]
pub struct Family {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub user_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub absolute_expires_at: DateTime<Utc>,
    pub last_refreshed_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
    pub idle_ttl_seconds: Option<i64>,
    pub access_ttl_seconds: i64,
    pub policy_version: i64,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl Family {
    pub fn window(&self) -> SessionWindow {
        SessionWindow {
            created_at: self.created_at,
            absolute_expires_at: self.absolute_expires_at,
            policy: SessionPolicy {
                version: self.policy_version,
                absolute_ttl_seconds: (self.absolute_expires_at - self.created_at).num_seconds(),
                idle_ttl_seconds: self.idle_ttl_seconds,
                access_ttl_seconds: self.access_ttl_seconds,
            },
        }
    }
}

#[derive(Debug, FromQueryResult)]
pub struct StoredToken {
    pub id: Uuid,
    pub family_id: Uuid,
    pub expires_at: DateTime<Utc>,
    pub consumed_at: Option<DateTime<Utc>>,
    pub replacement_token_id: Option<Uuid>,
}

#[derive(FromQueryResult)]
struct PolicyRow {
    version: i64,
    absolute_ttl_seconds: i64,
    idle_ttl_seconds: Option<i64>,
    access_ttl_seconds: i64,
}

pub async fn one<T: FromQueryResult, C: ConnectionTrait>(
    db: &C,
    sql: &str,
    values: Vec<Value>,
) -> KabiPayResult<Option<T>> {
    db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        values,
    ))
    .await?
    .map(|row| T::from_query_result(&row, "").map_err(Into::into))
    .transpose()
}

pub async fn exec<C: ConnectionTrait>(db: &C, sql: &str, values: Vec<Value>) -> KabiPayResult<u64> {
    Ok(db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            values,
        ))
        .await?
        .rows_affected())
}

pub async fn policy<C: ConnectionTrait>(db: &C, tenant: Uuid) -> KabiPayResult<SessionPolicy> {
    let row = one::<PolicyRow, _>(db, "SELECT version, absolute_ttl_seconds, idle_ttl_seconds, access_ttl_seconds FROM client_session_policy WHERE tenant_id=$1", vec![tenant.into()]).await?;
    row.map(|p| SessionPolicy {
        version: p.version,
        absolute_ttl_seconds: p.absolute_ttl_seconds,
        idle_ttl_seconds: p.idle_ttl_seconds,
        access_ttl_seconds: p.access_ttl_seconds,
    })
    .unwrap_or_default()
    .validate()
}

pub async fn token<C: ConnectionTrait>(
    db: &C,
    hash: &str,
    tenant: Uuid,
) -> KabiPayResult<Option<StoredToken>> {
    one(db, "SELECT t.id,t.family_id,t.expires_at,t.consumed_at,t.replacement_token_id FROM client_session_token t JOIN client_session_family f ON f.id=t.family_id WHERE t.token_hash=$1 AND f.tenant_id=$2", vec![hash.into(), tenant.into()]).await
}

pub async fn family<C: ConnectionTrait>(
    db: &C,
    id: Uuid,
    tenant: Uuid,
    lock: bool,
) -> KabiPayResult<Family> {
    let sql = if lock {
        "SELECT * FROM client_session_family WHERE id=$1 AND tenant_id=$2 FOR UPDATE"
    } else {
        "SELECT * FROM client_session_family WHERE id=$1 AND tenant_id=$2"
    };
    one(db, sql, vec![id.into(), tenant.into()])
        .await?
        .ok_or(KabiPayError::Unauthorised)
}

pub async fn insert_family<C: ConnectionTrait>(db: &C, family: &Family) -> KabiPayResult<()> {
    exec(db, "INSERT INTO client_session_family(id,tenant_id,user_id,created_at,absolute_expires_at,last_refreshed_at,last_activity_at,idle_ttl_seconds,access_ttl_seconds,policy_version) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        vec![family.id.into(), family.tenant_id.into(), family.user_id.into(), family.created_at.into(), family.absolute_expires_at.into(), family.last_refreshed_at.into(), family.last_activity_at.into(), family.idle_ttl_seconds.into(), family.access_ttl_seconds.into(), family.policy_version.into()]).await?;
    Ok(())
}

pub async fn insert_token<C: ConnectionTrait>(
    db: &C,
    id: Uuid,
    family: Uuid,
    hash: &str,
    now: DateTime<Utc>,
    expires: DateTime<Utc>,
) -> KabiPayResult<()> {
    exec(db, "INSERT INTO client_session_token(id,family_id,token_hash,created_at,expires_at) VALUES($1,$2,$3,$4,$5)", vec![id.into(), family.into(), hash.into(), now.into(), expires.into()]).await?;
    Ok(())
}
