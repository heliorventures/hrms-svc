use super::{authority, inputs::TrainingArrangementInput, programme::id};
use chrono::{DateTime, NaiveDate, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

pub struct Arrangement {
    pub due: Option<NaiveDate>,
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    pub facilitator: Option<Uuid>,
}
fn invalid() -> KabiPayError {
    KabiPayError::Validation("use ISO dates, ordered planned times and an independent authorised facilitator for instructor-led training".into())
}
pub async fn validate(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    mode: &str,
    input: &TrainingArrangementInput,
    subject_users: &[Uuid],
) -> KabiPayResult<Arrangement> {
    let due = input
        .due_date
        .as_deref()
        .map(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| invalid()))
        .transpose()?;
    let start = input
        .planned_start_at
        .as_deref()
        .map(|value| {
            DateTime::parse_from_rfc3339(value)
                .map(|time| time.with_timezone(&Utc))
                .map_err(|_| invalid())
        })
        .transpose()?;
    let end = input
        .planned_end_at
        .as_deref()
        .map(|value| {
            DateTime::parse_from_rfc3339(value)
                .map(|time| time.with_timezone(&Utc))
                .map_err(|_| invalid())
        })
        .transpose()?;
    let facilitator = input.facilitator_user_id.as_deref().map(id).transpose()?;
    if end.is_some_and(|end| start.is_none_or(|start| end <= start))
        || (mode == "INSTRUCTOR_LED" && (start.is_none() || facilitator.is_none()))
    {
        return Err(invalid());
    }
    if let Some(user) = facilitator {
        if subject_users.contains(&user) {
            return Err(invalid());
        }
        authority::load(tx, tenant, user).await?.require_manage()?;
    }
    Ok(Arrangement {
        due,
        start,
        end,
        facilitator,
    })
}
