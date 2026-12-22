use super::*;
#[test]
fn correction_preserves_allocated_credit_and_routes_to_review() {
    let half = Decimal::new(5, 1);
    assert_eq!(
        correction(Decimal::ONE, Decimal::ZERO, Decimal::ZERO, half),
        Some(-half)
    );
    assert_eq!(correction(Decimal::ONE, half, half, half), None);
    assert_eq!(
        correction(half, Decimal::ZERO, Decimal::ZERO, Decimal::ONE),
        Some(half)
    );
}
#[test]
fn manual_active_claims_share_one_day_ceiling() {
    let half = Decimal::new(5, 1);
    assert_eq!(automatic_target(Decimal::ONE, half), half);
    assert_eq!(automatic_target(half, Decimal::ONE), Decimal::ZERO);
}
#[test]
fn activation_does_not_backfill_but_keeps_existing_credit_reconcilable() {
    let start = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
    let earlier = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
    assert!(!within_activation(earlier, start, false));
    assert!(within_activation(earlier, start, true));
    assert!(within_activation(start, start, false));
}
#[test]
fn reviewed_credit_decision_rejects_stale_or_fabricated_evidence() {
    let observed = serde_json::json!({"workedMinutes": 240});
    assert!(review_matches(
        "HR_REVIEW",
        4,
        &observed,
        4,
        &observed,
        true
    ));
    assert!(!review_matches("APPLIED", 4, &observed, 4, &observed, true));
    assert!(!review_matches(
        "HR_REVIEW",
        5,
        &observed,
        4,
        &observed,
        true
    ));
    assert!(!review_matches(
        "HR_REVIEW",
        4,
        &observed,
        4,
        &serde_json::json!({"workedMinutes": 480}),
        true
    ));
    assert!(!review_matches(
        "HR_REVIEW",
        4,
        &observed,
        4,
        &observed,
        false
    ));
}
#[test]
fn accepted_snapshot_holds_credit_and_changed_evidence_reopens_review() {
    let accepted = serde_json::json!({"workedMinutes": 240});
    assert_eq!(accepted_evidence(Some(&accepted), &accepted), Some(true));
    assert_eq!(
        accepted_evidence(Some(&accepted), &serde_json::json!({"workedMinutes": 180})),
        Some(false)
    );
    assert_eq!(accepted_evidence(None, &accepted), None);
}

#[test]
fn unrelated_calendar_revision_does_not_invalidate_reviewed_evidence() {
    let reviewed = serde_json::json!({
        "workDate": "2026-12-13", "calendarRevision": 4,
        "calendarDay": {"location_id": "site-a", "holiday": true, "weekly_off": false},
        "workedMinutes": 480
    });
    let mut unchanged = reviewed.clone();
    unchanged["calendarRevision"] = 5.into();
    assert!(evidence_equal(&reviewed, &unchanged));
    assert_eq!(accepted_evidence(Some(&reviewed), &unchanged), Some(true));
    unchanged["calendarDay"]["holiday"] = false.into();
    assert!(!evidence_equal(&reviewed, &unchanged));
    unchanged["calendarDay"]["holiday"] = true.into();
    unchanged["calendarDay"]["location_id"] = "site-b".into();
    assert!(!evidence_equal(&reviewed, &unchanged));
    unchanged["calendarDay"]["location_id"] = "site-a".into();
    unchanged["calendarDay"]["weekly_off"] = true.into();
    assert!(!evidence_equal(&reviewed, &unchanged));
    unchanged["calendarDay"]["weekly_off"] = false.into();
    unchanged["workDate"] = "2026-12-14".into();
    assert!(!evidence_equal(&reviewed, &unchanged));
}
