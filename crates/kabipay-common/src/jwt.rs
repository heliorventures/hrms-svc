//! JWT encoding / decoding primitives.
//!
//! Two issuers — never interchangeable:
//!   - `kabipay-ops`    → operator plane
//!   - `kabipay-client` → tenant plane
//!
//! These explicit-secret primitives support legacy deployments and fixtures.
//! Production client callers use `client_jwt`, which supports verification-only
//! company-bound RSA keys. Organization company runtimes require RSA mode.

use crate::context::{ClientClaims, OperatorClaims, CLIENT_JWT_ISSUER, OPERATOR_JWT_ISSUER};
use crate::error::{KabiPayError, KabiPayResult};
use chrono::{Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};

/// Encode an operator JWT.
pub fn encode_operator_jwt(claims: &OperatorClaims, secret: &[u8]) -> KabiPayResult<String> {
    let key = EncodingKey::from_secret(secret);
    encode(&Header::default(), claims, &key).map_err(Into::into)
}

/// Encode a client JWT.
pub fn encode_client_jwt(claims: &ClientClaims, secret: &[u8]) -> KabiPayResult<String> {
    let key = EncodingKey::from_secret(secret);
    encode(&Header::default(), claims, &key).map_err(Into::into)
}

/// Decode and validate an operator JWT. Rejects tokens with a non-`kabipay-ops` issuer.
pub fn decode_operator_jwt(token: &str, secret: &[u8]) -> KabiPayResult<OperatorClaims> {
    let mut validation = Validation::default();
    validation.set_issuer(&[OPERATOR_JWT_ISSUER]);
    validation.leeway = 30;
    let key = DecodingKey::from_secret(secret);
    Ok(decode::<OperatorClaims>(token, &key, &validation)?.claims)
}

/// Decode and validate a client JWT. Rejects tokens with a non-`kabipay-client` issuer.
pub fn decode_client_jwt(token: &str, secret: &[u8]) -> KabiPayResult<ClientClaims> {
    let mut validation = Validation::default();
    validation.set_issuer(&[CLIENT_JWT_ISSUER]);
    // Client exp is also an absolute persisted-session boundary.
    validation.leeway = 0;
    let key = DecodingKey::from_secret(secret);
    let claims = decode::<ClientClaims>(token, &key, &validation)?.claims;
    // jsonwebtoken accepts exp == now; the client-session boundary is exclusive.
    if claims.exp <= Utc::now().timestamp() {
        return Err(KabiPayError::Unauthorised);
    }
    Ok(claims)
}

/// Build expiry timestamps consistently.
pub fn expiry_timestamp(ttl_hours: i64) -> i64 {
    (Utc::now() + Duration::hours(ttl_hours)).timestamp()
}

pub fn issued_at_timestamp() -> i64 {
    Utc::now().timestamp()
}

/// Extract the bearer token from `Authorization: Bearer <token>`.
pub fn extract_bearer(auth_header: &str) -> KabiPayResult<&str> {
    auth_header
        .strip_prefix("Bearer ")
        .ok_or(KabiPayError::Unauthorised)
}

/// Read the shared JWT secret from the process environment. Falls back to
/// a well-known dev secret so local `cargo run` keeps working — MUST be
/// overridden in production via `KABIPAY_JWT_SECRET`.
pub fn jwt_secret_from_env() -> Vec<u8> {
    std::env::var("KABIPAY_JWT_SECRET")
        .unwrap_or_else(|_| "dev-only-change-me-in-prod".to_string())
        .into_bytes()
}

#[cfg(test)]
mod session_cutoff_tests {
    use super::*;
    use std::collections::HashMap;
    use uuid::Uuid;

    #[test]
    fn client_expiry_has_no_post_cutoff_grace() {
        let now = Utc::now().timestamp();
        let claims = ClientClaims {
            sub: Uuid::new_v4(), iss: CLIENT_JWT_ISSUER.into(), email: "person@example.test".into(),
            exp: now - 1, iat: now - 60, tenant_id: Uuid::new_v4(), employee_id: None,
            must_change_password: false, roles: vec![], permissions: vec![],
            permission_scopes: HashMap::new(), resource_scopes: HashMap::new(),
        };
        let token = encode_client_jwt(&claims, b"cutoff-test").unwrap();
        assert!(decode_client_jwt(&token, b"cutoff-test").is_err(), "expired client JWT cannot cross the session boundary");
    }

    #[test]
    fn client_expiry_rejects_the_exact_current_second() {
        let now = Utc::now().timestamp();
        let claims = ClientClaims {
            sub: Uuid::new_v4(), iss: CLIENT_JWT_ISSUER.into(), email: "person@example.test".into(),
            exp: now, iat: now - 60, tenant_id: Uuid::new_v4(), employee_id: None,
            must_change_password: false, roles: vec![], permissions: vec![],
            permission_scopes: HashMap::new(), resource_scopes: HashMap::new(),
        };
        let token = encode_client_jwt(&claims, b"cutoff-test").unwrap();
        assert!(decode_client_jwt(&token, b"cutoff-test").is_err(), "JWT exp is an exclusive client cutoff");
    }
}
