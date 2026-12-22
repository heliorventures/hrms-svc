//! Independent examples for correction ordering and cumulative limits.
//!
//! Register this module only after the correction implementation is ready to
//! run through the owned fixture; it is deliberately unreferenced while the
//! parent serializes compilation.
use super::salary_correction_split::{split, CorrectionPosition, CorrectionSplit};

#[test]
fn returned_funds_cancel_unconsumed_debt_before_refunding_consumed_debt_and_salary() {
    let position = CorrectionPosition {
        original_minor: 100,
        applied_salary_minor: 80,
        original_debt_minor: 20,
        prior_debt_cancelled_minor: 0,
        prior_consumed_refund_minor: 0,
        prior_salary_reversed_minor: 0,
        consumed_debt_minor: 10,
        pending_debt_minor: 0,
    };
    assert_eq!(
        split(&position, 50).unwrap(),
        CorrectionSplit {
            debt_cancelled_minor: 10,
            consumed_refund_minor: 10,
            salary_reversed_minor: 30,
        }
    );
}

#[test]
fn prior_corrections_cannot_be_cancelled_or_refunded_twice() {
    let position = CorrectionPosition {
        original_minor: 100,
        applied_salary_minor: 80,
        original_debt_minor: 20,
        prior_debt_cancelled_minor: 10,
        prior_consumed_refund_minor: 10,
        prior_salary_reversed_minor: 30,
        consumed_debt_minor: 10,
        pending_debt_minor: 0,
    };
    assert_eq!(
        split(&position, 50).unwrap(),
        CorrectionSplit {
            debt_cancelled_minor: 0,
            consumed_refund_minor: 0,
            salary_reversed_minor: 50,
        }
    );
    assert!(split(&position, 51).is_err());
}

#[test]
fn a_partial_return_with_unconsumed_debt_never_reopens_salary_early() {
    let position = CorrectionPosition {
        original_minor: 100,
        applied_salary_minor: 80,
        original_debt_minor: 20,
        prior_debt_cancelled_minor: 0,
        prior_consumed_refund_minor: 0,
        prior_salary_reversed_minor: 0,
        consumed_debt_minor: 0,
        pending_debt_minor: 0,
    };
    assert_eq!(
        split(&position, 15).unwrap(),
        CorrectionSplit {
            debt_cancelled_minor: 15,
            consumed_refund_minor: 0,
            salary_reversed_minor: 0,
        }
    );
}

#[test]
fn subsequent_debt_recovery_is_refunded_only_to_the_extent_newly_consumed() {
    let position = CorrectionPosition {
        original_minor: 100,
        applied_salary_minor: 80,
        original_debt_minor: 20,
        prior_debt_cancelled_minor: 5,
        prior_consumed_refund_minor: 0,
        prior_salary_reversed_minor: 0,
        consumed_debt_minor: 10,
        pending_debt_minor: 0,
    };
    assert_eq!(
        split(&position, 20).unwrap(),
        CorrectionSplit {
            debt_cancelled_minor: 5,
            consumed_refund_minor: 10,
            salary_reversed_minor: 5,
        }
    );
}

#[test]
fn pending_debt_reservations_block_correction_until_owner_reconciliation() {
    let position = CorrectionPosition {
        original_minor: 100,
        applied_salary_minor: 80,
        original_debt_minor: 20,
        prior_debt_cancelled_minor: 0,
        prior_consumed_refund_minor: 0,
        prior_salary_reversed_minor: 0,
        consumed_debt_minor: 0,
        pending_debt_minor: 1,
    };
    assert!(split(&position, 1).is_err());
}

#[test]
fn inconsistent_or_negative_history_is_rejected_instead_of_creating_a_refund() {
    let position = CorrectionPosition {
        original_minor: 100,
        applied_salary_minor: 80,
        original_debt_minor: 20,
        prior_debt_cancelled_minor: 11,
        prior_consumed_refund_minor: 0,
        prior_salary_reversed_minor: 0,
        consumed_debt_minor: 10,
        pending_debt_minor: 0,
    };
    assert!(split(&position, 1).is_err());
    assert!(split(&position, 0).is_err());
    assert!(split(&position, -1).is_err());
}
