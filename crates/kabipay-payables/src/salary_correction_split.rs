//! Checked allocation of an issued salary payment correction.
use kabipay_common::{KabiPayError, KabiPayResult};

pub(crate) struct CorrectionPosition {
    pub original_minor: i64,
    pub applied_salary_minor: i64,
    pub original_debt_minor: i64,
    pub prior_debt_cancelled_minor: i64,
    pub prior_consumed_refund_minor: i64,
    pub prior_salary_reversed_minor: i64,
    pub consumed_debt_minor: i64,
    pub pending_debt_minor: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CorrectionSplit {
    pub debt_cancelled_minor: i64,
    pub consumed_refund_minor: i64,
    pub salary_reversed_minor: i64,
}

pub(crate) fn split(position: &CorrectionPosition, amount: i64) -> KabiPayResult<CorrectionSplit> {
    let invalid = || {
        KabiPayError::Validation("salary correction evidence requires reconciliation".into())
    };
    let p = position;
    // An expired reservation is still owner-held evidence until its owner
    // explicitly reconciles it; correction must not silently release it.
    if p.pending_debt_minor > 0 {
        return Err(KabiPayError::Conflict(
            "reconcile the existing salary debt reservation or payment hold before correction".into(),
        ));
    }
    if amount <= 0
        || p.original_minor <= 0
        || [
            p.applied_salary_minor,
            p.original_debt_minor,
            p.prior_debt_cancelled_minor,
            p.prior_consumed_refund_minor,
            p.prior_salary_reversed_minor,
            p.consumed_debt_minor,
            p.pending_debt_minor,
        ]
        .iter()
        .any(|v| *v < 0)
        || p.applied_salary_minor.checked_add(p.original_debt_minor) != Some(p.original_minor)
        || p.prior_salary_reversed_minor > p.applied_salary_minor
        || p.prior_consumed_refund_minor > p.consumed_debt_minor
        || p.prior_debt_cancelled_minor
            .checked_add(p.consumed_debt_minor)
            .is_none_or(|value| value > p.original_debt_minor)
    {
        return Err(invalid());
    }
    let debt_available =
        p.original_debt_minor - p.consumed_debt_minor - p.prior_debt_cancelled_minor;
    let consumed_available = p.consumed_debt_minor - p.prior_consumed_refund_minor;
    let salary_available = p.applied_salary_minor - p.prior_salary_reversed_minor;
    let available = debt_available
        .checked_add(consumed_available)
        .and_then(|v| v.checked_add(salary_available))
        .ok_or_else(invalid)?;
    if amount > available {
        return Err(invalid());
    }
    let debt_cancelled_minor = amount.min(debt_available);
    let consumed_refund_minor = (amount - debt_cancelled_minor).min(consumed_available);
    Ok(CorrectionSplit {
        debt_cancelled_minor,
        consumed_refund_minor,
        salary_reversed_minor: amount - debt_cancelled_minor - consumed_refund_minor,
    })
}
