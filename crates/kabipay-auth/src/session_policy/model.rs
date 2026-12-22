use crate::client_sessions::policy::SessionPolicy;
use chrono::{DateTime, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolicyValues {
    pub version: i64,
    pub absolute_ttl_seconds: i64,
    pub idle_ttl_seconds: Option<i64>,
    pub access_ttl_seconds: i64,
}

impl From<SessionPolicy> for PolicyValues {
    fn from(policy: SessionPolicy) -> Self {
        Self {
            version: policy.version,
            absolute_ttl_seconds: policy.absolute_ttl_seconds,
            idle_ttl_seconds: policy.idle_ttl_seconds,
            access_ttl_seconds: policy.access_ttl_seconds,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolicyUpdate {
    pub expected_version: i64,
    pub request_id: Uuid,
    pub reason: String,
    pub absolute_ttl_seconds: i64,
    pub idle_ttl_seconds: Option<i64>,
    pub access_ttl_seconds: i64,
}

impl PolicyUpdate {
    pub fn validated(mut self) -> KabiPayResult<Self> {
        self.reason = self.reason.trim().to_owned();
        if self.request_id.is_nil()
            || self.expected_version < 1
            || self.reason.is_empty()
            || self.reason.chars().count() > 1000
            || self.reason.chars().any(char::is_control)
        {
            return Err(KabiPayError::Validation(
                "version, request ID and a plain-text reason of 1..1000 characters are required"
                    .into(),
            ));
        }
        self.next_policy()?;
        Ok(self)
    }

    pub fn next_policy(&self) -> KabiPayResult<SessionPolicy> {
        SessionPolicy {
            version: self
                .expected_version
                .checked_add(1)
                .ok_or_else(|| KabiPayError::Validation("policy version exhausted".into()))?,
            absolute_ttl_seconds: self.absolute_ttl_seconds,
            idle_ttl_seconds: self.idle_ttl_seconds,
            access_ttl_seconds: self.access_ttl_seconds,
        }
        .validate()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRevision {
    pub id: Uuid,
    pub version: i64,
    pub actor_user_id: Uuid,
    pub request_id: Uuid,
    pub reason: String,
    pub before_policy: PolicyValues,
    pub after_policy: PolicyValues,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyView {
    #[serde(flatten)]
    pub policy: PolicyValues,
    pub source: &'static str,
    pub revisions: Vec<PolicyRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_revision: Option<PolicyRevision>,
}
