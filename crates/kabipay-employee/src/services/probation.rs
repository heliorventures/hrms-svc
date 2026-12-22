//! Audited probation lifecycle; imported confirmation dates remain unverified.
use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, QueryResult, Statement, TransactionTrait,
};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct State {
    pub planned_end: Option<NaiveDate>,
    pub confirmation_date: Option<NaiveDate>,
    pub provenance: String,
    pub classification: String,
    pub revision: i32,
    pub audit_id: Option<Uuid>,
}

fn state(row: &QueryResult, audit_id: Option<Uuid>) -> KabiPayResult<State> {
    Ok(State {
        planned_end: row.try_get("", "probation_end_date")?,
        confirmation_date: row.try_get("", "confirmation_date")?,
        provenance: row.try_get("", "confirmation_provenance")?,
        classification: row.try_get("", "probation_classification")?,
        revision: row.try_get("", "probation_revision")?,
        audit_id,
    })
}

pub async fn read<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    employee: Uuid,
) -> KabiPayResult<State> {
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT probation_end_date, confirmation_date, confirmation_provenance, probation_classification, probation_revision FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted", [tenant.into(), employee.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity: "employee", id: employee.to_string() })?;
    state(&row, None)
}

fn validate(
    action: &str,
    date: NaiveDate,
    joining: NaiveDate,
    today: NaiveDate,
    reason: &str,
) -> KabiPayResult<()> {
    if !matches!(
        action,
        "PLAN" | "CONFIRM" | "REVERSE" | "DISCARD_IMPORTED" | "NO_PROBATION"
    ) {
        return Err(KabiPayError::Validation("invalid probation action".into()));
    }
    if action == "CONFIRM" {
        return Err(KabiPayError::Validation(
            "probation confirmation requires the staged approval workflow".into(),
        ));
    }
    if date < joining {
        return Err(KabiPayError::Validation(
            "date cannot be before joining".into(),
        ));
    }
    if action == "NO_PROBATION" && date != joining {
        return Err(KabiPayError::Validation(
            "no-probation effective date must be the joining date".into(),
        ));
    }
    if matches!(action, "CONFIRM" | "REVERSE" | "DISCARD_IMPORTED") && date > today {
        return Err(KabiPayError::Validation(
            "confirmation, reversal or review cannot be in the future".into(),
        ));
    }
    if reason.trim().is_empty() || reason.chars().count() > 500 {
        return Err(KabiPayError::Validation(
            "reason must contain 1 to 500 characters".into(),
        ));
    }
    Ok(())
}

fn require_revision(actual: i32, expected: i32) -> KabiPayResult<()> {
    if actual != expected {
        return Err(KabiPayError::Conflict(
            "probation record changed; refresh before saving".into(),
        ));
    }
    Ok(())
}

pub async fn change(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    actor: Uuid,
    action: &str,
    date: NaiveDate,
    reason: &str,
    expected_revision: i32,
    today: NaiveDate,
) -> KabiPayResult<State> {
    let txn = db.begin().await?;
    let row = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT status, date_of_joining, probation_end_date, confirmation_date, confirmation_provenance, probation_classification, probation_revision FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE", [tenant.into(), employee.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity: "employee", id: employee.to_string() })?;
    let before = state(&row, None)?;
    require_revision(before.revision, expected_revision)?;
    validate(
        action,
        date,
        row.try_get("", "date_of_joining")?,
        today,
        reason,
    )?;
    if row.try_get::<String>("", "status")? == "ACTIVE"
        && before.classification == "UNKNOWN"
        && matches!(action, "PLAN" | "NO_PROBATION")
    {
        return Err(KabiPayError::Validation(
            "legacy probation classification requires an explicit review".into(),
        ));
    }
    if action == "NO_PROBATION" && before.confirmation_date.is_some() {
        return Err(KabiPayError::Validation("review the recorded confirmation date before classifying this employee as no probation".into()));
    }
    if action == "REVERSE" && before.provenance != "HR_CONFIRMED" {
        return Err(KabiPayError::Validation(
            "only an HR-confirmed record can be reversed".into(),
        ));
    }
    if action == "DISCARD_IMPORTED"
        && (before.provenance != "UNKNOWN" || before.confirmation_date.is_none())
    {
        return Err(KabiPayError::Validation(
            "an unverified confirmation date is required for this review".into(),
        ));
    }
    let next = before
        .revision
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("probation revision exhausted".into()))?;
    let old_date = if matches!(action, "PLAN" | "NO_PROBATION") {
        before.planned_end
    } else if matches!(action, "CONFIRM" | "REVERSE" | "DISCARD_IMPORTED") {
        before.confirmation_date
    } else {
        None
    };
    let sql = match action {
        "PLAN" => "UPDATE employee SET probation_end_date=$3, probation_classification='REQUIRED', probation_revision=$4, updated_at=NOW() WHERE tenant_id=$1 AND id=$2",
        "CONFIRM" => "UPDATE employee SET confirmation_date=$3, confirmation_provenance='HR_CONFIRMED', probation_classification='REQUIRED', probation_revision=$4, updated_at=NOW() WHERE tenant_id=$1 AND id=$2",
        "REVERSE" => "UPDATE employee SET confirmation_date=NULL, confirmation_provenance='UNKNOWN', probation_classification='REQUIRED', probation_revision=$4, updated_at=NOW() WHERE tenant_id=$1 AND id=$2 AND $3::date IS NOT NULL",
        "DISCARD_IMPORTED" => "UPDATE employee SET confirmation_date=NULL, confirmation_provenance='UNKNOWN', probation_revision=$4, updated_at=NOW() WHERE tenant_id=$1 AND id=$2 AND $3::date IS NOT NULL",
        _ => "UPDATE employee SET probation_end_date=NULL, probation_classification='NONE', probation_revision=$4, updated_at=NOW() WHERE tenant_id=$1 AND id=$2 AND date_of_joining=$3",
    };
    txn.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [tenant.into(), employee.into(), date.into(), next.into()],
    ))
    .await?;
    let audit_id = Uuid::new_v4();
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_probation_audit (id,tenant_id,employee_id,revision,action,old_date,new_date,old_provenance,old_classification,reason,actor_user_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        [audit_id.into(), tenant.into(), employee.into(), next.into(), action.into(), old_date.into(), date.into(), before.provenance.into(), before.classification.into(), reason.trim().into(), actor.into()])).await?;
    let result = read(&txn, tenant, employee).await?;
    txn.commit().await?;
    Ok(State {
        audit_id: Some(audit_id),
        ..result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_confirmation_cannot_bypass_staged_approval() {
        let join = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        assert!(validate("CONFIRM", today, join, today, "completed").is_err());
    }

    #[test]
    fn validates_lifecycle_dates_and_reason() {
        let join = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        assert!(validate("CONFIRM", today, join, today, "Completed probation").is_err());
        assert!(validate("CONFIRM", today.succ_opt().unwrap(), join, today, "reason").is_err());
        assert!(validate("PLAN", join.pred_opt().unwrap(), join, today, "reason").is_err());
        assert!(validate("CONFIRM", today, join, today, "  ").is_err());
        assert!(validate("OTHER", today, join, today, "reason").is_err());
        assert!(validate("NO_PROBATION", join, join, today, "documented hire").is_ok());
        assert!(validate("NO_PROBATION", today, join, today, "documented hire").is_err());
        assert!(require_revision(4, 4).is_ok());
        assert!(require_revision(4, 3).is_err());
    }
}
