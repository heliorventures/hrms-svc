//! Explicit review of legacy employees, without asserting a historical confirmation.
use super::probation_authority::require_actor;
use chrono::NaiveDate;
use kabipay_common::{context::ScopeType, KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;

pub struct LegacyPreview {
    pub status: String,
    pub classification: String,
    pub joining_date: NaiveDate,
    pub confirmation_date: Option<NaiveDate>,
    pub provenance: String,
    pub revision: i32,
    pub eligible: bool,
}

pub async fn preview(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    employee: Uuid,
) -> KabiPayResult<LegacyPreview> {
    let tx = db.begin().await?;
    require_actor(&tx, tenant, actor, employee, "probation_waive", scope).await?;
    let row = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT status,probation_classification,date_of_joining,confirmation_date,confirmation_provenance,probation_revision FROM employee WHERE tenant_id=$1 AND id=$2",[tenant.into(),employee.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity:"employee", id:employee.to_string() })?;
    let status: String = row.try_get("", "status")?;
    let classification: String = row.try_get("", "probation_classification")?;
    let value = LegacyPreview {
        eligible: status == "ACTIVE" && classification == "UNKNOWN",
        status,
        classification,
        joining_date: row.try_get("", "date_of_joining")?,
        confirmation_date: row.try_get("", "confirmation_date")?,
        provenance: row.try_get("", "confirmation_provenance")?,
        revision: row.try_get("", "probation_revision")?,
    };
    tx.commit().await?;
    Ok(value)
}

pub async fn exempt(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    scope: ScopeType,
    employee: Uuid,
    expected_revision: i32,
    reason: &str,
) -> KabiPayResult<()> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(KabiPayError::Validation(
            "review reason must contain 1 to 500 characters".into(),
        ));
    }
    let tx = db.begin().await?;
    require_actor(&tx, tenant, actor, employee, "probation_waive", scope).await?;
    let row = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT date_of_joining,confirmation_date,confirmation_provenance,probation_revision FROM employee WHERE tenant_id=$1 AND id=$2 AND status='ACTIVE' AND probation_classification='UNKNOWN' FOR UPDATE",[tenant.into(),employee.into()])).await?
        .ok_or_else(|| KabiPayError::Conflict("employee is no longer eligible for legacy review".into()))?;
    let actual: i32 = row.try_get("", "probation_revision")?;
    if actual != expected_revision {
        return Err(KabiPayError::Conflict(
            "probation record changed; refresh the review".into(),
        ));
    }
    let next = actual
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("probation revision exhausted".into()))?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO probation_legacy_review(id,tenant_id,employee_id,employee_revision,actor_user_id,reason,observed_joining_date,observed_confirmation_date,observed_provenance) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",[Uuid::new_v4().into(),tenant.into(),employee.into(),next.into(),actor.into(),reason.into(),row.try_get::<NaiveDate>("", "date_of_joining")?.into(),row.try_get::<Option<NaiveDate>>("", "confirmation_date")?.into(),row.try_get::<String>("", "confirmation_provenance")?.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE employee SET probation_classification='LEGACY_EXEMPT',probation_revision=$3,updated_at=now() WHERE tenant_id=$1 AND id=$2",[tenant.into(),employee.into(),next.into()])).await?;
    tx.commit().await?;
    Ok(())
}
