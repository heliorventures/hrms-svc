//! Reviewed changes to facts bound to a new-hire probation decision.
use chrono::{Duration, NaiveDate};
use kabipay_common::{context::ScopeType, KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, QueryResult, Statement,
    TransactionTrait,
};
use uuid::Uuid;

fn conflict(message: &str) -> KabiPayError {
    KabiPayError::Conflict(message.into())
}
fn sql(text: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, text, values)
}

pub struct Snapshot {
    pub employee_id: Uuid,
    pub admission_id: Uuid,
    pub employee_revision: i32,
    pub facts_revision: i32,
    pub case_id: Option<Uuid>,
    pub case_revision: Option<i32>,
    pub case_state: Option<String>,
    pub case_workflow: Option<Uuid>,
    pub policy_id: Uuid,
    pub policy_version: i32,
    pub mode: String,
    pub types: Vec<String>,
    pub duration: i32,
    pub joining: NaiveDate,
    pub employment_type: Option<String>,
    pub required: bool,
    pub joining_locked: bool,
    pub baseline: Option<NaiveDate>,
    pub eligible: Option<NaiveDate>,
}

pub struct Proposal {
    pub required: bool,
    pub retained: bool,
    pub baseline: Option<NaiveDate>,
    pub eligible: Option<NaiveDate>,
}

pub async fn load(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    employee: Uuid,
) -> KabiPayResult<Option<Snapshot>> {
    tx.execute(sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        vec![format!("company-account-admin:{tenant}").into()],
    ))
    .await?;
    super::probation_authority::require_actor(
        tx,
        tenant,
        actor,
        employee,
        "probation_manage",
        ScopeType::All,
    )
    .await?;
    let row: Option<QueryResult> = tx.query_one(sql(
        "SELECT e.probation_revision,e.probation_fact_revision,e.date_of_joining,e.employment_type,e.probation_classification,e.confirmation_provenance,a.id AS admission_id,p.id AS policy_id,p.version,p.applicability_mode,p.employment_types,p.duration_months FROM employee e JOIN probation_admission a ON a.tenant_id=e.tenant_id AND a.employee_id=e.id JOIN probation_policy_version p ON p.tenant_id=a.tenant_id AND p.id=COALESCE((SELECT c.policy_id FROM probation_case_revision c WHERE c.tenant_id=e.tenant_id AND c.employee_id=e.id AND e.probation_classification='REQUIRED' ORDER BY c.revision DESC LIMIT 1),a.policy_id) WHERE e.tenant_id=$1 AND e.id=$2 AND NOT e.is_deleted AND a.result<>'HISTORICAL_UNKNOWN' FOR UPDATE OF e",
        vec![tenant.into(), employee.into()])).await?;
    let Some(row) = row else { return Ok(None) };
    let case = tx.query_one(sql("SELECT id,revision,state,workflow_instance_id,baseline_eligible_from,eligible_from FROM probation_case_revision WHERE tenant_id=$1 AND employee_id=$2 ORDER BY revision DESC LIMIT 1 FOR UPDATE", vec![tenant.into(),employee.into()])).await?;
    let get_case = |field: &str| -> KabiPayResult<Option<Uuid>> {
        case.as_ref()
            .map(|row| row.try_get("", field))
            .transpose()
            .map_err(Into::into)
    };
    Ok(Some(Snapshot {
        employee_id: employee,
        admission_id: row.try_get("", "admission_id")?,
        employee_revision: row.try_get("", "probation_revision")?,
        facts_revision: row.try_get("", "probation_fact_revision")?,
        case_id: get_case("id")?,
        case_workflow: case
            .as_ref()
            .map(|v| v.try_get::<Option<Uuid>>("", "workflow_instance_id"))
            .transpose()?
            .flatten(),
        case_revision: case
            .as_ref()
            .map(|v| v.try_get("", "revision"))
            .transpose()?,
        case_state: case.as_ref().map(|v| v.try_get("", "state")).transpose()?,
        baseline: case
            .as_ref()
            .map(|v| v.try_get("", "baseline_eligible_from"))
            .transpose()?,
        eligible: case
            .as_ref()
            .map(|v| v.try_get("", "eligible_from"))
            .transpose()?,
        policy_id: row.try_get("", "policy_id")?,
        policy_version: row.try_get("", "version")?,
        mode: row.try_get("", "applicability_mode")?,
        types: serde_json::from_value(row.try_get("", "employment_types")?)
            .map_err(|_| conflict("invalid stored applicability"))?,
        duration: row.try_get("", "duration_months")?,
        joining: row.try_get("", "date_of_joining")?,
        employment_type: row.try_get("", "employment_type")?,
        required: row.try_get::<String>("", "probation_classification")? == "REQUIRED",
        joining_locked: row.try_get::<String>("", "confirmation_provenance")? == "HR_CONFIRMED",
    }))
}

pub async fn propose(
    tx: &DatabaseTransaction,
    snapshot: &Snapshot,
    joining: NaiveDate,
    employment_type: Option<&str>,
) -> KabiPayResult<Proposal> {
    if snapshot.joining_locked && joining != snapshot.joining {
        return Err(conflict(
            "joining date is bound to finalized confirmation and leave history",
        ));
    }
    let normalized = match (snapshot.mode.as_str(), employment_type) {
        ("EMPLOYMENT_TYPES", Some(value)) => {
            Some(super::probation_applicability::normalize_in_db(tx, value).await?)
        }
        _ => None,
    };
    let applicable = super::probation_applicability::applies(
        &snapshot.mode,
        &snapshot.types,
        normalized.as_deref(),
    )?;
    let required = snapshot.required || applicable;
    let baseline = if required {
        Some(super::probation_policy::eligibility_date(
            joining,
            snapshot.duration as u32,
        )?)
    } else {
        None
    };
    let extension = snapshot
        .eligible
        .zip(snapshot.baseline)
        .map(|(end, base)| end.signed_duration_since(base))
        .unwrap_or(Duration::zero());
    let eligible = baseline
        .map(|date| {
            date.checked_add_signed(extension)
                .ok_or_else(|| conflict("probation date is out of range"))
        })
        .transpose()?;
    Ok(Proposal {
        required,
        retained: snapshot.required && !applicable,
        baseline,
        eligible,
    })
}

