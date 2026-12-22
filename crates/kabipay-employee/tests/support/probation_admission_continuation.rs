//! Separate, receipt-bound acceptance of denied-write snapshots and stale decisions.
use super::*;
use std::io::Write;

async fn business_snapshot(owner: &DatabaseConnection) -> Result<Value> {
    let tables = [
        "employee",
        "probation_admission",
        "probation_case_revision",
        "probation_admission_review",
        "workflow_instance",
        "workflow_action",
        "employee_probation_audit",
        "employee_code_audit",
        "employee_create_receipt",
        "employee_code_policy",
        "probation_outcome_event",
        "prejoining_event",
    ];
    let mut result = serde_json::Map::new();
    for table in tables {
        // Fixed source literals only; this is owner-side evidence, not a runtime query.
        let query = format!("SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text),'[]'::jsonb) AS value FROM {table} t");
        let rows: Value = owner
            .query_one(sql(&query, vec![]))
            .await?
            .context("business snapshot missing")?
            .try_get("", "value")?;
        result.insert(table.into(), rows);
    }
    Ok(Value::Object(result))
}

fn assert_original_rows_preserved(before: &Value, after: &Value) -> Result<()> {
    for table in [
        "employee",
        "probation_admission",
        "probation_case_revision",
        "probation_admission_review",
        "workflow_instance",
        "workflow_action",
        "employee_probation_audit",
        "employee_code_audit",
        "employee_create_receipt",
        "probation_outcome_event",
        "prejoining_event",
    ] {
        let prior = before[table].as_array().context("prior rows")?;
        let current = after[table].as_array().context("current rows")?;
        ensure!(
            prior.iter().all(|row| current.contains(row)),
            "previous {table} history changed"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a sealed GREEN admission attempt and its immutable build observation"]
async fn probation_admission_snapshot_and_supersession_continuation_owned() -> Result<()> {
    let fixture = Fixture::load()?;
    let parent_path =
        PathBuf::from(std::env::var("KABIPAY_PROBATION_PARENT_ATTEMPT")?).canonicalize()?;
    let sidecar_path =
        PathBuf::from(std::env::var("KABIPAY_PROBATION_PARENT_BUILD")?).canonicalize()?;
    ensure!(
        parent_path.parent() == Some(fixture.directory.as_path())
            && sidecar_path.parent() == Some(fixture.directory.as_path()),
        "parent evidence outside fixture"
    );
    let parent_bytes = std::fs::read(&parent_path)?;
    ensure!(
        hash(&parent_bytes) == std::env::var("KABIPAY_PROBATION_PARENT_SHA256")?,
        "explicit parent hash mismatch"
    );
    let parent = read(&parent_path)?;
    let id = Uuid::parse_str(text(&parent, "attemptId")?)?;
    ensure!(
        parent_path.file_name().and_then(|v| v.to_str())
            == Some(format!("probation-admission-attempt-{id}.json").as_str()),
        "parent name mismatch"
    );
    ensure!(
        parent["kind"] == "owned-probation-admission-acceptance-v1"
            && parent["result"] == "GREEN"
            && parent["fixtureSha256"] == hash(&std::fs::read(&fixture.receipt)?)
            && parent["target"] == fixture.binding.target,
        "parent is not the accepted target"
    );
    let sidecar_bytes = std::fs::read(&sidecar_path)?;
    ensure!(
        hash(&sidecar_bytes) == std::env::var("KABIPAY_PROBATION_PARENT_BUILD_SHA256")?,
        "explicit build observation hash mismatch"
    );
    let sidecar = read(&sidecar_path)?;
    ensure!(
        sidecar["kind"] == "owned-native-build-observation-v1"
            && sidecar["attemptSha256"] == hash(&parent_bytes)
            && sidecar["observedCompileExit"] == 0
            && sidecar["observedTestExit"] == 0
            && sidecar["selectedSourceSha256"]
                .as_object()
                .is_some_and(|v| !v.is_empty()),
        "parent build observation mismatch"
    );
    let frozen_binary = PathBuf::from(text(&sidecar, "binary")?).canonicalize()?;
    ensure!(
        frozen_binary.parent() == Some(fixture.directory.as_path())
            && hash(&std::fs::read(&frozen_binary)?) == text(&sidecar, "binarySha256")?,
        "parent binary binding mismatch"
    );
    let owner = fixture
        .binding
        .connect(&fixture.binding.target, "controls_fixture")
        .await?;
    let db = fixture
        .binding
        .connect(
            &fixture.binding.target,
            text(&fixture.binding.record, "runtimeRole")?,
        )
        .await?;
    let tenant = fixture.tenant()?;
    let entitlements = Entitlements::load(&owner, tenant).await?;
    let today = entitlements.business_date();
    let policy = probation_policy::current(&db, tenant)
        .await?
        .context("effective policy unavailable")?;
    ensure!(
        policy.effective_from <= today
            && policy.applicability_mode == "EMPLOYMENT_TYPES"
            && policy.workflow_id == Some(fixture.id("workflow")?),
        "unexpected current policy"
    );
    let prior = business_snapshot(&owner).await?;
    let attempt = Uuid::new_v4();
    let output = fixture
        .directory
        .join(format!("probation-admission-continuation-{attempt}.json"));
    let current_binary = std::env::current_exe()?.canonicalize()?;
    let current_binary_sha = hash(&std::fs::read(&current_binary)?);
    let mut snapshots = vec![json!({"stage":"prior", "rows":prior})];
    let mut steps: Vec<String> = Vec::new();
    let mut identifiers = json!({});
    let scenario: Result<()> = async {
    let confirmed_rows = owner.query_all(sql("SELECT id FROM employee WHERE tenant_id=$1 AND confirmation_provenance='HR_CONFIRMED' AND NOT is_deleted", vec![tenant.into()])).await?;
    ensure!(confirmed_rows.len() == 1, "expected exactly one confirmed parent employee");
    let confirmed_id: Uuid = confirmed_rows[0].try_get("", "id")?;
    identifiers["confirmedSubject"] = json!(confirmed_id);
    let confirmed = snapshot(&db, &fixture, confirmed_id).await?;
    ensure!(confirmed.joining_locked, "confirmed joining date is not locked");
    let before_confirmed = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"before confirmed joining denials", "rows":before_confirmed}));
    let generic = employee_service::update_for_actor(&db, tenant, confirmed_id,
        employee_service::EmployeePatch { date_of_joining: Some(confirmed.joining + Duration::days(1)), ..Default::default() },
        Some(fixture.id("writer")?)).await;
    let after_generic = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"after generic confirmed joining denial", "rows":after_generic}));
    refused(generic, "PROBATION_JOINING_DATE_LOCKED")?;
    ensure!(after_generic == before_confirmed, "generic confirmed joining denial changed rows");
    steps.push("generic confirmed joining denied without row changes".into());
    let reviewed = probation_facts::review(&db, tenant, fixture.id("admin")?,
        review_input(&confirmed, confirmed.joining + Duration::days(1), confirmed.employment_type.as_deref(), false), today).await;
    let after_reviewed = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"after reviewed confirmed joining denial", "rows":after_reviewed}));
    refused(reviewed, "CONFLICT")?;
    ensure!(after_reviewed == before_confirmed, "reviewed confirmed joining denial changed rows");
    steps.push("reviewed confirmed joining denied without row changes".into());
    let subject = create(
        &db,
        &fixture,
        &entitlements,
        Uuid::new_v4(),
        fixture.id("writer")?,
        today - Duration::days(200),
        Some("FULL_TIME"),
    )
    .await?;
    identifiers["subject"] = json!(subject.id);
    steps.push("fresh hire created".into());
    let initial = snapshot(&db, &fixture, subject.id).await?;
    ensure!(
        initial.required && initial.case_id.is_some() && initial.case_workflow.is_some(),
        "fresh required workflow missing"
    );
    let old_case = initial.case_id.context("case missing")?;
    let old_workflow = initial.case_workflow.context("workflow missing")?;
    let old_revision = initial.case_revision.context("revision missing")?;
    identifiers["oldCase"] = json!(old_case);
    identifiers["oldWorkflow"] = json!(old_workflow);
    let before_denial = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"before denied review and direct edit", "rows":before_denial}));
    let denied = probation_facts::review(
            &db,
            tenant,
            fixture.id("denied")?,
            review_input(
                &initial,
                initial.joining + Duration::days(1),
                Some("FULL_TIME"),
                false,
            ),
            today,
        )
        .await;
    let after_denied = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"after denied review", "rows":after_denied}));
    refused(denied, "FORBIDDEN")?;
    ensure!(
        after_denied == before_denial,
        "unauthorized review changed business rows"
    );
    steps.push("unauthorized review denied without row changes".into());
    let direct_result = db
        .execute(sql(
            "UPDATE employee SET date_of_joining=date_of_joining+1 WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), subject.id.into()],
        ))
        .await;
    let after_direct = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"after denied direct edit", "rows":after_direct}));
    let failure = direct_result.err().context("direct joining update succeeded")?;
    exact_postgres_guard(
        &failure,
        "PBP01",
        "pending probation case must be superseded before changing approval facts",
    )?;
    ensure!(
        after_direct == before_denial,
        "denied direct edit changed business rows"
    );
    steps.push("direct joining edit denied without row changes".into());
    probation_facts::review(
        &db,
        tenant,
        fixture.id("admin")?,
        review_input(
            &initial,
            initial.joining + Duration::days(1),
            Some("CONTRACTOR"),
            true,
        ),
        today,
    )
    .await?;
    steps.push("review superseded case".into());
    let row = owner.query_one(sql("SELECT c.state,w.status,w.current_step_id,w.completed_at FROM probation_case_revision c JOIN workflow_instance w ON w.tenant_id=c.tenant_id AND w.id=c.workflow_instance_id WHERE c.tenant_id=$1 AND c.id=$2 AND w.id=$3", vec![tenant.into(),old_case.into(),old_workflow.into()])).await?.context("old workflow missing")?;
    ensure!(
        row.try_get::<String>("", "state")? == "SUPERSEDED"
            && row.try_get::<String>("", "status")? == "CANCELLED"
            && row
                .try_get::<Option<Uuid>>("", "current_step_id")?
                .is_none()
            && row
                .try_get::<Option<chrono::DateTime<chrono::Utc>>>("", "completed_at")?
                .is_some(),
        "old workflow was not cancelled"
    );
    steps.push("old workflow cancellation verified".into());
    let before_stale = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"before stale decision", "rows":before_stale}));
    let stale = probation_decision::decide(
            &db,
            tenant,
            fixture.id("hr")?,
            ScopeType::All,
            old_case,
            old_revision,
            fixture.id("workflowStep")?,
            "CONFIRM",
            Some(today),
            "Stale decision must fail",
            today,
        )
        .await;
    let after_stale = business_snapshot(&owner).await?;
    snapshots.push(json!({"stage":"after stale decision", "rows":after_stale}));
    refused(stale, "CONFLICT")?;
    ensure!(
        after_stale == before_stale,
        "stale decision changed business rows"
    );
    steps.push("stale decision denied without row changes".into());
    assert_original_rows_preserved(&snapshots[0]["rows"], &before_stale)?;
    steps.push("prior business rows preserved".into());
    Ok(())
    }.await;
    let artifact = json!({"kind":"owned-probation-admission-continuation-v1", "attemptId":attempt,
        "parent":parent_path, "parentSha256":hash(&parent_bytes), "buildObservation":sidecar_path,
        "buildObservationSha256":hash(&sidecar_bytes), "fixtureSha256":hash(&std::fs::read(&fixture.receipt)?),
        "executedBinary":current_binary, "executedBinarySha256":current_binary_sha,
        "identifiers":identifiers, "result":if scenario.is_ok(){"GREEN"}else{"FAILED"},
        "failure":scenario.as_ref().err().map(|error|format!("{error:#}").chars().take(1200).collect::<String>()),
        "observedSteps":steps, "snapshots":snapshots,
        "limits":["No linked-account update was tested", "Same-tenant composite foreign keys and cross-tenant authority denial are parent evidence", "No browser or production data"]});
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output)?;
    file.write_all(&serde_json::to_vec_pretty(&artifact)?)?;
    file.sync_all()?;
    println!("Immutable admission continuation: {}", output.display());
    db.close().await?;
    owner.close().await?;
    scenario
}
