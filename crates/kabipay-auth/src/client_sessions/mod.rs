//! Absolute client-session families. Operator session policy is independent.
pub mod policy;
pub(crate) mod repository;
pub mod rotation;
mod service;
pub use service::{
    record_client_activity, revoke_client_family, revoke_user_families, rotate_client_session,
    start_client_session,
};

use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenPair {
    pub access: String,
    pub refresh: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub email: String,
    pub user_id: Uuid,
    pub must_change_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_expires_at: Option<i64>,
}

#[cfg(test)]
mod policy_tests;
#[cfg(test)]
mod rotation_tests;
