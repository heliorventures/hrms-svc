//! Append-only tenant maker/checker policy versions.
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewPolicy {
    pub revision: i32,
    pub allow_single_operator: bool,
    pub reason: String,
}
pub fn validate_reason(reason: &str) -> KabiPayResult<()> {
    if !(5..=2000).contains(&reason.trim().chars().count()) {
        return Err(KabiPayError::Validation(
            "record a review reason between 5 and 2000 characters".into(),
        ));
    }
    Ok(())
}
pub async fn lock(db: &sea_orm::DatabaseTransaction, tenant: Uuid) -> KabiPayResult<()> {
    db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("payroll-review-policy:{tenant}").into()],
    ))
    .await?;
    Ok(())
}
pub async fn load(db: &impl ConnectionTrait, tenant: Uuid) -> KabiPayResult<ReviewPolicy> {
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT revision,allow_single_operator,reason FROM payroll_review_policy WHERE tenant_id=$1 ORDER BY revision DESC LIMIT 1", [tenant.into()])).await?;
    row.map(|r| {
        Ok(ReviewPolicy {
            revision: r.try_get("", "revision")?,
            allow_single_operator: r.try_get("", "allow_single_operator")?,
            reason: r.try_get("", "reason")?,
        })
    })
    .unwrap_or_else(|| {
        Ok(ReviewPolicy {
            revision: 0,
            allow_single_operator: false,
            reason: "default distinct maker and checker".into(),
        })
    })
}
pub async fn save(
    db: &DatabaseConnection,
    tenant: Uuid,
    claims: &kabipay_common::context::ClientClaims,
    expected: i32,
    allow: bool,
    reason: &str,
) -> KabiPayResult<ReviewPolicy> {
    super::payroll_approval::require_claims(claims, tenant, super::payroll_approval::CONFIGURE)?;
    validate_reason(reason)?;
    let tx = db.begin().await?;
    kabipay_payables::lock_current_identity(&tx,tenant,claims.sub).await?;
    super::loan_recovery::lock(&tx, tenant).await?;
    lock(&tx, tenant).await?;
    super::payroll_approval::require_current(
        &tx,
        tenant,
        claims.sub,
        super::payroll_approval::CONFIGURE,
    )
    .await?;
    let current = load(&tx, tenant).await?;
    if current.revision != expected {
        return Err(KabiPayError::Conflict(
            "payroll review policy changed; reload before saving".into(),
        ));
    }
    let revision = expected.checked_add(1).ok_or_else(|| {
        KabiPayError::Validation("payroll review policy revision limit reached".into())
    })?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO payroll_review_policy(tenant_id,revision,allow_single_operator,reason,updated_by) VALUES($1,$2,$3,$4,$5)",
        [tenant.into(), revision.into(), allow.into(), reason.trim().into(), claims.sub.into()])).await?;
    tx.commit().await?;
    Ok(ReviewPolicy {
        revision,
        allow_single_operator: allow,
        reason: reason.trim().into(),
    })
}
