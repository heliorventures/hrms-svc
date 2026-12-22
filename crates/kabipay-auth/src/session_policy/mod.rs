use crate::rbac::ClientAuthorization;
use kabipay_common::context::PERM_SESSION_POLICY_CONFIGURE;
mod authority;
pub mod handlers;
mod model;
mod repository;
mod service;
pub use model::{PolicyRevision, PolicyUpdate, PolicyValues, PolicyView};
pub use service::{read_policy, update_policy};

pub fn has_configure_authority(authorization: &ClientAuthorization) -> bool {
    authorization
        .permissions
        .iter()
        .any(|value| value == PERM_SESSION_POLICY_CONFIGURE)
        && authorization
            .permission_scopes
            .get(PERM_SESSION_POLICY_CONFIGURE)
            .is_some_and(|scope| scope == "ALL")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn session_policy_configuration_requires_explicit_all_scope() {
        let mut auth = ClientAuthorization {
            roles: vec![],
            permissions: vec!["session_policy:configure".into()],
            permission_scopes: HashMap::new(),
            resource_scopes: HashMap::new(),
        };
        assert!(!has_configure_authority(&auth));
        auth.permission_scopes
            .insert("session_policy:configure".into(), "SELF".into());
        assert!(!has_configure_authority(&auth));
        auth.permission_scopes
            .insert("session_policy:configure".into(), "ALL".into());
        assert!(has_configure_authority(&auth));
        auth.permissions.clear();
        auth.roles.push("ADMIN".into());
        assert!(!has_configure_authority(&auth));
    }

    #[test]
    fn policy_update_rejects_unsafe_values_and_requires_audit_identity() {
        let valid = PolicyUpdate {
            expected_version: 1,
            request_id: uuid::Uuid::new_v4(),
            reason: " Security review ".into(),
            absolute_ttl_seconds: 432_000,
            idle_ttl_seconds: None,
            access_ttl_seconds: 3600,
        };
        assert_eq!(valid.clone().validated().unwrap().reason, "Security review");
        let mut invalid = valid.clone();
        invalid.absolute_ttl_seconds += 1;
        assert!(invalid.validated().is_err());
        let mut invalid = valid.clone();
        invalid.idle_ttl_seconds = Some(432_001);
        assert!(invalid.validated().is_err());
        let mut invalid = valid.clone();
        invalid.access_ttl_seconds = 3601;
        assert!(invalid.validated().is_err());
        let mut invalid = valid.clone();
        invalid.request_id = uuid::Uuid::nil();
        assert!(invalid.validated().is_err());
        let mut invalid = valid.clone();
        invalid.expected_version = i64::MAX;
        assert!(invalid.validated().is_err());
        for reason in [" ", "spoofed\nreason", "reason\u{0}value"] {
            let mut invalid = valid.clone();
            invalid.reason = reason.into();
            assert!(invalid.validated().is_err());
        }
        let mut invalid = valid;
        invalid.reason = "x".repeat(1001);
        assert!(invalid.validated().is_err());
    }
}
