//! Draft tests: execution requires moving into the crate after the E6 freeze.
use super::probation_applicability::{applies, normalize_rule};

#[test]
fn exact_normalized_rules_distinguish_included_excluded_and_unknown() {
    let types = normalize_rule(
        "EMPLOYMENT_TYPES",
        &["FULL TIME".into(), "FULL TIME".into(), "PART TIME".into()],
    )
    .unwrap();
    assert_eq!(types, vec!["FULL TIME", "PART TIME"]);
    assert!(applies("EMPLOYMENT_TYPES", &types, Some("FULL TIME")).unwrap());
    assert!(!applies("EMPLOYMENT_TYPES", &types, Some("CONTRACT")).unwrap());
    assert!(applies("EMPLOYMENT_TYPES", &types, None).is_err());
    assert!(applies("EMPLOYMENT_TYPES", &types, Some("")).is_err());
    assert!(applies("UNCONFIGURED", &[], None).is_err());
    assert!(applies("ALL_NEW_HIRES", &[], None).unwrap());
    assert!(!applies("NO_NEW_HIRES", &[], None).unwrap());
    assert!(normalize_rule("NO_NEW_HIRES", &["contract".into()]).is_err());
    assert!(normalize_rule("EMPLOYMENT_TYPES", &[]).is_err());
}

#[test]
fn rejects_overlong_or_excessive_type_names() {
    assert!(normalize_rule("EMPLOYMENT_TYPES", &["x".repeat(101)]).is_err());
    let values: Vec<String> = (0..101).map(|n| format!("TYPE {n}")).collect();
    assert!(normalize_rule("EMPLOYMENT_TYPES", &values).is_err());
}
