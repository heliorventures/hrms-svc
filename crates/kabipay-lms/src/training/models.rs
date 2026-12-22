use chrono::{DateTime, NaiveDate, Utc};
use sea_orm::FromQueryResult;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize, FromQueryResult)]
pub struct Programme {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub programme_id: Uuid,
    pub version: i64,
    pub title: String,
    pub mode: String,
    pub published_by: Uuid,
    pub published_at: DateTime<Utc>,
    pub reason: String,
    pub request_id: Uuid,
}
#[derive(Clone, Debug, Deserialize, Serialize, FromQueryResult)]
pub struct Step {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub programme_version_id: Uuid,
    pub ordinal: i32,
    pub task_id: String,
    pub content_version: String,
    pub required: bool,
    pub content_snapshot: serde_json::Value,
}
#[derive(Clone, Debug, Deserialize, Serialize, FromQueryResult)]
pub struct Assignment {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub employee_id: Uuid,
    pub programme_version_id: Uuid,
    pub mode: String,
    pub due_date: Option<NaiveDate>,
    pub planned_start_at: Option<DateTime<Utc>>,
    pub planned_end_at: Option<DateTime<Utc>>,
    pub facilitator_user_id: Option<Uuid>,
    pub status: String,
    pub revision: i64,
    pub assigned_by: Uuid,
    pub assigned_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
#[derive(Clone, Debug, Deserialize, Serialize, FromQueryResult)]
pub struct Progress {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub assignment_id: Uuid,
    pub programme_version_id: Uuid,
    pub step_id: Uuid,
    pub assignment_revision: i64,
    pub kind: String,
    pub actor_user_id: Uuid,
    pub evidence: String,
    pub request_id: Uuid,
    pub completed_at: DateTime<Utc>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CommandResult {
    pub request_id: Uuid,
    pub replayed: bool,
    pub programme_id: Option<Uuid>,
    pub programme_version_id: Option<Uuid>,
    pub assignment_ids: Vec<Uuid>,
    pub progress_id: Option<Uuid>,
    pub accepted_revision: Option<i64>,
}
impl CommandResult {
    pub fn new(request_id: Uuid) -> Self {
        Self {
            request_id,
            replayed: false,
            programme_id: None,
            programme_version_id: None,
            assignment_ids: Vec::new(),
            progress_id: None,
            accepted_revision: None,
        }
    }
}
