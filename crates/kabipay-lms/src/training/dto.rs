use super::{models, registry};

#[derive(SimpleObject)]
pub struct TrainingPersonDto {
    pub employee_id: String,
    pub user_id: String,
    pub employee_code: String,
    pub full_name: String,
}
use async_graphql::{Json, SimpleObject};
use serde_json::Value;

#[derive(SimpleObject)]
pub struct TrainingMediaDto {
    pub version: String,
    pub src: String,
    pub caption_src: String,
    pub transcript: Vec<String>,
    pub duration_seconds: f64,
    pub language: String,
    pub disclosure: String,
    pub recorded_at: String,
}
impl From<registry::MediaVersion> for TrainingMediaDto {
    fn from(value: registry::MediaVersion) -> Self {
        Self {
            version: value.version,
            src: value.src,
            caption_src: value.caption_src,
            transcript: value.transcript,
            duration_seconds: value.duration_seconds,
            language: value.language,
            disclosure: value.disclosure,
            recorded_at: value.recorded_at,
        }
    }
}
#[derive(SimpleObject)]
pub struct TrainingTaskDto {
    pub id: String,
    pub title: String,
    pub module_code: String,
    pub route: String,
    pub access_review_required: bool,
    pub required_permissions: Json<Value>,
    pub versions: Vec<TrainingMediaDto>,
}
#[derive(SimpleObject)]
pub struct TrainingStepDto {
    pub id: String,
    pub title: String,
    pub ordinal: i32,
    pub task_id: String,
    pub content_version: String,
    pub required: bool,
    pub media: Option<TrainingMediaDto>,
    pub unavailable_reason: Option<String>,
}
#[derive(SimpleObject)]
pub struct TrainingProgrammeDto {
    pub id: String,
    pub programme_id: String,
    pub code: String,
    pub version: i32,
    pub title: String,
    pub mode: String,
    pub published_at: String,
    pub steps: Vec<TrainingStepDto>,
}
#[derive(SimpleObject)]
pub struct TrainingProgressDto {
    pub id: String,
    pub step_id: String,
    pub kind: String,
    pub actor_user_id: String,
    pub evidence: String,
    pub completed_at: String,
}
impl From<models::Progress> for TrainingProgressDto {
    fn from(value: models::Progress) -> Self {
        Self {
            id: value.id.to_string(),
            step_id: value.step_id.to_string(),
            kind: value.kind,
            actor_user_id: value.actor_user_id.to_string(),
            evidence: value.evidence,
            completed_at: value.completed_at.to_rfc3339(),
        }
    }
}
#[derive(SimpleObject)]
pub struct TrainingAssignmentDto {
    pub id: String,
    pub employee_id: String,
    pub employee_label: String,
    pub revision: i32,
    pub status: String,
    pub due_date: Option<String>,
    pub planned_start_at: Option<String>,
    pub planned_end_at: Option<String>,
    pub facilitator_user_id: Option<String>,
    pub facilitator_label: Option<String>,
    pub assigned_at: String,
    pub required_count: i32,
    pub completed_required_count: i32,
    pub programme: TrainingProgrammeDto,
    pub progress: Vec<TrainingProgressDto>,
}
#[derive(SimpleObject)]
pub struct TrainingCommandResult {
    pub request_id: String,
    pub replayed: bool,
    pub programme_id: Option<String>,
    pub programme_version_id: Option<String>,
    pub assignment_ids: Vec<String>,
    pub progress_id: Option<String>,
    pub accepted_revision: Option<i32>,
}
impl From<models::CommandResult> for TrainingCommandResult {
    fn from(value: models::CommandResult) -> Self {
        Self {
            request_id: value.request_id.to_string(),
            replayed: value.replayed,
            programme_id: value.programme_id.map(|id| id.to_string()),
            programme_version_id: value.programme_version_id.map(|id| id.to_string()),
            assignment_ids: value
                .assignment_ids
                .into_iter()
                .map(|id| id.to_string())
                .collect(),
            progress_id: value.progress_id.map(|id| id.to_string()),
            accepted_revision: value.accepted_revision.map(|revision| revision as i32),
        }
    }
}