async fn apply(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    snapshot: &Snapshot,
    joining: NaiveDate,
    employment_type: Option<&str>,
    reason: &str,
    acknowledge_retained: bool,
    today: NaiveDate,
) -> KabiPayResult<Uuid> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(conflict(
            "a review reason of 1 to 500 characters is required",
        ));
    }
    let proposal = propose(tx, snapshot, joining, employment_type).await?;
    if proposal.retained && !acknowledge_retained {
        return Err(conflict(
            "acknowledge that required probation remains in force",
        ));
    }
    if joining == snapshot.joining && employment_type == snapshot.employment_type.as_deref() {
        return Err(conflict("no probation facts changed"));
    }
    let review_id = Uuid::new_v4();
    tx.execute(sql("INSERT INTO probation_admission_review(id,tenant_id,employee_id,admission_id,employee_revision,facts_revision,case_revision,actor_user_id,reason,old_joining_date,new_joining_date,old_employment_type,new_employment_type,required_retained) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
        vec![review_id.into(),tenant.into(),snapshot.employee_id.into(),snapshot.admission_id.into(),snapshot.employee_revision.into(),snapshot.facts_revision.into(),snapshot.case_revision.into(),actor.into(),reason.into(),snapshot.joining.into(),joining.into(),snapshot.employment_type.clone().into(),employment_type.map(str::to_owned).into(),proposal.retained.into()])).await?;
    let was_open = matches!(
        snapshot.case_state.as_deref(),
        Some("HOD_REVIEW" | "HR_REVIEW" | "BLOCKED")
    );
    if was_open {
        let case = snapshot
            .case_id
            .ok_or_else(|| conflict("open case identity is missing"))?;
        tx.execute(sql("UPDATE probation_case_revision SET state='SUPERSEDED',routing_actor_user_id=$3,routing_reason=$4 WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),case.into(),actor.into(),reason.into()])).await?;
        if let Some(instance) = snapshot.case_workflow {
            tx.execute(sql("UPDATE workflow_instance SET status='CANCELLED',current_step_id=NULL,completed_at=now(),updated_at=now() WHERE tenant_id=$1 AND id=$2 AND status='IN_PROGRESS'",vec![tenant.into(),instance.into()])).await?;
        }
    }
    if !snapshot.required && proposal.required {
        tx.execute(sql(
            "SELECT set_config('kabipay.employee_actor',$1,true)",
            vec![
                serde_json::json!({"kind":"LOCAL_USER","local_user_id":actor})
                    .to_string()
                    .into(),
            ],
        ))
        .await?;
    }
    let status = if !snapshot.required && proposal.required {
        Some("PROBATION")
    } else {
        None
    };
    let end = if proposal.required && !snapshot.joining_locked {
        proposal
            .eligible
            .and_then(|d| d.checked_sub_signed(Duration::days(1)))
    } else {
        None
    };
    let row = tx.query_one(sql("UPDATE employee SET date_of_joining=$3,employment_type=$4,status=COALESCE($5,status),probation_end_date=CASE WHEN $6 THEN $7 ELSE probation_end_date END,updated_at=now() WHERE tenant_id=$1 AND id=$2 RETURNING probation_revision",vec![tenant.into(),snapshot.employee_id.into(),joining.into(),employment_type.map(str::to_owned).into(),status.into(),(!snapshot.joining_locked && proposal.required).into(),end.into()])).await?.ok_or_else(|| conflict("employee disappeared during review"))?;
    if proposal.required && !snapshot.joining_locked {
        super::probation_case::open_case(
            tx,
            tenant,
            Some(actor),
            snapshot.employee_id,
            row.try_get("", "probation_revision")?,
            today,
            Some(snapshot.policy_id),
            Some(snapshot.admission_id),
        )
        .await?;
    }
    Ok(review_id)
}

pub struct ReviewInput<'a> {
    pub employee: Uuid,
    pub expected_admission: Uuid,
    pub expected_employee_revision: i32,
    pub expected_facts_revision: i32,
    pub expected_case_revision: Option<i32>,
    pub joining: NaiveDate,
    pub employment_type: Option<&'a str>,
    pub reason: &'a str,
    pub acknowledge_retained: bool,
}

pub async fn review(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    input: ReviewInput<'_>,
    today: NaiveDate,
) -> KabiPayResult<Uuid> {
    let tx = db.begin().await?;
    tx.execute(sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        vec![format!("company-account-admin:{tenant}").into()],
    ))
    .await?;
    let snapshot = load(&tx, tenant, actor, input.employee)
        .await?
        .ok_or_else(|| conflict("a reviewed admission was not found"))?;
    if snapshot.admission_id != input.expected_admission
        || snapshot.employee_revision != input.expected_employee_revision
        || snapshot.facts_revision != input.expected_facts_revision
        || snapshot.case_revision != input.expected_case_revision
    {
        return Err(conflict("probation facts changed; refresh the review"));
    }
    let id = apply(
        &tx,
        tenant,
        actor,
        &snapshot,
        input.joining,
        input.employment_type,
        input.reason,
        input.acknowledge_retained,
        today,
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}
