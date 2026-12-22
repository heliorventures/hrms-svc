//! Reviewed transition of legacy opening summaries. Historical transactions and
//! formula evidence are never rewritten by this command.
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaySummary {
    pub entitled: Decimal,
    pub carried: Decimal,
    pub used: Decimal,
    pub pending: Decimal,
    #[serde(default)]
    pub encashed: Decimal,
    pub available: Decimal,
}

pub fn transition_target(before: &DaySummary) -> KabiPayResult<DaySummary> {
    use super::day_quantity::{floor_entitlement, require_nonnegative_half_day};
    if [
        before.entitled,
        before.carried,
        before.used,
        before.pending,
        before.encashed,
        before.available,
    ]
    .iter()
    .any(|value| *value < Decimal::ZERO)
    {
        return Err(KabiPayError::Validation(
            "Negative legacy summary requires separate HR reconciliation".into(),
        ));
    }
    let available = before
        .entitled
        .checked_add(before.carried)
        .and_then(|value| value.checked_sub(before.used))
        .and_then(|value| value.checked_sub(before.pending));
    let available=available.and_then(|value|value.checked_sub(before.encashed));
    if available != Some(before.available) {
        return Err(KabiPayError::Validation(
            "Legacy day components do not reconcile; review source transactions".into(),
        ));
    }
    require_nonnegative_half_day(before.used, "Historical consumed days")?;
    require_nonnegative_half_day(before.pending, "Pending days")?;
    require_nonnegative_half_day(before.encashed, "Encashed days")?;
    let entitled = floor_entitlement(before.entitled);
    let carried = floor_entitlement(before.carried);
    if (entitled != before.entitled || carried != before.carried)
        && (before.used != Decimal::ZERO || before.pending != Decimal::ZERO || before.encashed != Decimal::ZERO)
    {
        return Err(KabiPayError::Validation("Credits may already be consumed or reserved; resolve allocations before reducing the opening".into()));
    }
    let after = DaySummary {
        entitled,
        carried,
        used: before.used,
        pending: before.pending,
        encashed: before.encashed,
        available: entitled + carried - before.used - before.pending - before.encashed,
    };
    require_nonnegative_half_day(after.available, "Available days")?;
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opening() -> DaySummary {
        DaySummary {
            entitled: Decimal::new(28, 1),
            carried: Decimal::new(2, 1),
            used: Decimal::ZERO,
            pending: Decimal::ZERO,
            encashed: Decimal::ZERO,
            available: Decimal::from(3),
        }
    }

    #[test]
    fn cutover_rounds_only_unallocated_opening_credit_down() {
        let after = transition_target(&opening()).unwrap();
        assert_eq!(after.entitled, Decimal::new(25, 1));
        assert_eq!(after.carried, Decimal::ZERO);
        assert_eq!(after.available, Decimal::new(25, 1));
        assert_eq!(after.available - opening().available, Decimal::new(-5, 1));
    }

    #[test]
    fn cutover_preserves_existing_half_day_obligations() {
        let before = DaySummary {
            entitled: Decimal::from(3),
            carried: Decimal::ZERO,
            used: Decimal::ONE,
            pending: Decimal::new(5, 1),
            encashed: Decimal::ZERO,
            available: Decimal::new(15, 1),
        };
        assert_eq!(transition_target(&before).unwrap(), before);
    }

    #[test]
    fn cutover_does_not_restate_fractional_consumption_or_pending_requests() {
        let mut before = opening();
        before.used = Decimal::new(8, 1);
        before.available -= before.used;
        assert!(transition_target(&before).is_err());
        before.used = Decimal::ZERO;
        before.pending = Decimal::new(5, 1);
        before.available = Decimal::new(25, 1);
        assert!(transition_target(&before).is_err());
    }

    #[test]
    fn cutover_rejects_inconsistent_or_negative_summaries() {
        let mut before = opening();
        before.available += Decimal::ONE;
        assert!(transition_target(&before).is_err());
        before = opening();
        before.entitled = Decimal::new(-5, 1);
        assert!(transition_target(&before).is_err());
    }

    #[test]
    fn encashment_history_remains_consumed_after_day_summary_review() {
        let before=DaySummary{entitled:Decimal::from(3),carried:Decimal::ZERO,
            used:Decimal::new(5,1),pending:Decimal::new(5,1),encashed:Decimal::ONE,
            available:Decimal::ONE};
        assert_eq!(transition_target(&before).unwrap(),before);
        let mut fractional=before.clone();fractional.encashed=Decimal::new(8,1);
        fractional.available=Decimal::new(12,1);
        assert!(transition_target(&fractional).is_err());
    }
}
