use super::rotation::{retry_allowed, retry_refresh_token};
use chrono::{Duration, Utc};
use uuid::Uuid;

#[test]
fn retry_reproduces_only_one_domain_separated_replacement() {
    let tenant = Uuid::new_v4();
    let family = Uuid::new_v4();
    let next = Uuid::new_v4();
    let a = retry_refresh_token(b"test-secret", "previous-token", tenant, family, next).unwrap();
    assert_eq!(
        a,
        retry_refresh_token(b"test-secret", "previous-token", tenant, family, next).unwrap()
    );
    assert_ne!(
        a,
        retry_refresh_token(b"other-secret", "previous-token", tenant, family, next).unwrap()
    );
    assert_ne!(
        a,
        retry_refresh_token(
            b"test-secret",
            "previous-token",
            tenant,
            family,
            Uuid::new_v4()
        )
        .unwrap()
    );
    assert!(a.starts_with(&format!("{tenant}.")));
    assert!(!a.contains("previous-token"));
}

#[test]
fn consumed_refresh_retry_has_a_strict_thirty_second_window() {
    let consumed = Utc::now();
    assert!(retry_allowed(
        consumed,
        consumed + Duration::seconds(29),
        true
    ));
    assert!(!retry_allowed(
        consumed,
        consumed + Duration::seconds(30),
        true
    ));
    assert!(!retry_allowed(
        consumed,
        consumed + Duration::seconds(1),
        false
    ));
    assert!(!retry_allowed(
        consumed,
        consumed - Duration::seconds(1),
        true
    ));
}
