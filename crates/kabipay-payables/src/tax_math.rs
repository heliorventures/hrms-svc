//! Classification validates evidence; it never infers an exemption from an expense label.
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidTaxDecision;
pub fn validate_split(
    approved: i64,
    taxable: i64,
    exempt: i64,
    remaining_limit: i64,
    evidence: bool,
) -> Result<(), InvalidTaxDecision> {
    if approved <= 0
        || taxable < 0
        || exempt < 0
        || remaining_limit < 0
        || taxable.checked_add(exempt) != Some(approved)
        || exempt > remaining_limit
        || !evidence
    {
        return Err(InvalidTaxDecision);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn taxable_and_exempt_must_reconcile_to_the_approved_actual_amount() {
        assert!(validate_split(10000, 4000, 5000, 10000, true).is_err());
        assert!(validate_split(10000, 4000, 6000, 10000, true).is_ok());
    }
    #[test]
    fn missing_evidence_and_exhausted_exemption_limit_never_default_to_exempt() {
        assert!(validate_split(10000, 0, 10000, 10000, false).is_err());
        assert!(validate_split(10000, 0, 10000, 9999, true).is_err());
    }
    #[test]
    fn negative_or_unapproved_values_cannot_be_classified() {
        assert!(validate_split(0, 0, 0, 0, true).is_err());
        assert!(validate_split(100, -1, 101, 1000, true).is_err());
        assert!(validate_split(i64::MAX, i64::MAX, 1, i64::MAX, true).is_err());
    }
}
