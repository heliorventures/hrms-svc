use super::probation_policy::eligibility_date;
use chrono::NaiveDate;

#[test]
fn eligibility_uses_calendar_months_and_clamps_month_end() {
    let jan_31 = NaiveDate::from_ymd_opt(2024, 1, 31).unwrap();
    assert_eq!(
        eligibility_date(jan_31, 3).unwrap(),
        NaiveDate::from_ymd_opt(2024, 4, 30).unwrap()
    );
    assert_eq!(
        eligibility_date(jan_31, 6).unwrap(),
        NaiveDate::from_ymd_opt(2024, 7, 31).unwrap()
    );
    let nov_29 = NaiveDate::from_ymd_opt(2023, 11, 29).unwrap();
    assert_eq!(
        eligibility_date(nov_29, 3).unwrap(),
        NaiveDate::from_ymd_opt(2024, 2, 29).unwrap()
    );
    assert!(eligibility_date(jan_31, 2).is_err());
}
