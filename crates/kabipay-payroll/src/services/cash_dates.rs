//! Chronology of immutable observed cash evidence.
use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult};
use serde_json::Value;

pub(super) fn validate_return(proof: &Value, return_date: NaiveDate) -> KabiPayResult<()> {
    let reconcile = || {
        KabiPayError::Conflict(
        "Original cash payment date is missing or invalid; reconcile its recorded evidence before returning it".into(),
    )
    };
    let text = proof
        .get("valueDate")
        .and_then(Value::as_str)
        .ok_or_else(reconcile)?;
    let original = NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| reconcile())?;
    if original.format("%Y-%m-%d").to_string() != text {
        return Err(reconcile());
    }
    if return_date < original {
        return Err(KabiPayError::Validation(
            "Return date cannot precede the original cash payment".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cash_return_requires_valid_original_date_and_chronological_return() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        for proof in [
            json!({}),
            json!({"valueDate":null}),
            json!({"valueDate":17}),
            json!({"valueDate":"2026-02-30"}),
            json!({"valueDate":"2026-12-7"}),
            json!({"valueDate":"2026-12-17T00:00:00Z"}),
        ] {
            assert!(matches!(
                validate_return(&proof, date),
                Err(KabiPayError::Conflict(_))
            ));
        }
        let proof = json!({"valueDate":"2026-12-17"});
        assert!(matches!(
            validate_return(&proof, date.pred_opt().unwrap()),
            Err(KabiPayError::Validation(_))
        ));
        assert!(validate_return(&proof, date).is_ok());
        assert!(validate_return(&proof, date.succ_opt().unwrap()).is_ok());
    }
}
