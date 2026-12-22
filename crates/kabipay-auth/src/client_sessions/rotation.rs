use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use kabipay_common::{KabiPayError, KabiPayResult};
use sha2::Sha256;
use uuid::Uuid;

/// Reproduce a committed replacement after a lost response without storing raw bearer material.
/// Family/token IDs and fixed-width fields prevent ambiguous/domain-crossing inputs.
pub fn retry_refresh_token(
    secret: &[u8],
    previous_raw: &str,
    tenant: Uuid,
    family: Uuid,
    replacement: Uuid,
) -> KabiPayResult<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret)
        .map_err(|_| KabiPayError::Internal("invalid refresh derivation key".into()))?;
    mac.update(b"kabipay-client-refresh-v1\0");
    mac.update(tenant.as_bytes());
    mac.update(family.as_bytes());
    mac.update(replacement.as_bytes());
    mac.update(previous_raw.as_bytes());
    let opaque = hex::encode(mac.finalize().into_bytes());
    Ok(format!("{tenant}.{opaque}"))
}

pub fn retry_allowed(
    consumed_at: DateTime<Utc>,
    now: DateTime<Utc>,
    replacement_active: bool,
) -> bool {
    replacement_active && now >= consumed_at && now < consumed_at + Duration::seconds(30)
}
