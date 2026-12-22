//! Embedded verified media only. A coverage gap can never become a published step.
use super::authority::Authority;
use kabipay_common::{KabiPayError, KabiPayResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, sync::OnceLock};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequirement {
    pub code: String,
    pub scopes: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaVersion {
    pub version: String,
    pub src: String,
    pub caption_src: String,
    pub transcript: Vec<String>,
    pub duration_seconds: f64,
    pub language: String,
    pub disclosure: String,
    pub recorded_at: String,
    pub source_run: String,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    pub module_code: String,
    pub route: String,
    pub required_permissions: Vec<PermissionRequirement>,
    #[serde(default)]
    pub access_review_required: bool,
    pub versions: Vec<MediaVersion>,
}
pub struct Registry {
    pub tasks: Vec<Task>,
    raw: Vec<Value>,
}
fn invalid() -> KabiPayError {
    KabiPayError::Validation("verified training media registry is invalid or unavailable".into())
}
fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn bounded(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max && !value.chars().any(char::is_control)
}
fn media_valid(version: &MediaVersion) -> bool {
    digest(&version.version)
        && version.src == format!("/video-guides/assets/{}.mp4", version.version)
        && version
            .caption_src
            .strip_prefix("/video-guides/assets/")
            .and_then(|src| src.strip_suffix(".vtt"))
            .is_some_and(digest)
        && !version.transcript.is_empty()
        && version.transcript.len() <= 200
        && version.transcript.iter().all(|line| bounded(line, 2000))
        && version.duration_seconds > 0.0
        && version.duration_seconds <= 60.0
        && version.language == "en"
        && bounded(&version.disclosure, 500)
        && bounded(&version.source_run, 100)
        && chrono::DateTime::parse_from_rfc3339(&version.recorded_at).is_ok()
}
impl Registry {
    pub fn parse(source: &str) -> KabiPayResult<Self> {
        let root: Value = serde_json::from_str(source)?;
        if root["schemaVersion"] != 1 {
            return Err(invalid());
        }
        let raw = root["tasks"]
            .as_array()
            .filter(|tasks| !tasks.is_empty() && tasks.len() <= 10000)
            .ok_or_else(invalid)?
            .clone();
        let tasks: Vec<Task> = raw
            .iter()
            .cloned()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()?;
        let mut ids = HashSet::new();
        for task in &tasks {
            if !bounded(&task.id, 160)
                || !ids.insert(&task.id)
                || !bounded(&task.title, 255)
                || !bounded(&task.module_code, 50)
                || !task.route.starts_with('/')
                || !bounded(&task.route, 500)
                || task.route.starts_with("//")
                || task.route.contains('\\')
                || task.required_permissions.len() > 30
                || (task.access_review_required && !task.versions.is_empty())
            {
                return Err(invalid());
            }
            for requirement in &task.required_permissions {
                if !bounded(&requirement.code, 100)
                    || requirement.code.split(':').count() != 2
                    || requirement.scopes.is_empty()
                    || !requirement.scopes.iter().all(|scope| {
                        matches!(scope.as_str(), "SELF" | "TEAM" | "DEPARTMENT" | "ALL")
                    })
                {
                    return Err(invalid());
                }
            }
            let mut versions = HashSet::new();
            if !task
                .versions
                .iter()
                .all(|version| media_valid(version) && versions.insert(&version.version))
            {
                return Err(invalid());
            }
        }
        Ok(Self { tasks, raw })
    }
    pub fn snapshot(&self, id: &str, version: &str) -> KabiPayResult<Value> {
        let index = self
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or_else(invalid)?;
        let task = &self.tasks[index];
        if task.access_review_required {
            return Err(invalid());
        }
        let position = task
            .versions
            .iter()
            .position(|media| media.version == version)
            .ok_or_else(invalid)?;
        let mut snapshot = self.raw[index].clone();
        snapshot["versions"] = serde_json::json!([self.raw[index]["versions"][position].clone()]);
        Ok(snapshot)
    }
    pub fn pinned(
        &self,
        snapshot: &Value,
        task_id: &str,
        version: &str,
        authority: &Authority,
        modules: &(dyn Fn(&str) -> bool + Sync),
    ) -> KabiPayResult<Option<MediaVersion>> {
        let pinned: Task = serde_json::from_value(snapshot.clone())?;
        let Some(current) = self.tasks.iter().find(|task| task.id == task_id) else {
            return Ok(None);
        };
        if pinned.id != task_id
            || pinned.versions.len() != 1
            || pinned.versions[0].version != version
            || !media_valid(&pinned.versions[0])
            || current.access_review_required
            || !current
                .versions
                .iter()
                .any(|media| media.version == version)
            || !allowed(&pinned, authority, modules)
            || !allowed(current, authority, modules)
        {
            return Ok(None);
        }
        Ok(pinned.versions.into_iter().next())
    }
}
pub fn allowed(
    task: &Task,
    authority: &Authority,
    modules: &(dyn Fn(&str) -> bool + Sync),
) -> bool {
    !task.access_review_required
        && modules(&task.module_code)
        && task.required_permissions.iter().all(|requirement| {
            authority
                .scopes
                .get(&requirement.code)
                .is_some_and(|scope| {
                    requirement
                        .scopes
                        .iter()
                        .any(|candidate| candidate == scope.to_wire())
                })
        })
}
pub fn current() -> KabiPayResult<&'static Registry> {
    static REGISTRY: OnceLock<Result<Registry, String>> = OnceLock::new();
    match REGISTRY.get_or_init(|| {
        Registry::parse(include_str!("../../data/training-media.json"))
            .map_err(|error| error.to_string())
    }) {
        Ok(registry) => Ok(registry),
        Err(_) => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_registry_has_actual_published_media_and_unplayable_gaps() {
        let registry = current().unwrap();
        assert!(registry.tasks.iter().any(|task| !task.versions.is_empty()));
        let gap = registry
            .tasks
            .iter()
            .find(|task| task.versions.is_empty())
            .unwrap();
        assert!(registry.snapshot(&gap.id, &"a".repeat(64)).is_err());
        let task = registry
            .tasks
            .iter()
            .find(|task| !task.versions.is_empty())
            .unwrap();
        assert!(registry
            .snapshot(&task.id, &task.versions[0].version)
            .is_ok());
        assert!(registry.snapshot(&task.id, &"0".repeat(64)).is_err());
    }
    #[test]
    fn missing_captions_and_access_review_media_are_rejected() {
        let source = include_str!("../../data/training-media.json");
        let mut json: Value = serde_json::from_str(source).unwrap();
        let task = json["tasks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|task| !task["versions"].as_array().unwrap().is_empty())
            .unwrap();
        task["versions"][0]["captionSrc"] = "".into();
        assert!(Registry::parse(&json.to_string()).is_err());
        let mut json: Value = serde_json::from_str(source).unwrap();
        let task = json["tasks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|task| !task["versions"].as_array().unwrap().is_empty())
            .unwrap();
        task["accessReviewRequired"] = true.into();
        assert!(Registry::parse(&json.to_string()).is_err());
    }
    #[test]
    fn pinned_material_never_grants_current_business_access() {
        let registry = current().unwrap();
        let task = registry
            .tasks
            .iter()
            .find(|task| !task.versions.is_empty() && !task.required_permissions.is_empty())
            .unwrap();
        let version = &task.versions[0].version;
        let mut snapshot = registry.snapshot(&task.id, version).unwrap();
        snapshot["requiredPermissions"] = serde_json::json!([]);
        let authority = Authority {
            employee_id: None,
            scopes: Default::default(),
        };
        assert!(registry
            .pinned(&snapshot, &task.id, version, &authority, &|_| true)
            .unwrap()
            .is_none());
        assert!(registry
            .pinned(&snapshot, &task.id, version, &authority, &|_| false)
            .unwrap()
            .is_none());
    }
}
