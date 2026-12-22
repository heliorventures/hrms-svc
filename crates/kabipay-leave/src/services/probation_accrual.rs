//! Pure monthly entitlement calculation. Posting these periods requires a
//! transactional, uniquely keyed ledger and reviewed opening balances.
use chrono::{Months, NaiveDate};
use rust_decimal::Decimal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseGate {
    NoProbation,
    AwaitingConfirmation,
    Confirmed(NaiveDate),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonthlyPeriod {
    pub start: NaiveDate,
    pub earned_days: Decimal,
}

/// Prorate the joining month by calendar days employed, including the joining
/// date. Quantize cumulative entitlement down to half days, then post its delta.
/// Keeping the exact remainder within the year preserves the configured annual
/// allowance without creating spendable fractional credits or monthly rounding drift.
/// `as_of` is the tenant's business date; confirmation is release provenance,
/// while period identities remain the first day of each earning month.
pub fn releasable_months(
    joining_date: NaiveDate,
    as_of: NaiveDate,
    year: i32,
    monthly_days: Decimal,
    gate: ReleaseGate,
) -> Vec<MonthlyPeriod> {
    match gate {
        ReleaseGate::AwaitingConfirmation => return Vec::new(),
        ReleaseGate::Confirmed(date) if date > as_of || date < joining_date => return Vec::new(),
        _ => {}
    }
    if monthly_days <= Decimal::ZERO || joining_date > as_of {
        return Vec::new();
    }
    let mut exact_entitlement = Decimal::ZERO;
    let mut posted_entitlement = Decimal::ZERO;
    (1..=12)
        .filter_map(|month| NaiveDate::from_ymd_opt(year, month, 1))
        .filter(|period| *period <= as_of)
        .filter_map(|start| {
            let end = start.checked_add_months(Months::new(1))?.pred_opt()?;
            if end < joining_date {
                return None;
            }
            let month_days = (end - start).num_days() + 1;
            let eligible_days = (end - start.max(joining_date)).num_days() + 1;
            // Reduce before division so exact half-day boundaries stay exact.
            let earned = if eligible_days == month_days {
                monthly_days
            } else {
                let (mut divisor, mut remainder) = (month_days, eligible_days);
                while remainder != 0 {
                    (divisor, remainder) = (remainder, divisor % remainder);
                }
                monthly_days / Decimal::from(month_days / divisor)
                    * Decimal::from(eligible_days / divisor)
            };
            exact_entitlement += earned;
            let half = Decimal::new(5, 1);
            let target = exact_entitlement.trunc()
                + if exact_entitlement.fract() >= half { half } else { Decimal::ZERO };
            let delta = target - posted_entitlement;
            posted_entitlement = target;
            Some(MonthlyPeriod {
                start,
                earned_days: delta,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn monthly_accrual_releases_joining_through_confirmation_once_by_period() {
        let join = date(2026, 6, 1);
        let days = Decimal::new(15, 1);
        assert!(releasable_months(
            join,
            date(2026, 8, 31),
            2026,
            days,
            ReleaseGate::AwaitingConfirmation
        )
        .is_empty());
        let september = releasable_months(
            join,
            date(2026, 9, 1),
            2026,
            days,
            ReleaseGate::Confirmed(date(2026, 9, 1)),
        );
        assert_eq!(september.len(), 4);
        assert_eq!(
            september.iter().map(|p| p.earned_days).sum::<Decimal>(),
            Decimal::new(60, 1)
        );
        let october = releasable_months(
            join,
            date(2026, 10, 1),
            2026,
            days,
            ReleaseGate::Confirmed(date(2026, 9, 1)),
        );
        assert_eq!(october.len(), 5);
        assert_eq!(september, october[..4]);
        assert_eq!(
            september,
            releasable_months(
                join,
                date(2026, 9, 1),
                2026,
                days,
                ReleaseGate::Confirmed(date(2026, 9, 1))
            )
        );
    }

    #[test]
    fn monthly_accrual_preserves_period_keys_on_confirmation_correction() {
        let join = date(2026, 6, 1);
        let as_of = date(2026, 10, 31);
        assert_eq!(
            releasable_months(
                join,
                as_of,
                2026,
                Decimal::ONE,
                ReleaseGate::Confirmed(date(2026, 9, 1))
            ),
            releasable_months(
                join,
                as_of,
                2026,
                Decimal::ONE,
                ReleaseGate::Confirmed(date(2026, 9, 15))
            )
        );
    }

    #[test]
    fn monthly_accrual_rejects_future_or_invalid_confirmation() {
        let join = date(2024, 2, 10);
        let as_of = date(2024, 3, 1);
        assert!(releasable_months(
            join,
            as_of,
            2024,
            Decimal::ONE,
            ReleaseGate::Confirmed(date(2024, 4, 1))
        )
        .is_empty());
        assert!(releasable_months(
            join,
            as_of,
            2024,
            Decimal::ONE,
            ReleaseGate::Confirmed(date(2024, 2, 1))
        )
        .is_empty());
        let periods = releasable_months(join, as_of, 2024, Decimal::ONE, ReleaseGate::NoProbation);
        assert_eq!(periods.len(), 2);
        assert_eq!(periods[0].start, date(2024, 2, 1));
        assert_eq!(periods[0].earned_days, Decimal::new(5, 1));
        assert_eq!(periods[1].start, date(2024, 3, 1));
    }

    #[test]
    fn joining_month_is_prorated_before_confirmation_catch_up() {
        let join = date(2026, 6, 15);
        let confirmed = date(2026, 9, 1);
        let rate = Decimal::new(15, 1);
        assert!(releasable_months(
            join,
            confirmed,
            2026,
            rate,
            ReleaseGate::AwaitingConfirmation
        )
        .is_empty());
        let periods = releasable_months(
            join,
            confirmed,
            2026,
            rate,
            ReleaseGate::Confirmed(confirmed),
        );
        assert_eq!(periods.len(), 4);
        assert_eq!(
            periods[0],
            MonthlyPeriod {
                start: date(2026, 6, 1),
                earned_days: Decimal::new(5, 1)
            }
        );
        assert_eq!(
            periods.iter().map(|p| p.earned_days).sum::<Decimal>(),
            Decimal::from(5)
        );
        assert_eq!(
            periods,
            releasable_months(
                join,
                date(2026, 9, 30),
                2026,
                rate,
                ReleaseGate::Confirmed(date(2026, 9, 15))
            )
        );
    }

    #[test]
    fn joining_month_uses_actual_month_length_and_inclusive_employment_days() {
        for (join, expected) in [
            (date(2024, 2, 15), Decimal::new(5, 1)),
            (date(2025, 2, 15), Decimal::new(5, 1)),
            (date(2026, 1, 31), Decimal::ZERO),
            (date(2026, 4, 30), Decimal::ZERO),
            (date(2025, 12, 31), Decimal::ZERO),
        ] {
            let periods = releasable_months(
                join,
                join,
                join.year(),
                Decimal::new(15, 1),
                ReleaseGate::NoProbation,
            );
            assert_eq!(periods.len(), 1, "{join}");
            assert_eq!(periods[0].earned_days, expected, "{join}");
        }
        assert!(releasable_months(
            date(2026, 6, 15),
            date(2026, 6, 14),
            2026,
            Decimal::ONE,
            ReleaseGate::NoProbation
        )
        .is_empty());
    }

    #[test]
    fn joining_month_rounds_down_including_exact_half_day_boundaries() {
        let join = date(2026, 6, 16);
        for (rate, expected) in [
            (Decimal::new(15001, 4), Decimal::new(5, 1)),
            (Decimal::new(1, 4), Decimal::ZERO),
            (Decimal::ONE, Decimal::new(5, 1)),
        ] {
            let periods = releasable_months(join, join, 2026, rate, ReleaseGate::NoProbation);
            assert_eq!(periods[0].earned_days, expected, "{rate}");
        }
    }

    #[test]
    fn half_day_rule_rounds_prorated_confirmation_credit_down() {
        let periods = releasable_months(
            date(2026, 6, 15),
            date(2026, 9, 1),
            2026,
            Decimal::new(15, 1),
            ReleaseGate::Confirmed(date(2026, 9, 1)),
        );
        assert_eq!(periods[0].earned_days, Decimal::new(5, 1));
        assert_eq!(periods.iter().map(|p| p.earned_days).sum::<Decimal>(), Decimal::from(5));
        assert!(periods.iter().all(|p| (p.earned_days * Decimal::from(2)).fract().is_zero()));
    }

    #[test]
    fn half_day_rule_preserves_cumulative_entitlement_without_monthly_rounding_loss() {
        let periods = releasable_months(
            date(2026, 1, 1),
            date(2026, 4, 1),
            2026,
            Decimal::new(125, 2),
            ReleaseGate::NoProbation,
        );
        assert_eq!(periods.iter().map(|p| p.earned_days).collect::<Vec<_>>(),
            vec![Decimal::ONE, Decimal::new(15, 1), Decimal::ONE, Decimal::new(15, 1)]);
        let january = releasable_months(date(2026, 1, 1), date(2026, 1, 1), 2026,
            Decimal::new(125, 2), ReleaseGate::NoProbation);
        assert_eq!(january, periods[..1]);
    }
}
