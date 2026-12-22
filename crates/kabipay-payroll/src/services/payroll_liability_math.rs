//! Cash settlement controls never rewrite salary earnings or statutory wage bases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CashPosition {
    pub cash_minor: i64,
    pub overpayment_minor: i64,
}
#[derive(Debug)]
pub struct InvalidCash;
pub fn position(
    salary_net: i64,
    benefits: i64,
    refund: i64,
    recovery: i64,
    already_paid: i64,
) -> Result<CashPosition, InvalidCash> {
    if [salary_net, benefits, refund, recovery, already_paid]
        .iter()
        .any(|v| *v < 0)
    {
        return Err(InvalidCash);
    }
    let salary = salary_net
        .checked_add(refund)
        .and_then(|v| v.checked_sub(recovery))
        .filter(|v| *v >= 0)
        .ok_or(InvalidCash)?;
    let salary_cash = (salary - already_paid).max(0);
    let cash_minor = salary_cash.checked_add(benefits).ok_or(InvalidCash)?;
    Ok(CashPosition {
        cash_minor,
        overpayment_minor: (already_paid - salary).max(0),
    })
}
pub fn recovery(
    requested: i64,
    salary_cash: i64,
    protected: i64,
    basis_points: u32,
) -> Result<i64, InvalidCash> {
    if requested < 0 || salary_cash < 0 || protected < 0 || basis_points > 10000 {
        return Err(InvalidCash);
    }
    let cap = i64::try_from(i128::from(salary_cash) * i128::from(basis_points) / 10000)
        .map_err(|_| InvalidCash)?;
    Ok(requested.min((salary_cash - protected).max(0)).min(cap))
}
pub fn late_lwp_delta(
    original: i64,
    current: i64,
    already_approved_signed: i64,
) -> Result<i64, InvalidCash> {
    if original < 0 || current < 0 {
        return Err(InvalidCash);
    }
    original
        .checked_sub(current)
        .and_then(|v| v.checked_sub(already_approved_signed))
        .ok_or(InvalidCash)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reimbursement_increases_cash_without_becoming_salary_or_another_advance() {
        assert_eq!(
            position(3000000, 100000, 0, 50000, 1000000).unwrap(),
            CashPosition {
                cash_minor: 2050000,
                overpayment_minor: 0
            }
        );
    }
    #[test]
    fn excess_actual_salary_payment_becomes_receivable_not_negative_bank_cash() {
        assert_eq!(
            position(100000, 0, 0, 0, 150000).unwrap(),
            CashPosition {
                cash_minor: 0,
                overpayment_minor: 50000
            }
        );
    }
    #[test]
    fn signed_lwp_refund_and_recovery_carry_only_the_protected_recoverable_amount() {
        assert_eq!(
            position(100000, 10000, 5000, 0, 0).unwrap().cash_minor,
            115000
        );
        assert_eq!(recovery(50000, 30000, 20000, 5000).unwrap(), 10000);
        assert_eq!(recovery(50000, 10000, 20000, 5000).unwrap(), 0);
    }
    #[test]
    fn invalid_negative_or_overflowing_cash_is_blocked() {
        assert!(position(1, 0, 0, 2, 0).is_err());
        assert!(position(i64::MAX, 1, 0, 0, 0).is_err());
        assert!(recovery(1, 1, 0, 10001).is_err());
    }
    #[test]
    fn salary_overpayment_does_not_consume_an_official_expense_reimbursement() {
        assert_eq!(
            position(100000, 50000, 0, 0, 150000).unwrap(),
            CashPosition {
                cash_minor: 50000,
                overpayment_minor: 50000
            }
        );
    }
    #[test]
    fn late_lwp_is_a_signed_delta_against_original_and_all_previously_approved_adjustments() {
        assert_eq!(late_lwp_delta(10000, 15000, 0).unwrap(), -5000);
        assert_eq!(late_lwp_delta(10000, 15000, -3000).unwrap(), -2000);
        assert_eq!(late_lwp_delta(10000, 0, -5000).unwrap(), 15000);
    }
}
