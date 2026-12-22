//! Stable variable earning identities; zero rows are retained without changing pay.
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub const COMPONENTS: [(&str, &str); 3] = [
    ("STATUTORY_BONUS", "Statutory Bonus"),
    ("PERFORMANCE_BONUS", "Performance Bonus"),
    ("INCENTIVE", "Incentives"),
];

pub fn name(code: &str) -> Option<&'static str> {
    COMPONENTS
        .iter()
        .find_map(|(key, name)| (*key == code).then_some(*name))
}

pub fn validate_catalog(code: &str, label: &str, kind: &str, active: bool) -> KabiPayResult<()> {
    if let Some(expected) = name(code) {
        if label != expected || kind != "EARNING" || !active {
            return Err(KabiPayError::Validation(format!(
                "{expected} has a fixed canonical label and must remain an active EARNING component"
            )));
        }
    }
    Ok(())
}

pub fn earnings(
    calculation: &super::payroll_rules::CalculatedPeriod,
) -> KabiPayResult<BTreeMap<String, Decimal>> {
    let mut values = calculation
        .components
        .iter()
        .map(|(code, value)| {
            super::payroll_rules::amount(Some(value), code).map(|amount| (code.clone(), amount))
        })
        .collect::<KabiPayResult<BTreeMap<_, _>>>()?;
    for (code, _) in COMPONENTS {
        values.entry(code.into()).or_default();
    }
    *values.entry("INCENTIVE".into()).or_default() += calculation.incentive;
    if values.values().copied().sum::<Decimal>() != calculation.gross + calculation.incentive {
        return Err(KabiPayError::Validation(
            "earned component lines do not reconcile to stored gross; recalculate before review"
                .into(),
        ));
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_catalog_identity_cannot_be_hidden_by_rename_or_type_change() {
        assert!(validate_catalog("STATUTORY_BONUS", "Statutory Bonus", "EARNING", true).is_ok());
        assert!(validate_catalog("STATUTORY_BONUS", "Other bonus", "EARNING", true).is_err());
        assert!(
            validate_catalog("PERFORMANCE_BONUS", "Performance Bonus", "DEDUCTION", true).is_err()
        );
        assert!(validate_catalog("INCENTIVE", "Incentives", "EARNING", false).is_err());
    }
}
