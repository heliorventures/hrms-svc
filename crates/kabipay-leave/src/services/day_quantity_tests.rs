use super::*;

#[test]
fn half_day_balances_reject_fractional_operational_components() {
    assert!(balance_days_from_components(Decimal::new(8, 1), Decimal::ZERO,
        Decimal::ZERO, Decimal::ZERO).is_err());
    assert!(balance_days_from_components(Decimal::from(5), Decimal::new(2, 1),
        Decimal::ZERO, Decimal::ZERO).is_err());
    assert!(balance_days_from_components(Decimal::from(5), Decimal::ZERO,
        Decimal::new(25, 2), Decimal::ZERO).is_err());
    assert_eq!(balance_days_from_components(Decimal::from(5), Decimal::new(5, 1),
        Decimal::ONE, Decimal::new(5, 1)).unwrap(), Decimal::from(4));
}

#[test]
fn half_day_reservations_require_review_of_legacy_fractional_balance() {
    let legacy = BalanceAmounts { used: Decimal::ZERO, pending: Decimal::ZERO,
        available: Decimal::new(8, 1) };
    assert!(apply_balance_movement(legacy, BalanceMovement::Reserve(Decimal::new(5, 1))).is_err());
    let clean = BalanceAmounts { available: Decimal::from(3), ..legacy };
    assert!(apply_balance_movement(clean, BalanceMovement::Reserve(Decimal::new(25, 2))).is_err());
}

#[test]
fn legacy_fractional_reservation_can_be_released_without_rewriting_history() {
    let reserved = BalanceAmounts { used: Decimal::ZERO, pending: Decimal::new(8, 1),
        available: Decimal::from(2) };
    let released = apply_balance_movement(reserved, BalanceMovement::Release(Decimal::new(8, 1))).unwrap();
    assert_eq!(released.pending, Decimal::ZERO);
    assert_eq!(released.available, Decimal::new(28, 1));
    assert!(apply_balance_movement(released, BalanceMovement::Reserve(Decimal::new(5, 1))).is_err());
}
