//! Authoritative probation admission facts, preview and reviewed correction.
use crate::services::probation_facts as service;
use async_graphql::{Context, InputObject, Result, SimpleObject, ID};
use chrono::NaiveDate;
use kabipay_common::{
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};
use sea_orm::TransactionTrait;
use uuid::Uuid;

#[derive(SimpleObject)]
pub struct ProbationAdmissionFacts {
    admission_id: ID,
    employee_revision: i32,
    facts_revision: i32,
    case_revision: Option<i32>,
    date_of_joining: NaiveDate,
    employment_type: Option<String>,
    current_result: String,
    policy_id: ID,
    policy_version: i32,
    applicability_mode: String,
    employment_types: Vec<String>,
    joining_date_locked: bool,
}
#[derive(InputObject)]
pub struct ProbationAdmissionFactsPreviewInput {
    employee_id: ID,
    expected_employee_revision: i32,
    expected_facts_revision: i32,
    expected_admission_id: ID,
    expected_case_revision: Option<i32>,
    date_of_joining: NaiveDate,
    employment_type: Option<String>,
}
#[derive(SimpleObject)]
pub struct ProbationAdmissionFactsPreview {
    admission_id: ID,
    employee_revision: i32,
    facts_revision: i32,
    case_revision: Option<i32>,
    policy_id: ID,
    policy_version: i32,
    applicability_mode: String,
    employment_types: Vec<String>,
    current_date_of_joining: NaiveDate,
    current_employment_type: Option<String>,
    current_result: String,
    proposed_required: bool,
    baseline_eligible_from: Option<NaiveDate>,
    retained_eligible_from: Option<NaiveDate>,
    required_retained: bool,
    joining_date_locked: bool,
}
#[derive(InputObject)]
pub struct ReviewProbationAdmissionFactsInput {
    employee_id: ID,
    expected_employee_revision: i32,
    expected_facts_revision: i32,
    expected_admission_id: ID,
    expected_case_revision: Option<i32>,
    date_of_joining: NaiveDate,
    employment_type: Option<String>,
    reason: String,
    acknowledge_required_retained: bool,
}
fn parse(id: &ID) -> Result<Uuid> {
    Uuid::parse_str(id.as_str())
        .map_err(|_| KabiPayError::Validation("invalid identifier".into()).into_graphql())
}
fn result(snapshot: &service::Snapshot) -> String {
    if snapshot.required {
        "REQUIRED"
    } else {
        "NOT_APPLICABLE"
    }
    .into()
}

pub async fn read(ctx: &Context<'_>, employee_id: ID) -> Result<Option<ProbationAdmissionFacts>> {
    super::scope::require_exact_all_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let tx = db
        .begin()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    let snapshot = service::load(&tx, tenant, actor, parse(&employee_id)?)
        .await
        .map_err(KabiPayError::into_graphql)?;
    tx.commit()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    Ok(snapshot.map(|s| ProbationAdmissionFacts {
        admission_id: ID(s.admission_id.to_string()),
        employee_revision: s.employee_revision,
        facts_revision: s.facts_revision,
        case_revision: s.case_revision,
        date_of_joining: s.joining,
        employment_type: s.employment_type.clone(),
        current_result: result(&s),
        policy_id: ID(s.policy_id.to_string()),
        policy_version: s.policy_version,
        applicability_mode: s.mode,
        employment_types: s.types,
        joining_date_locked: s.joining_locked,
    }))
}

pub async fn preview(
    ctx: &Context<'_>,
    input: ProbationAdmissionFactsPreviewInput,
) -> Result<ProbationAdmissionFactsPreview> {
    super::scope::require_exact_all_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let tx = db
        .begin()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    let s = service::load(&tx, tenant, actor, parse(&input.employee_id)?)
        .await
        .map_err(KabiPayError::into_graphql)?
        .ok_or_else(|| KabiPayError::Conflict("admission not found".into()).into_graphql())?;
    if s.admission_id != parse(&input.expected_admission_id)?
        || s.employee_revision != input.expected_employee_revision
        || s.facts_revision != input.expected_facts_revision
        || s.case_revision != input.expected_case_revision
    {
        return Err(
            KabiPayError::Conflict("probation facts changed; refresh the review".into())
                .into_graphql(),
        );
    }
    let proposed = service::propose(
        &tx,
        &s,
        input.date_of_joining,
        input.employment_type.as_deref(),
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    tx.commit()
        .await
        .map_err(KabiPayError::from)
        .map_err(KabiPayError::into_graphql)?;
    Ok(ProbationAdmissionFactsPreview {
        admission_id: ID(s.admission_id.to_string()),
        employee_revision: s.employee_revision,
        facts_revision: s.facts_revision,
        case_revision: s.case_revision,
        policy_id: ID(s.policy_id.to_string()),
        policy_version: s.policy_version,
        applicability_mode: s.mode.clone(),
        employment_types: s.types.clone(),
        current_date_of_joining: s.joining,
        current_employment_type: s.employment_type.clone(),
        current_result: result(&s),
        proposed_required: proposed.required,
        baseline_eligible_from: proposed.baseline,
        retained_eligible_from: proposed.eligible,
        required_retained: proposed.retained,
        joining_date_locked: s.joining_locked,
    })
}

pub async fn review(ctx: &Context<'_>, input: ReviewProbationAdmissionFactsInput) -> Result<ID> {
    super::scope::require_exact_all_scope(ctx, "employee:probation_manage")?;
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let db = tenant_db(ctx, tenant).await?;
    let today = super::probation_workflow::today(ctx, tenant).await?;
    let id = service::review(
        &db,
        tenant,
        actor,
        service::ReviewInput {
            employee: parse(&input.employee_id)?,
            expected_admission: parse(&input.expected_admission_id)?,
            expected_employee_revision: input.expected_employee_revision,
            expected_facts_revision: input.expected_facts_revision,
            expected_case_revision: input.expected_case_revision,
            joining: input.date_of_joining,
            employment_type: input.employment_type.as_deref(),
            reason: &input.reason,
            acknowledge_retained: input.acknowledge_required_retained,
        },
        today,
    )
    .await
    .map_err(KabiPayError::into_graphql)?;
    Ok(ID(id.to_string()))
}
