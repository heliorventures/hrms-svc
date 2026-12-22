//! Durable probation leave-release consumer; period posting remains in leave.
use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct ReleaseBatch {
    pub processed: u32,
    pub failed: u32,
}

pub(crate) async fn run(
    db: &DatabaseConnection,
    tenant: Uuid,
    today: NaiveDate,
) -> KabiPayResult<ReleaseBatch> {
    let mut result = ReleaseBatch::default();
    for _ in 0..10 {
        let token = Uuid::new_v4();
        let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, r#"
          UPDATE probation_outcome_event e SET claim_token=$2,claim_until=now()+interval '5 minutes',updated_at=now()
          WHERE e.id=(SELECT id FROM probation_outcome_event WHERE tenant_id=$1 AND outcome='CONFIRMED'
            AND release_status='PENDING' AND (claim_until IS NULL OR claim_until<now())
            ORDER BY created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
          RETURNING e.id,e.employee_id,e.case_revision_id,e.confirmation_revision,e.next_year"#,
          vec![tenant.into(),token.into()])).await?;
        let Some(row) = row else {
            break;
        };
        let event: Uuid = row.try_get("", "id")?;
        let employee: Uuid = row.try_get("", "employee_id")?;
        let case_id: Uuid = row.try_get("", "case_revision_id")?;
        let revision: i32 = row.try_get("", "confirmation_revision")?;
        let from_year: Option<i32> = row.try_get("", "next_year")?;
        let valid = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, r#"
          SELECT e.id FROM employee e JOIN probation_case_revision c ON c.tenant_id=e.tenant_id AND c.employee_id=e.id
          WHERE e.tenant_id=$1 AND e.id=$2 AND c.id=$3 AND c.state='CONFIRMED'
           AND e.probation_revision=$4 AND e.confirmation_provenance='HR_CONFIRMED'
           AND e.confirmation_date=c.confirmation_date AND e.date_of_joining=c.joining_date AND NOT e.is_deleted"#,
          vec![tenant.into(),employee.into(),case_id.into(),revision.into()])).await?.is_some();
        if !valid {
            finish(
                db,
                tenant,
                event,
                token,
                "REVIEW_REQUIRED",
                from_year,
                Some("Confirmation changed; review leave release"),
            )
            .await?;
            result.processed += 1;
            continue;
        }
        match kabipay_leave::services::policy_accrual::provision_employee_history(
            db, tenant, employee, today, from_year, 3,
        )
        .await
        {
            Ok(batch) => {
                let review = batch
                    .outcomes
                    .iter()
                    .find_map(|item| item.outcome.review.as_deref());
                let status = if review.is_some() {
                    "REVIEW_REQUIRED"
                } else if batch.next_year.is_some() {
                    "PENDING"
                } else {
                    "COMPLETED"
                };
                let changed = db.execute(Statement::from_sql_and_values(DbBackend::Postgres, r#"
                  UPDATE probation_outcome_event x SET release_status=$4,next_year=$5,release_reason=$6,claim_token=NULL,claim_until=NULL,updated_at=now()
                  WHERE x.tenant_id=$1 AND x.id=$2 AND x.claim_token=$3 AND x.release_status='PENDING'
                   AND EXISTS (SELECT 1 FROM employee e JOIN probation_case_revision c ON c.tenant_id=e.tenant_id AND c.employee_id=e.id
                     WHERE e.tenant_id=x.tenant_id AND e.id=x.employee_id AND c.id=x.case_revision_id AND c.state='CONFIRMED'
                     AND e.probation_revision=x.confirmation_revision AND e.confirmation_provenance='HR_CONFIRMED'
                     AND e.confirmation_date=c.confirmation_date AND e.date_of_joining=c.joining_date AND NOT e.is_deleted)"#,
                  vec![tenant.into(),event.into(),token.into(),status.into(),batch.next_year.into(),review.map(str::to_owned).into()])).await?;
                if changed.rows_affected() == 0 {
                    finish(
                        db,
                        tenant,
                        event,
                        token,
                        "REVIEW_REQUIRED",
                        from_year,
                        Some("Confirmation changed during leave release"),
                    )
                    .await?;
                }
                result.processed += 1;
            }
            Err(error) => {
                tracing::warn!(tenant_id=%tenant,employee_id=%employee,error=%error,"Probation leave release will retry");
                finish(db, tenant, event, token, "PENDING", from_year, None).await?;
                result.failed += 1;
                // Avoid repeatedly claiming the same failing event in one sweep.
                break;
            }
        }
    }
    Ok(result)
}

async fn finish(
    db: &DatabaseConnection,
    tenant: Uuid,
    event: Uuid,
    token: Uuid,
    status: &str,
    next_year: Option<i32>,
    reason: Option<&str>,
) -> KabiPayResult<()> {
    let result = db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE probation_outcome_event SET release_status=$4,next_year=$5,release_reason=$6,claim_token=NULL,claim_until=NULL,updated_at=now() WHERE tenant_id=$1 AND id=$2 AND claim_token=$3 AND release_status='PENDING'",
        vec![tenant.into(),event.into(),token.into(),status.into(),next_year.into(),reason.map(str::to_owned).into()])).await?;
    if result.rows_affected() > 1 {
        return Err(KabiPayError::Internal(
            "invalid probation event update".into(),
        ));
    }
    Ok(())
}
