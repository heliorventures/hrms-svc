//! Numeric five-field UTC reconciliation schedules, independent of admission.
use chrono::{DateTime, Datelike, NaiveDate, Utc};

#[derive(Clone, Debug)]
pub(crate) struct ReconciliationCron {
    fields: [Field; 5],
}

#[derive(Clone, Debug)]
struct Field {
    values: u64,
    wildcard: bool,
}

impl Field {
    fn contains(&self, value: u32) -> bool {
        self.values & (1_u64 << value) != 0
    }

    fn parse(raw: &str, min: u32, max: u32) -> Result<Self, String> {
        let number = |value: &str| -> Result<u32, String> {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("cron requires unsigned numeric fields".into());
            }
            let value = value
                .parse::<u32>()
                .map_err(|_| "cron number out of range")?;
            if !(min..=max).contains(&value) {
                return Err("cron field out of range".into());
            }
            Ok(value)
        };
        let mut values = 0;
        for item in raw.split(',') {
            let (range, step) = if let Some((range, step)) = item.split_once('/') {
                if step.is_empty() || !step.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err("invalid cron step".into());
                }
                let step = step.parse::<u32>().map_err(|_| "cron step out of range")?;
                if step == 0 || step > max - min + 1 || (range != "*" && !range.contains('-')) {
                    return Err(
                        "cron steps require a wildcard or range and a bounded positive step".into(),
                    );
                }
                (range, step)
            } else {
                (item, 1)
            };
            let (start, end) = if range == "*" {
                (min, max)
            } else if let Some((start, end)) = range.split_once('-') {
                (number(start)?, number(end)?)
            } else {
                let value = number(range)?;
                (value, value)
            };
            if start > end {
                return Err("descending cron ranges are not supported".into());
            }
            for value in (start..=end).step_by(step as usize) {
                values |= 1_u64 << value;
            }
        }
        Ok(Self {
            values,
            wildcard: raw.starts_with('*'),
        })
    }
}

impl ReconciliationCron {
    pub(crate) fn parse(expression: &str) -> Result<Self, String> {
        if expression.len() > 256 {
            return Err("cron expression exceeds 256 bytes".into());
        }
        let parts: Vec<_> = expression.split_whitespace().collect();
        if parts.len() != 5 {
            return Err("cron requires five numeric UTC fields".into());
        }
        let mut cron = Self {
            fields: [
                Field::parse(parts[0], 0, 59)?,
                Field::parse(parts[1], 0, 23)?,
                Field::parse(parts[2], 1, 31)?,
                Field::parse(parts[3], 1, 12)?,
                Field::parse(parts[4], 0, 7)?,
            ],
        };
        if cron.fields[4].contains(7) {
            cron.fields[4].values |= 1;
        }
        // Gregorian calendars repeat every 400 years. Validate actual dates,
        // including DOM/DOW OR, rather than merely accepting numeric bounds.
        let possible = (2000..2400).any(|year| {
            (1..=12).any(|month| {
                cron.fields[3].contains(month)
                    && (1..=31).any(|day| {
                        NaiveDate::from_ymd_opt(year, month, day)
                            .is_some_and(|date| cron.matches_date(date))
                    })
            })
        });
        if !possible {
            return Err("cron schedule has no possible calendar date".into());
        }
        Ok(cron)
    }

    fn matches_date(&self, date: NaiveDate) -> bool {
        if !self.fields[3].contains(date.month()) {
            return false;
        }
        let dom = self.fields[2].contains(date.day());
        let dow = self.fields[4].contains(date.weekday().num_days_from_sunday());
        if !self.fields[2].wildcard && !self.fields[4].wildcard {
            dom || dow
        } else {
            dom && dow
        }
    }

    pub(crate) fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut date = after.date_naive();
        // At most one Gregorian cycle; never replay elapsed slots. Enumerating
        // days then selected hours/minutes also bounds sparse leap-day searches.
        for _ in 0..=146_097 {
            if self.matches_date(date) {
                for hour in 0..24 {
                    if !self.fields[1].contains(hour) {
                        continue;
                    }
                    for minute in 0..60 {
                        if !self.fields[0].contains(minute) {
                            continue;
                        }
                        let candidate = date.and_hms_opt(hour, minute, 0)?.and_utc();
                        if candidate > after {
                            return Some(candidate);
                        }
                    }
                }
            }
            date = date.succ_opt()?;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn utc(value: &str) -> DateTime<Utc> {
        value.parse().unwrap()
    }

    #[test]
    fn numeric_lists_ranges_and_steps_select_strictly_future_minutes() {
        let cron = ReconciliationCron::parse("5,20-40/10 9-17/2 * * 1-5").unwrap();
        assert_eq!(
            cron.next_after(utc("2026-12-07T09:20:00Z")),
            Some(utc("2026-12-07T09:30:00Z"))
        );
        assert_eq!(
            cron.next_after(utc("2026-12-07T09:39:59Z")),
            Some(utc("2026-12-07T09:40:00Z"))
        );
        assert_eq!(
            cron.next_after(utc("2026-12-07T09:40:00Z")),
            Some(utc("2026-12-07T11:05:00Z"))
        );
        // Completion after a long outage has one future slot, no catch-up queue.
        assert_eq!(
            cron.next_after(utc("2026-12-12T20:00:00Z")),
            Some(utc("2026-12-14T09:05:00Z"))
        );
    }

    #[test]
    fn calendar_validation_accepts_leap_day_and_traditional_dom_dow_or() {
        let leap = ReconciliationCron::parse("0 0 29 2 *").unwrap();
        assert_eq!(
            leap.next_after(utc("2026-12-07T00:00:00Z")),
            Some(utc("2028-02-29T00:00:00Z"))
        );
        let either = ReconciliationCron::parse("0 0 31 2 1").unwrap();
        assert_eq!(
            either.next_after(utc("2027-02-01T00:00:00Z")),
            Some(utc("2027-02-08T00:00:00Z"))
        );
        assert_eq!(
            ReconciliationCron::parse("0 0 * * 7")
                .unwrap()
                .next_after(utc("2026-12-07T00:00:00Z")),
            Some(utc("2026-12-13T00:00:00Z"))
        );
    }

    #[test]
    fn invalid_or_impossible_schedules_fail_closed() {
        for expression in [
            "",
            "* * * *",
            "* * * * * *",
            "@daily",
            "0 0 * * MON",
            "60 * * * *",
            "0 24 * * *",
            "0 0 0 * *",
            "0 0 * 13 *",
            "0 0 * * 8",
            "10-2 * * * *",
            "*/0 * * * *",
            "*/61 * * * *",
            "1/2 * * * *",
            "1,,2 * * * *",
            "0 0 31 2 *",
            "0 0 31 4,6,9,11 *",
            "0 0 * * *;echo secret",
        ] {
            assert!(
                ReconciliationCron::parse(expression).is_err(),
                "accepted {expression}"
            );
        }
    }
}
