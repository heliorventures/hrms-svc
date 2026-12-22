use async_graphql::InputObject;
use serde::Serialize;

#[derive(Clone, InputObject, Serialize)]
pub struct TrainingStepInput {
    pub task_id: String,
    pub content_version: String,
    pub required: bool,
}
#[derive(Clone, InputObject, Serialize)]
pub struct PublishTrainingProgrammeInput {
    pub programme_id: Option<String>,
    pub expected_version: i32,
    pub title: String,
    pub mode: String,
    pub steps: Vec<TrainingStepInput>,
    pub reason: String,
    pub request_id: String,
}
#[derive(Clone, InputObject, Serialize)]
pub struct TrainingArrangementInput {
    pub due_date: Option<String>,
    pub planned_start_at: Option<String>,
    pub planned_end_at: Option<String>,
    pub facilitator_user_id: Option<String>,
}
#[derive(Clone, InputObject, Serialize)]
pub struct AssignTrainingProgrammeInput {
    pub programme_version_id: String,
    pub employee_ids: Vec<String>,
    pub arrangement: TrainingArrangementInput,
    pub reason: String,
    pub request_id: String,
}
#[derive(Clone, InputObject, Serialize)]
pub struct ArrangeTrainingAssignmentInput {
    pub assignment_id: String,
    pub expected_revision: i32,
    pub arrangement: TrainingArrangementInput,
    pub reason: String,
    pub request_id: String,
}
#[derive(Clone, InputObject, Serialize)]
pub struct CancelTrainingAssignmentInput {
    pub assignment_id: String,
    pub expected_revision: i32,
    pub reason: String,
    pub request_id: String,
}
#[derive(Clone, InputObject, Serialize)]
pub struct CompleteTrainingStepInput {
    pub assignment_id: String,
    pub expected_revision: i32,
    pub step_id: String,
    pub acknowledged: bool,
    pub evidence: String,
    pub request_id: String,
}
