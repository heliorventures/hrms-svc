use chrono::{DateTime, Duration, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};

pub const MAX_ABSOLUTE_SECONDS: i64 = 432_000;
pub const MAX_ACCESS_SECONDS: i64 = 3_600;

#[derive(Clone, Copy, Debug)]
pub struct SessionPolicy {
    pub version: i64,
    pub absolute_ttl_seconds: i64,
    pub idle_ttl_seconds: Option<i64>,
    pub access_ttl_seconds: i64,
}

impl Default for SessionPolicy {
    fn default() -> Self {
        Self {
            version: 1,
            absolute_ttl_seconds: MAX_ABSOLUTE_SECONDS,
            idle_ttl_seconds: None,
            access_ttl_seconds: MAX_ACCESS_SECONDS,
        }
    }
}

impl SessionPolicy {
    pub fn validate(self) -> KabiPayResult<Self> {
        if self.version < 1
            || !(60..=MAX_ABSOLUTE_SECONDS).contains(&self.absolute_ttl_seconds)
            || !(1..=MAX_ACCESS_SECONDS.min(self.absolute_ttl_seconds))
                .contains(&self.access_ttl_seconds)
            || self
                .idle_ttl_seconds
                .is_some_and(|n| !(60..=self.absolute_ttl_seconds).contains(&n))
        {
            return Err(KabiPayError::Validation(
                "invalid client session policy".into(),
            ));
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SessionWindow {
    pub created_at: DateTime<Utc>,
    pub absolute_expires_at: DateTime<Utc>,
    pub policy: SessionPolicy,
}

impl SessionWindow {
    pub fn new(created_at: DateTime<Utc>, policy: SessionPolicy) -> KabiPayResult<Self> {
        let policy = policy.validate()?;
        let absolute_expires_at = created_at
            .checked_add_signed(Duration::seconds(policy.absolute_ttl_seconds))
            .ok_or(KabiPayError::Unauthorised)?;
        Ok(Self {
            created_at,
            absolute_expires_at,
            policy,
        })
    }

    pub fn refresh_expiry(self, last_activity_at: DateTime<Utc>) -> KabiPayResult<DateTime<Utc>> {
        match self.policy.idle_ttl_seconds {
            Some(idle) => Ok(self.absolute_expires_at.min(
                last_activity_at
                    .checked_add_signed(Duration::seconds(idle))
                    .ok_or(KabiPayError::Unauthorised)?,
            )),
            None => Ok(self.absolute_expires_at),
        }
    }

    pub fn access_expiry(
        self,
        now: DateTime<Utc>,
        last_activity_at: DateTime<Utc>,
        runtime_ttl: i64,
    ) -> KabiPayResult<DateTime<Utc>> {
        let boundary = self.refresh_expiry(last_activity_at)?;
        if now < self.created_at || now >= boundary || runtime_ttl <= 0 {
            return Err(KabiPayError::Unauthorised);
        }
        Ok(boundary.min(
            now.checked_add_signed(Duration::seconds(
                runtime_ttl
                    .min(self.policy.access_ttl_seconds)
                    .min(MAX_ACCESS_SECONDS),
            ))
            .ok_or(KabiPayError::Unauthorised)?,
        ))
    }
}
