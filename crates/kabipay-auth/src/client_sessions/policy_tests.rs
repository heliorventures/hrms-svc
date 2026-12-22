use super::policy::{SessionPolicy, SessionWindow};
use chrono::{Duration, TimeZone, Utc};

fn start() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 17, 0, 0, 0).unwrap()
}

#[test]
fn five_day_window_never_slides_and_access_stops_at_exact_cutoff() {
    let policy = SessionPolicy::default();
    assert_eq!(policy.absolute_ttl_seconds, 432_000);
    let window = SessionWindow::new(start(), policy).unwrap();
    assert_eq!(window.absolute_expires_at, start() + Duration::days(5));
    let near = window.absolute_expires_at - Duration::seconds(7);
    assert_eq!(
        window.access_expiry(near, near, 100_000).unwrap(),
        window.absolute_expires_at
    );
    assert!(window
        .access_expiry(window.absolute_expires_at, near, 60)
        .is_err());
}

#[test]
fn idle_and_runtime_ttls_cannot_cross_security_limits() {
    let window = SessionWindow::new(
        start(),
        SessionPolicy {
            idle_ttl_seconds: Some(120),
            ..SessionPolicy::default()
        },
    )
    .unwrap();
    assert_eq!(
        window.access_expiry(start(), start(), 3600).unwrap(),
        start() + Duration::seconds(120)
    );
    assert!(window
        .access_expiry(start() + Duration::seconds(120), start(), 60)
        .is_err());
    for bad in [0, -1, 432_001, i64::MAX] {
        assert!(SessionPolicy {
            absolute_ttl_seconds: bad,
            ..SessionPolicy::default()
        }
        .validate()
        .is_err());
    }
    assert!(SessionPolicy {
        idle_ttl_seconds: Some(432_001),
        ..SessionPolicy::default()
    }
    .validate()
    .is_err());
    assert!(SessionPolicy {
        access_ttl_seconds: 3601,
        ..SessionPolicy::default()
    }
    .validate()
    .is_err());
}
