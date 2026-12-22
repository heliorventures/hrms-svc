//! Deterministic candidate generation for tenant-scoped business master codes.
//!
//! Allocation and uniqueness enforcement belong to each domain's database writer.

use crate::{KabiPayError, KabiPayResult};
use sha2::{Digest, Sha256};

fn name_fingerprint(name: &str) -> String {
    Sha256::digest(name.trim().to_uppercase().as_bytes())
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02X}"))
        .collect()
}

/// Build a candidate from a name. Ordinal 0 is the base; later ordinals append
/// `_2`, `_3`, etc. Names containing discarded Unicode use a name-derived hash;
/// truncated long names retain a hash when space permits. This avoids exhausting
/// the collision retry budget for distinct Unicode or common-prefix names.
/// Database uniqueness remains
/// authoritative, including case and soft-deleted rows.
///
/// # Errors
/// Returns a validation error for blank/control-containing names or when the
/// maximum cannot fit both a base character and the requested suffix.
pub fn master_code_candidate(name: &str, ordinal: u32, max_chars: usize) -> KabiPayResult<String> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(KabiPayError::Validation(
            "master name must be nonblank and contain no control characters".into(),
        ));
    }
    let suffix = if ordinal == 0 {
        String::new()
    } else {
        format!("_{}", u64::from(ordinal) + 1)
    };
    let available = max_chars
        .checked_sub(suffix.len())
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            KabiPayError::Validation("master code length cannot accommodate suffix".into())
        })?;
    let mut base = String::new();
    let mut separator = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if separator && !base.is_empty() {
                base.push('_');
            }
            base.push(ch.to_ascii_uppercase());
            separator = false;
        } else {
            separator = true;
        }
    }
    if base.is_empty() {
        base = format!("MASTER_{}", name_fingerprint(name));
    } else if (base.len() > available
        || name.chars().any(|ch| !ch.is_ascii() && !ch.is_whitespace()))
        && available >= 10
    {
        base.truncate(available - 9);
        while base.ends_with('_') {
            base.pop();
        }
        base.push('_');
        base.push_str(&name_fingerprint(name));
    }
    base.truncate(available);
    while base.ends_with('_') {
        base.pop();
    }
    if base.is_empty() {
        return Err(KabiPayError::Validation(
            "master code length is too short".into(),
        ));
    }
    base.push_str(&suffix);
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::master_code_candidate;

    #[test]
    fn normalizes_and_reserves_suffix_space() {
        assert_eq!(
            master_code_candidate("  sales & ops  ", 0, 50).unwrap(),
            "SALES_OPS"
        );
        assert_eq!(
            master_code_candidate("sales & ops", 1, 8).unwrap(),
            "SALES_2"
        );
        assert_eq!(
            master_code_candidate("Sales", 0, 50).unwrap(),
            master_code_candidate("sales", 0, 50).unwrap()
        );
    }

    #[test]
    fn handles_unicode_punctuation_and_invalid_lengths() {
        assert!(master_code_candidate("東京", 0, 50)
            .unwrap()
            .starts_with("MASTER_"));
        assert!(master_code_candidate("!!!", 1, 50).unwrap().ends_with("_2"));
        assert!(master_code_candidate("café", 0, 50)
            .unwrap()
            .starts_with("CAF_"));
        assert!(master_code_candidate(" ", 0, 50).is_err());
        assert!(master_code_candidate("bad\nname", 0, 50).is_err());
        assert!(master_code_candidate("name", 1, 2).is_err());
    }

    #[test]
    fn distinct_unicode_and_long_names_do_not_share_one_retry_namespace() {
        let unicode: std::collections::HashSet<_> = (0..150)
            .map(|i| {
                master_code_candidate(
                    &format!("部署{}", char::from_u32(0x4e00 + i).unwrap()),
                    0,
                    30,
                )
                .unwrap()
            })
            .collect();
        assert_eq!(unicode.len(), 150);
        // These are the actual semantic-prefix inputs used by leave/payroll.
        for prefix in ["LEAVE_TYPE_", "SALARY_COMPONENT_", "Project "] {
            let candidates: std::collections::HashSet<_> = (0..150)
                .map(|i| {
                    master_code_candidate(
                        &format!("{prefix}部署{}", char::from_u32(0x4e00 + i).unwrap()),
                        0,
                        50,
                    )
                    .unwrap()
                })
                .collect();
            assert_eq!(candidates.len(), 150);
            assert!(candidates.iter().all(|code| code.len() <= 50));
        }
        let first = master_code_candidate(
            "An identical very long project prefix with a different ending A",
            0,
            30,
        )
        .unwrap();
        let second = master_code_candidate(
            "An identical very long project prefix with a different ending B",
            0,
            30,
        )
        .unwrap();
        assert_ne!(first, second);
        assert!(first.len() <= 30 && second.len() <= 30);
    }
}
