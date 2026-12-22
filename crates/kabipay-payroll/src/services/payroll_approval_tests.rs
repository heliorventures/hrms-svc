use super::*;

fn approved() -> ReviewState {
    ReviewState {
        status: "APPROVED_LOCKED".into(),
        revision: 7,
        fingerprint: "source-and-register".into(),
        approved_by: Some(Uuid::new_v4()),
        ..ReviewState::default()
    }
}

#[test]
fn generation_requires_a_recorded_locked_approval() {
    assert!(require_generation(None, 7, "source-and-register").is_err());
    let mut review = approved();
    for status in ["DRAFT", "SUBMITTED", "REJECTED", "GENERATED"] {
        review.status = status.into();
        assert!(
            require_generation(Some(&review), 7, "source-and-register").is_err(),
            "{status}"
        );
    }
}

#[test]
fn generation_is_bound_to_exact_revision_and_fingerprint() {
    let review = approved();
    assert!(require_generation(Some(&review), 8, "source-and-register").is_err());
    assert!(require_generation(Some(&review), 7, "changed-source").is_err());
    assert!(require_generation(Some(&review), 7, "source-and-register").is_ok());
}

#[test]
fn checker_is_distinct_unless_policy_and_reason_explicitly_allow_it() {
    let maker = Uuid::new_v4();
    assert!(validate_checker(maker, maker, false, "reviewed").is_err());
    assert!(validate_checker(maker, maker, true, " ").is_err());
    assert!(validate_checker(maker, maker, true, "single operator policy reviewed").is_ok());
    assert!(validate_checker(maker, Uuid::new_v4(), false, "reviewed").is_ok());
}

#[test]
fn resolved_principal_identity_requires_independence_or_explicit_single_operator_evidence() {
    assert!(validate_identity_distinct(false, false, "reviewed independently").is_ok());
    assert!(validate_identity_distinct(true, false, "reviewed independently").is_err());
    assert!(validate_identity_distinct(true, true, " ").is_err());
    assert!(validate_identity_distinct(true, true, "explicit single operator policy").is_ok());
}

#[test]
fn manage_and_configuration_do_not_imply_review_or_generation_authority() {
    let tenant = Uuid::new_v4();
    let mut claims = crate::metadata_test_support::claims(tenant);
    assert!(require_claims(&claims, tenant, GENERATE).is_err());
    assert!(require_claims(&claims, tenant, APPROVE).is_err());
    claims.permissions = vec![CONFIGURE.into()];
    claims.permission_scopes.clear();
    claims
        .permission_scopes
        .insert(CONFIGURE.into(), "ALL".into());
    assert!(require_claims(&claims, tenant, CONFIGURE).is_ok());
    assert!(
        read_permission(&claims, tenant).is_err(),
        "policy configuration must not expose salary rows"
    );
}

#[test]
fn exact_capabilities_reject_narrow_scope_foreign_tenant_and_wrong_issuer() {
    let tenant = Uuid::new_v4();
    let mut claims = crate::metadata_test_support::claims(tenant);
    claims.permissions = vec![APPROVE.into()];
    claims.permission_scopes.clear();
    for scope in ["SELF", "TEAM", "DEPARTMENT"] {
        claims
            .permission_scopes
            .insert(APPROVE.into(), scope.into());
        assert!(require_claims(&claims, tenant, APPROVE).is_err());
    }
    claims
        .permission_scopes
        .insert(APPROVE.into(), "ALL".into());
    assert!(require_claims(&claims, tenant, APPROVE).is_ok());
    assert!(require_claims(&claims, Uuid::new_v4(), APPROVE).is_err());
    claims.iss = "kabipay-ops".into();
    assert!(require_claims(&claims, tenant, APPROVE).is_err());
}
