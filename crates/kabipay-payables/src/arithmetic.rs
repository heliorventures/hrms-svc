//! Checked integer minor-unit controls shared by every settlement route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocationState {
    Reserved { expires_at: i64 },
    PaymentHeld,
    Transferred,
    Settled { reversed_minor: i64 },
    Released,
}
#[derive(Clone, Copy, Debug)]
pub struct Allocation {
    pub amount_minor: i64,
    pub state: AllocationState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Balance {
    pub outstanding_minor: i64,
    pub available_minor: i64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidBalance;

pub fn balance(
    face_minor: i64,
    allocations: &[Allocation],
    now: i64,
) -> Result<Balance, InvalidBalance> {
    if face_minor < 0 {
        return Err(InvalidBalance);
    }
    let mut committed = 0_i64;
    let mut held = 0_i64;
    for allocation in allocations {
        if allocation.amount_minor < 0 {
            return Err(InvalidBalance);
        }
        let consumed = match allocation.state {
            AllocationState::Transferred => allocation.amount_minor,
            AllocationState::Settled { reversed_minor } => {
                if reversed_minor < 0 || reversed_minor > allocation.amount_minor {
                    return Err(InvalidBalance);
                }
                allocation.amount_minor - reversed_minor
            }
            AllocationState::Reserved { expires_at } if expires_at > now => {
                held = held
                    .checked_add(allocation.amount_minor)
                    .ok_or(InvalidBalance)?;
                0
            }
            AllocationState::PaymentHeld => {
                held = held
                    .checked_add(allocation.amount_minor)
                    .ok_or(InvalidBalance)?;
                0
            }
            _ => 0,
        };
        committed = committed.checked_add(consumed).ok_or(InvalidBalance)?;
    }
    let outstanding_minor = face_minor
        .checked_sub(committed)
        .filter(|v| *v >= 0)
        .ok_or(InvalidBalance)?;
    let available_minor = outstanding_minor
        .checked_sub(held)
        .filter(|v| *v >= 0)
        .ok_or(InvalidBalance)?;
    Ok(Balance {
        outstanding_minor,
        available_minor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn competing_routes_share_one_face_and_active_reservation_balance() {
        let allocations = [
            Allocation {
                amount_minor: 6000,
                state: AllocationState::Transferred,
            },
            Allocation {
                amount_minor: 1500,
                state: AllocationState::Reserved { expires_at: 101 },
            },
        ];
        assert_eq!(
            balance(10000, &allocations, 100).unwrap(),
            Balance {
                outstanding_minor: 4000,
                available_minor: 2500
            }
        );
    }
    #[test]
    fn draft_expiry_releases_only_reserved_capacity_not_committed_transfers() {
        let allocations = [
            Allocation {
                amount_minor: 6000,
                state: AllocationState::Transferred,
            },
            Allocation {
                amount_minor: 1500,
                state: AllocationState::Reserved { expires_at: 100 },
            },
        ];
        assert_eq!(
            balance(10000, &allocations, 100).unwrap(),
            Balance {
                outstanding_minor: 4000,
                available_minor: 4000
            }
        );
    }
    #[test]
    fn partial_cash_reversal_restores_only_its_linked_amount() {
        let allocations = [Allocation {
            amount_minor: 7000,
            state: AllocationState::Settled {
                reversed_minor: 2000,
            },
        }];
        assert_eq!(
            balance(10000, &allocations, 100).unwrap().outstanding_minor,
            5000
        );
    }
    #[test]
    fn uncertain_bank_payment_remains_held_after_draft_lease_time() {
        let allocations = [Allocation {
            amount_minor: 7000,
            state: AllocationState::PaymentHeld,
        }];
        assert_eq!(
            balance(10000, &allocations, i64::MAX).unwrap(),
            Balance {
                outstanding_minor: 10000,
                available_minor: 3000
            }
        );
    }
    #[test]
    fn over_allocation_negative_values_and_overflow_fail_closed() {
        let transfer = |amount_minor| Allocation {
            amount_minor,
            state: AllocationState::Transferred,
        };
        assert!(balance(10000, &[transfer(10001)], 100).is_err());
        assert!(balance(-1, &[], 100).is_err());
        assert!(balance(100, &[transfer(-1)], 100).is_err());
        assert!(balance(i64::MAX, &[transfer(i64::MAX), transfer(1)], 100).is_err());
        assert!(
            balance(
                100,
                &[Allocation {
                    amount_minor: 10,
                    state: AllocationState::Settled { reversed_minor: 11 }
                }],
                100
            )
            .is_err()
        );
    }
}
