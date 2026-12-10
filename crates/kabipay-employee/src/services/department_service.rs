use kabipay_common::{KabiPayError, KabiPayResult};

pub fn normalize_department(name: &str, code: &str) -> KabiPayResult<(String, String)> {
    if name.chars().any(|c| c.is_control() && !c.is_whitespace())
        || code.chars().any(char::is_control)
    {
        return Err(KabiPayError::Validation(
            "department name and code cannot contain control characters".into(),
        ));
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    // PostgreSQL is the single uppercase authority, shared with the unique index.
    let code = code.trim().to_owned();
    if name.is_empty() || name.chars().count() > 255 {
        return Err(KabiPayError::Validation(
            "department name must contain 1 to 255 characters".into(),
        ));
    }
    if code.is_empty() || code.chars().count() > 50 {
        return Err(KabiPayError::Validation(
            "department code must contain 1 to 50 characters".into(),
        ));
    }
    Ok((name, code))
}
