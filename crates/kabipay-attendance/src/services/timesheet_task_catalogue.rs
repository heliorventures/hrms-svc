//! Read compatibility for legacy task codes and versioned named catalogues.
use kabipay_common::{KabiPayError, KabiPayResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOption {
    pub code: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct NamedCatalogue {
    version: u32,
    items: Vec<TaskOption>,
}

pub fn decode(value: &str) -> KabiPayResult<Vec<TaskOption>> {
    let json: serde_json::Value = serde_json::from_str(value)
        .map_err(|_| KabiPayError::Validation("invalid task catalogue JSON".into()))?;
    if json.is_array() {
        let codes: Vec<String> = serde_json::from_value(json)
            .map_err(|_| KabiPayError::Validation("invalid legacy task catalogue".into()))?;
        return Ok(codes
            .into_iter()
            .map(|code| TaskOption {
                name: code.clone(),
                code,
            })
            .collect());
    }
    let catalogue: NamedCatalogue = serde_json::from_value(json)
        .map_err(|_| KabiPayError::Validation("invalid named task catalogue".into()))?;
    if catalogue.version != 1 {
        return Err(KabiPayError::Validation(
            "unsupported task catalogue version".into(),
        ));
    }
    Ok(catalogue.items)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_named_catalogues_decode() {
        assert_eq!(
            decode(r#"["DEV","MEET"]"#).unwrap()[0],
            TaskOption {
                code: "DEV".into(),
                name: "DEV".into()
            }
        );
        let items = vec![TaskOption {
            code: "DEV".into(),
            name: "Development".into(),
        }];
        let json = serde_json::to_string(&NamedCatalogue {
            version: 1,
            items: items.clone(),
        })
        .unwrap();
        assert_eq!(decode(&json).unwrap(), items);
        assert!(decode(r#"{"version":2,"items":[]}"#).is_err());
        assert!(decode(r#"[1]"#).is_err());
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;
    #[test]
    fn validates_names_and_retains_task_codes() {
        assert!(validate_name("  ").is_err());
        assert!(validate_name(&"x".repeat(501)).is_err());
        let mut tasks = vec![TaskOption {
            code: "DEV".into(),
            name: "DEV".into(),
        }];
        rename_task(&mut tasks, "DEV", "Development").unwrap();
        assert_eq!(tasks[0].code, "DEV");
        assert_eq!(tasks[0].name, "Development");
        assert!(rename_task(&mut tasks, "MISSING", "Name").is_err());
    }
    #[test]
    fn old_writes_cannot_discard_named_catalogues() {
        assert!(ensure_legacy_write(r#"["DEV"]"#).is_ok());
        assert!(ensure_legacy_write(
            r#"{"version":1,"items":[{"code":"DEV","name":"Development"}]}"#
        )
        .is_err());
    }
}

pub fn validate_name(name: &str) -> KabiPayResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 500 || trimmed.chars().any(char::is_control)
    {
        return Err(KabiPayError::Validation(
            "name must contain 1 to 500 characters without control characters".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn rename_task(items: &mut [TaskOption], code: &str, name: &str) -> KabiPayResult<()> {
    let name = validate_name(name)?;
    let task = items
        .iter_mut()
        .find(|item| item.code == code)
        .ok_or_else(|| KabiPayError::Validation("unknown task code".into()))?;
    task.name = name;
    Ok(())
}

pub fn ensure_legacy_write(value: &str) -> KabiPayResult<()> {
    let json: serde_json::Value = serde_json::from_str(value)
        .map_err(|_| KabiPayError::Validation("invalid task catalogue JSON".into()))?;
    if !json.is_array() {
        return Err(KabiPayError::Conflict(
            "legacy task list writes are disabled for named catalogues".into(),
        ));
    }
    decode(value)?;
    Ok(())
}

pub fn encode(items: Vec<TaskOption>) -> KabiPayResult<String> {
    serde_json::to_string(&NamedCatalogue { version: 1, items }).map_err(KabiPayError::from)
}
