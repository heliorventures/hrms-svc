//! Checked minor-unit F&F allocation. Uncollected recovery remains a receivable.
#[derive(Clone, Debug)]
pub struct PaymentLine {
    pub gross: i64,
    pub already_paid: i64,
    pub withholding: i64,
    pub other_setoff: bool,
    pub loan_setoff: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Totals {
    pub gross: i64,
    pub already_paid: i64,
    pub withholding: i64,
    pub other_collected: i64,
    pub other_outstanding: i64,
    pub loan_capacity: i64,
    pub loan_collected: i64,
    pub loan_outstanding: i64,
    pub employee_cash: i64,
}

const MAX_MINOR: i64 = 100_000_000_000_000;
fn money(value: i64) -> Result<i64, &'static str> {
    (0..=MAX_MINOR)
        .contains(&value)
        .then_some(value)
        .ok_or("invalid FNF amount")
}
fn add(left: i64, right: i64) -> Result<i64, &'static str> {
    money(left.checked_add(right).ok_or("FNF amount overflow")?)
}
pub fn allocate(
    lines: &[PaymentLine],
    other_due: i64,
    loan_due: i64,
) -> Result<Totals, &'static str> {
    money(other_due)?;
    money(loan_due)?;
    if lines.len() > 2000 {
        return Err("too many FNF lines");
    }
    let mut result = Totals {
        gross: 0,
        already_paid: 0,
        withholding: 0,
        other_collected: 0,
        other_outstanding: other_due,
        loan_capacity: 0,
        loan_collected: 0,
        loan_outstanding: loan_due,
        employee_cash: 0,
    };
    for line in lines {
        money(line.gross)?;
        money(line.already_paid)?;
        money(line.withholding)?;
        let deductions = add(line.already_paid, line.withholding)?;
        let mut remaining = line
            .gross
            .checked_sub(deductions)
            .filter(|v| *v >= 0)
            .ok_or("paid cash and withholding exceed source")?;
        result.gross = add(result.gross, line.gross)?;
        result.already_paid = add(result.already_paid, line.already_paid)?;
        result.withholding = add(result.withholding, line.withholding)?;
        if line.other_setoff {
            let collected = remaining.min(result.other_outstanding);
            remaining -= collected;
            result.other_outstanding -= collected;
            result.other_collected = add(result.other_collected, collected)?;
        }
        result.employee_cash = add(result.employee_cash, remaining)?;
        if line.loan_setoff {
            result.loan_capacity = add(result.loan_capacity, remaining)?;
        }
    }
    result.loan_collected = loan_due.min(result.loan_capacity);
    result.loan_outstanding = loan_due - result.loan_collected;
    result.employee_cash -= result.loan_collected;
    Ok(result)
}

/// Explicit HALF_UP valuation at the final minor unit, with no rounded daily rate.
pub fn value_half_days(
    monthly_minor: i64,
    half_days: i64,
    divisor_days: i64,
) -> Result<i64, &'static str> {
    money(monthly_minor)?;
    if !(0..=200_000).contains(&half_days) || !(1..=366).contains(&divisor_days) {
        return Err("invalid FNF day quantity or divisor");
    }
    let divisor = i128::from(divisor_days) * 2;
    let numerator = i128::from(monthly_minor) * i128::from(half_days);
    let rounded = (numerator + divisor / 2) / divisor;
    money(i64::try_from(rounded).map_err(|_| "FNF valuation overflow")?)
}

pub fn notice_shortfall(
    required: Option<i64>,
    served: i64,
    waived: i64,
    waiver_evidence: bool,
) -> Result<i64, &'static str> {
    let required = required
        .filter(|value| (0..=3660).contains(value))
        .ok_or("authoritative notice terms are unresolved")?;
    if !(0..=36600).contains(&served) || waived < 0 || (waived > 0 && !waiver_evidence) {
        return Err("notice served days or waiver evidence require review");
    }
    let missing = (required - served).max(0);
    if waived > missing {
        return Err("notice waiver exceeds the actual unserved obligation");
    }
    Ok(missing - waived)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(gross: i64, other_setoff: bool, loan_setoff: bool) -> PaymentLine {
        PaymentLine {
            gross,
            already_paid: 0,
            withholding: 0,
            other_setoff,
            loan_setoff,
        }
    }
    #[test]
    fn insufficient_cash_retains_each_residual_and_never_creates_negative_bank_cash() {
        let mut payment = line(10_000, true, true);
        payment.already_paid = 2_000;
        payment.withholding = 1_000;
        let result = allocate(&[payment], 12_000, 4_000).unwrap();
        assert_eq!(result.other_collected, 7_000);
        assert_eq!(result.other_outstanding, 5_000);
        assert_eq!(result.loan_collected, 0);
        assert_eq!(result.loan_outstanding, 4_000);
        assert_eq!(result.employee_cash, 0);
    }
    #[test]
    fn other_recovery_cannot_turn_protected_cash_into_loan_capacity() {
        let result = allocate(
            &[line(5_000, true, true), line(4_000, false, false)],
            4_000,
            5_000,
        )
        .unwrap();
        assert_eq!(result.loan_capacity, 1_000);
        assert_eq!(result.loan_collected, 1_000);
        assert_eq!(result.loan_outstanding, 4_000);
        assert_eq!(result.employee_cash, 4_000);
    }
    #[test]
    fn approved_zero_does_not_forgive_existing_debt() {
        let result = allocate(&[line(0, true, true)], 2_000, 9_000).unwrap();
        assert_eq!(result.other_outstanding, 2_000);
        assert_eq!(result.loan_outstanding, 9_000);
        assert_eq!(result.employee_cash, 0);
    }
    #[test]
    fn half_day_values_round_once_in_exact_minor_units() {
        assert_eq!(value_half_days(10_000, 1, 30).unwrap(), 167);
        assert_eq!(value_half_days(10_000, 3, 30).unwrap(), 500);
        assert!(value_half_days(10_000, 1, 0).is_err());
    }
    #[test]
    fn invalid_paid_tax_or_unsupported_money_is_rejected() {
        let mut payment = line(100, true, true);
        payment.already_paid = 80;
        payment.withholding = 30;
        assert!(allocate(&[payment], 0, 0).is_err());
        assert!(allocate(&[line(-1, true, true)], 0, 0).is_err());
        assert!(allocate(&[line(i64::MAX, true, true)], 0, 0).is_err());
        assert!(allocate(&[], 0, -1).is_err());
    }

    #[test]
    fn notice_terms_and_waivers_must_be_resolved_before_recovery() {
        assert!(notice_shortfall(None, 10, 0, false).is_err());
        assert!(notice_shortfall(Some(30), 10, 5, false).is_err());
        assert_eq!(notice_shortfall(Some(30), 10, 5, true).unwrap(), 15);
        assert_eq!(notice_shortfall(Some(30), 40, 0, false).unwrap(), 0);
        assert!(notice_shortfall(Some(30), 10, 21, true).is_err());
    }
}
