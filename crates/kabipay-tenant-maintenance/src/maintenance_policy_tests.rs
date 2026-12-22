use super::*;

#[test]
fn absent_overrides_preserve_all_known_jobs_and_explicit_disable_removes_admission() {
    let default = MaintenancePolicy::parse(r#"{"version":1,"jobs":{}}"#).unwrap();
    assert_eq!(default.enabled_jobs().len(), 12);
    let policy = MaintenancePolicy::parse(r#"{"version":1,"jobs":{"surveys":{"enabled":false},"attendance":{"enabled":true,"reconciliationCron":"0 * * * *"}}}"#).unwrap();
    assert_eq!(policy.enabled_jobs().len(), 11);
    assert!(!policy.enabled_jobs().contains(&"surveys".to_owned()));
    assert_eq!(
        policy
            .next_reconciliation("attendance", "2026-12-07T12:59:59Z".parse().unwrap())
            .unwrap(),
        Some("2026-12-07T13:00:00Z".parse().unwrap())
    );
    assert_eq!(
        policy
            .next_reconciliation("offboarding", "2026-12-07T12:59:59Z".parse().unwrap())
            .unwrap(),
        None
    );
}

#[test]
fn strict_policy_rejects_unknown_duplicate_missing_and_malformed_fields() {
    for value in [
        r#"{"version":2,"jobs":{}}"#,
        r#"{"version":1,"jobs":{"unknown":{"enabled":false}}}"#,
        r#"{"version":1,"jobs":{"surveys":{}}}"#,
        r#"{"version":1,"jobs":{"surveys":{"enabled":"false"}}}"#,
        r#"{"version":1,"jobs":{"surveys":{"enabled":true,"sql":"SELECT 1"}}}"#,
        r#"{"version":1,"jobs":{"surveys":{"enabled":false,"reconciliationCron":"0 0 31 2 *"}}}"#,
        r#"{"version":1,"jobs":{"surveys":{"enabled":true},"surveys":{"enabled":false}}}"#,
        r#"{"version":1,"version":1,"jobs":{}}"#,
        r#"{"version":1,"jobs":{},"command":"anything"}"#,
    ] {
        assert!(MaintenancePolicy::parse(value).is_err(), "accepted {value}");
    }
}

#[test]
fn listing_exposes_only_effective_inventory_and_fixed_execution_bounds() {
    let policy =
        MaintenancePolicy::parse(r#"{"version":1,"jobs":{"surveys":{"enabled":false}}}"#).unwrap();
    let listing = policy.inventory(60, 1000);
    assert_eq!(listing["jobs"].as_array().unwrap().len(), 12);
    assert_eq!(listing["jobs"][2]["enabled"], false);
    assert_eq!(listing["jobs"][0]["reconciliationSeconds"], 5);
    assert_eq!(listing["bounds"]["leaseSeconds"], 45);
    assert_eq!(listing["bounds"]["executionTimeoutSeconds"], 35);
}
