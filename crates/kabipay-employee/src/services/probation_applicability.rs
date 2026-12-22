//! Validation and evaluation of versioned probation applicability rules.
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use std::collections::BTreeSet;

const MAX_TYPES: usize = 100;
const MAX_TYPE_CHARS: usize = 100;

fn invalid(message: &'static str) -> KabiPayError {
    KabiPayError::Validation(message.into())
}

pub fn normalize_type(value: &str) -> KabiPayResult<String> {
    let normalized = value.to_owned();
    if normalized.is_empty()
        || normalized.chars().count() > MAX_TYPE_CHARS
        || normalized.chars().any(char::is_control)
    {
        return Err(invalid("invalid probation employment type"));
    }
    Ok(normalized)
}

/// Use the same tenant-database collation and built-in functions as the storage guard.
pub async fn normalize_in_db<C: ConnectionTrait>(db: &C, value: &str) -> KabiPayResult<String> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT upper(btrim($1::text)) AS value",
            [value.into()],
        ))
        .await?
        .ok_or_else(|| invalid("probation type normalization unavailable"))?;
    normalize_type(&row.try_get::<String>("", "value")?)
}

/// Normalize and deduplicate exact names before storing a policy version.
pub fn normalize_rule(mode: &str, values: &[String]) -> KabiPayResult<Vec<String>> {
    let normalized = values
        .iter()
        .map(|value| normalize_type(value))
        .collect::<KabiPayResult<BTreeSet<_>>>()?;
    if normalized.len() > MAX_TYPES {
        return Err(invalid(
            "at most 100 probation employment types are allowed",
        ));
    }
    match mode {
        "ALL_NEW_HIRES" | "NO_NEW_HIRES" if normalized.is_empty() => Ok(Vec::new()),
        "EMPLOYMENT_TYPES" if !normalized.is_empty() => Ok(normalized.into_iter().collect()),
        _ => Err(invalid(
            "an explicit valid probation applicability rule is required",
        )),
    }
}

pub fn applies(
    mode: &str,
    normalized_values: &[String],
    employment_type: Option<&str>,
) -> KabiPayResult<bool> {
    let configured = normalize_rule(mode, normalized_values)?;
    match mode {
        "ALL_NEW_HIRES" => Ok(true),
        "NO_NEW_HIRES" => Ok(false),
        "EMPLOYMENT_TYPES" => {
            let value = employment_type.ok_or_else(|| {
                invalid("employment type is required to determine probation applicability")
            })?;
            Ok(configured.binary_search(&normalize_type(value)?).is_ok())
        }
        _ => Err(invalid("probation applicability is not configured")),
    }
}
