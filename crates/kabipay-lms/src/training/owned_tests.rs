//! Actual LMS commands in an explicitly owned local random schema, never production data.
use super::{
    assignment, authority, inputs::*, owned_fixture as owned, programme, progress, read, registry,
};
use sea_orm::ConnectionTrait;
use uuid::Uuid;

use super::owned_setup::*;

#[tokio::test]
#[ignore = "requires a fresh pre-0159 explicitly owned training fixture"]
async fn legacy_complete_attempts_keep_progress_and_cancellation_history() {
    let (db, owner, schema, tenant, runtime_role) = owned::fixture().await;
    let admin = Uuid::new_v4();
    let first_user = Uuid::new_v4();
    let second_user = Uuid::new_v4();
    let first_employee = Uuid::new_v4();
    let second_employee = Uuid::new_v4();
    for (actor, name) in [(admin,"admin"),(first_user,"first"),(second_user,"second")] {
        account(&owner, tenant, actor, name).await;
    }
    staff(&owner, tenant, first_user, first_employee).await;
    staff(&owner, tenant, second_user, second_employee).await;
    grant(&owner, tenant, admin, "learning:manage", "ALL").await;
    let task = registry::current().unwrap().tasks.iter().find(|task| task.id == "attendance" && !task.versions.is_empty()).unwrap();
    for actor in [admin, first_user, second_user] {
        for requirement in &task.required_permissions {
            grant(&owner, tenant, actor, &requirement.code, &requirement.scopes[0]).await;
        }
    }
    let published = programme::publish(&db, tenant, admin, PublishTrainingProgrammeInput {
        programme_id: None, expected_version: 0, title: "Legacy training".into(), mode: "SELF_PACED".into(),
        steps: vec![TrainingStepInput { task_id: task.id.clone(), content_version: task.versions[0].version.clone(), required: true }],
        reason: "Legacy fixture".into(), request_id: request(),
    }).await.unwrap();
    let version = published.programme_version_id.unwrap();
    let assigned = assignment::assign(&db, tenant, admin, AssignTrainingProgrammeInput {
        programme_version_id: version.to_string(), employee_ids: vec![first_employee.to_string(), second_employee.to_string()],
        arrangement: arrangement(), reason: "Legacy attempts".into(), request_id: request(),
    }).await.unwrap();
    let step: Uuid = owned::value(&owner, "SELECT id AS value FROM training_programme_step WHERE tenant_id=$1 AND programme_version_id=$2", vec![tenant.into(),version.into()]).await;
    for assignment_id in &assigned.assignment_ids {
        let user: Uuid = owned::value(&owner, "SELECT e.user_id AS value FROM training_assignment a JOIN employee e ON e.tenant_id=a.tenant_id AND e.id=a.employee_id WHERE a.tenant_id=$1 AND a.id=$2", vec![tenant.into(),(*assignment_id).into()]).await;
        owned::execute(&owner, "INSERT INTO training_step_progress(id,tenant_id,assignment_id,programme_version_id,step_id,assignment_revision,kind,actor_user_id,evidence,request_id) VALUES($1,$2,$3,$4,$5,1,'SELF_ACKNOWLEDGED',$6,'Legacy completion evidence',$7)", vec![Uuid::new_v4().into(),tenant.into(),(*assignment_id).into(),version.into(),step.into(),user.into(),Uuid::new_v4().into()]).await;
    }
    let cancelled = assigned.assignment_ids[0];
    assignment::cancel(&db, tenant, admin, CancelTrainingAssignmentInput { assignment_id: cancelled.to_string(), expected_revision: 1, reason: "Historical cancellation".into(), request_id: request() }).await.unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../hrms-database/changelog/migrations/0159_training_attempts/training_attempts.xml");
    let source = std::fs::read_to_string(path).unwrap();
    let forward = source.split("<![CDATA[").nth(1).unwrap().split("]]>").next().unwrap().replace("${schema}", &schema);
    owner.execute_unprepared(&forward).await.unwrap();
    assert_eq!(owned::value::<i64>(&owner,"SELECT count(*) AS value FROM training_assignment WHERE tenant_id=$1 AND status='COMPLETED'",vec![tenant.into()]).await,2);
    assert_eq!(owned::value::<i64>(&owner,"SELECT count(*) AS value FROM training_completion_migration_evidence WHERE tenant_id=$1",vec![tenant.into()]).await,2);
    assert_eq!(owned::value::<i64>(&owner,"SELECT count(*) AS value FROM training_completion_migration_evidence m JOIN training_assignment_event e ON e.id=m.cancellation_event_id AND e.tenant_id=m.tenant_id WHERE m.tenant_id=$1 AND m.original_status='CANCELLED' AND e.action='CANCEL'",vec![tenant.into()]).await,1);
    assert_eq!(owned::value::<i64>(&owner,"SELECT count(*) AS value FROM training_step_progress WHERE tenant_id=$1 AND evidence='Legacy completion evidence'",vec![tenant.into()]).await,2);
    assert!(owner.execute_unprepared("UPDATE training_completion_migration_evidence SET original_status=original_status").await.is_err());
    owned::cleanup(db, owner, runtime_role).await;
}

#[tokio::test]
#[ignore = "explicit owned training fixture manifest required"]
async fn completed_assignment_can_be_reassigned_without_losing_history() {
    let (db, owner, _schema, tenant, runtime_role) = owned::fixture().await;
    let admin = Uuid::new_v4();
    let learner = Uuid::new_v4();
    let employee = Uuid::new_v4();
    account(&owner, tenant, admin, "admin").await;
    account(&owner, tenant, learner, "learner").await;
    staff(&owner, tenant, learner, employee).await;
    grant(&owner, tenant, admin, "learning:manage", "ALL").await;
    grant(&owner, tenant, learner, "learning:read", "SELF").await;
    let task = registry::current().unwrap().tasks.iter()
        .find(|task| task.id == "attendance" && !task.versions.is_empty()).unwrap();
    let optional = registry::current().unwrap().tasks.iter()
        .find(|task| task.id == "login" && !task.versions.is_empty()).unwrap();
    for actor in [admin, learner] {
        for requirement in &task.required_permissions {
            grant(&owner, tenant, actor, &requirement.code, &requirement.scopes[0]).await;
        }
    }
    let published = programme::publish(&db, tenant, admin, PublishTrainingProgrammeInput {
        programme_id: None, expected_version: 0, title: "Repeatable training".into(),
        mode: "SELF_PACED".into(),
        steps: vec![
            TrainingStepInput { task_id: task.id.clone(), content_version: task.versions[0].version.clone(), required: true },
            TrainingStepInput { task_id: optional.id.clone(), content_version: optional.versions[0].version.clone(), required: false },
        ],
        reason: "Approved training".into(), request_id: request(),
    }).await.unwrap();
    let assignment_input = AssignTrainingProgrammeInput {
        programme_version_id: published.programme_version_id.unwrap().to_string(),
        employee_ids: vec![employee.to_string()], arrangement: arrangement(),
        reason: "First attempt".into(), request_id: request(),
    };
    let first = assignment::assign(&db, tenant, admin, assignment_input.clone()).await.unwrap();
    let first_id = first.assignment_ids[0];
    let rows = read::assignments(&db, tenant, learner, true, 20, 0, "2026-12-19".parse().unwrap(), &|_| true).await.unwrap();
    let completion = CompleteTrainingStepInput {
        assignment_id: first_id.to_string(), expected_revision: rows[0].revision,
        step_id: rows[0].programme.steps[0].id.clone(), acknowledged: true,
        evidence: "First attempt evidence".into(), request_id: request(),
    };
    let complete_result = progress::complete(&db, tenant, learner, completion.clone(), false, &|_| true).await.unwrap();
    let replay = progress::complete(&db, tenant, learner, completion, false, &|_| true).await.unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.progress_id, complete_result.progress_id);
    let mut second_input = assignment_input;
    second_input.reason = "Repeat training".into();
    second_input.request_id = request();
    let mut competing_input = second_input.clone();
    competing_input.request_id = request();
    let (left, right) = tokio::join!(
        assignment::assign(&db, tenant, admin, second_input),
        assignment::assign(&db, tenant, admin, competing_input)
    );
    assert_ne!(left.is_ok(), right.is_ok(), "only one incomplete repeat attempt may be created");
    let second = left.or(right).unwrap();
    assert_ne!(first_id, second.assignment_ids[0]);
    let rows = read::assignments(&db, tenant, learner, true, 20, 0, "2026-12-19".parse().unwrap(), &|_| true).await.unwrap();
    let original = rows.iter().find(|row| row.id == first_id.to_string()).unwrap();
    let retry = rows.iter().find(|row| row.id == second.assignment_ids[0].to_string()).unwrap();
    assert_eq!(original.status, "COMPLETED");
    assert_eq!(original.progress.len(), 1);
    assert_eq!(original.progress[0].evidence, "First attempt evidence");
    assert!(assignment::cancel(&db, tenant, admin, CancelTrainingAssignmentInput {
        assignment_id: original.id.clone(), expected_revision: original.revision,
        reason: "Cannot cancel completed training".into(), request_id: request(),
    }).await.is_err());
    assert!(owner.execute_unprepared(&format!("UPDATE training_assignment SET status='CANCELLED',revision=revision+1 WHERE id='{first_id}'")).await.is_err());
    progress::complete(&db, tenant, learner, CompleteTrainingStepInput {
        assignment_id: original.id.clone(), expected_revision: original.revision,
        step_id: original.programme.steps[1].id.clone(), acknowledged: true,
        evidence: "Optional evidence".into(), request_id: request(),
    }, false, &|_| true).await.unwrap();
    assert!(retry.progress.is_empty());
    assert_ne!(retry.status, "COMPLETED");
    progress::complete(&db, tenant, learner, CompleteTrainingStepInput {
        assignment_id: retry.id.clone(), expected_revision: retry.revision,
        step_id: retry.programme.steps[0].id.clone(), acknowledged: true,
        evidence: "Second attempt evidence".into(), request_id: request(),
    }, false, &|_| true).await.unwrap();
    let history = read::assignments(&db, tenant, learner, true, 20, 0, "2026-12-19".parse().unwrap(), &|_| true).await.unwrap();
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|attempt| attempt.status == "COMPLETED"));
    assert_eq!(history.iter().find(|attempt| attempt.id == first_id.to_string()).unwrap().progress.len(), 2);
    assert!(history.iter().any(|attempt| attempt.progress[0].evidence == "Second attempt evidence"));
    owned::cleanup(db, owner, runtime_role).await;
}

#[tokio::test]
#[ignore = "explicit owned training fixture manifest required"]
async fn immutable_programmes_atomic_assignments_and_independent_completion() {
    let (db, owner, schema, tenant, runtime_role) = owned::fixture().await;
    let admin = Uuid::new_v4();
    let learner = Uuid::new_v4();
    let learner2 = Uuid::new_v4();
    let facilitator = Uuid::new_v4();
    let employee = Uuid::new_v4();
    let employee2 = Uuid::new_v4();
    for (actor, name) in [
        (admin, "admin"),
        (learner, "learner"),
        (learner2, "learner2"),
        (facilitator, "facilitator"),
    ] {
        account(&owner, tenant, actor, name).await;
    }
    staff(&owner, tenant, learner, employee).await;
    staff(&owner, tenant, learner2, employee2).await;
    grant(&owner, tenant, admin, "learning:manage", "ALL").await;
    grant(&owner, tenant, facilitator, "learning:manage", "ALL").await;
    grant(&owner, tenant, learner, "employee:read", "SELF").await;
    grant(&owner, tenant, learner2, "employee:read", "SELF").await;
    grant(&owner, tenant, learner, "learning:read", "SELF").await;
    grant(&owner, tenant, learner2, "learning:read", "SELF").await;
    let rollback = rollback(&schema);
    let (tx, current) = authority::transaction(&db, tenant, learner).await.unwrap();
    assert_eq!(current.require_self().unwrap(), employee);
    tx.commit().await.unwrap();
    let facilitators = read::people(&db, tenant, admin, "", 0, true).await.unwrap();
    assert!(facilitators.iter().any(
        |person| person.user_id == facilitator.to_string() && person.full_name == "facilitator"
    ));
    assert!(read::people(&db, tenant, learner, "", 0, false)
        .await
        .is_err());
    let task = registry::current()
        .unwrap()
        .tasks
        .iter()
        .find(|task| task.id == "attendance" && !task.versions.is_empty())
        .unwrap();
    for actor in [admin, learner, learner2, facilitator] {
        for requirement in &task.required_permissions {
            grant(
                &owner,
                tenant,
                actor,
                &requirement.code,
                &requirement.scopes[0],
            )
            .await;
        }
    }
    let publish = PublishTrainingProgrammeInput {
        programme_id: None,
        expected_version: 0,
        title: "Owned induction".into(),
        mode: "SELF_PACED".into(),
        steps: vec![TrainingStepInput {
            task_id: task.id.clone(),
            content_version: task.versions[0].version.clone(),
            required: true,
        }],
        reason: "Approved training".into(),
        request_id: request(),
    };
    let version = programme::publish(&db, tenant, admin, publish.clone())
        .await
        .unwrap();
    assert!(
        programme::publish(&db, tenant, admin, publish.clone())
            .await
            .unwrap()
            .replayed
    );
    let mut mismatch = publish.clone();
    mismatch.title = "Changed request".into();
    assert!(programme::publish(&db, tenant, admin, mismatch)
        .await
        .is_err());
    let version_id = version.programme_version_id.unwrap();
    assert!(owner
        .execute_unprepared(&format!(
            "UPDATE training_programme_version SET title='rewrite' WHERE id='{version_id}'"
        ))
        .await
        .is_err());
    assert!(owner.execute_unprepared(&format!("INSERT INTO training_programme_step SELECT gen_random_uuid(),tenant_id,programme_version_id,2,task_id,content_version,false,content_snapshot FROM training_programme_step WHERE programme_version_id='{version_id}'")).await.is_err());
    let assign = AssignTrainingProgrammeInput {
        programme_version_id: version_id.to_string(),
        employee_ids: vec![employee.to_string(), Uuid::new_v4().to_string()],
        arrangement: arrangement(),
        reason: "Explicit batch".into(),
        request_id: request(),
    };
    assert!(assignment::assign(&db, tenant, admin, assign.clone())
        .await
        .is_err());
    assert_eq!(
        owned::value::<i64>(
            &db,
            "SELECT count(*) AS value FROM training_assignment",
            vec![]
        )
        .await,
        0
    );
    let mut assign = assign;
    assign.employee_ids = vec![employee.to_string(), employee2.to_string()];
    assign.request_id = request();
    owner.execute_unprepared("CREATE FUNCTION fixture_fail_event() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned audit failure'; END $$;CREATE TRIGGER fixture_fail_event BEFORE INSERT ON training_assignment_event FOR EACH ROW EXECUTE FUNCTION fixture_fail_event();").await.unwrap();
    assert!(assignment::assign(&db, tenant, admin, assign.clone())
        .await
        .is_err());
    assert_eq!(
        owned::value::<i64>(
            &db,
            "SELECT count(*) AS value FROM training_assignment",
            vec![]
        )
        .await,
        0
    );
    owner
        .execute_unprepared("DROP TRIGGER fixture_fail_event ON training_assignment_event")
        .await
        .unwrap();
    let (first, retry) = tokio::join!(
        assignment::assign(&db, tenant, admin, assign.clone()),
        assignment::assign(&db, tenant, admin, assign.clone())
    );
    let assigned = first.unwrap();
    let retry = retry.unwrap();
    assert_ne!(assigned.replayed, retry.replayed);
    assert_eq!(assigned.assignment_ids, retry.assignment_ids);
    assert_eq!(assigned.assignment_ids.len(), 2);
    assert!(
        assignment::assign(&db, tenant, admin, assign)
            .await
            .unwrap()
            .replayed
    );
    let rows = read::assignments(
        &db,
        tenant,
        learner,
        true,
        20,
        0,
        "2026-12-19".parse().unwrap(),
        &|_| true,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].employee_label,
        format!("Training Fixture · {employee}")
    );
    assert_eq!(rows[0].programme.steps[0].title, task.title);
    assert_eq!(rows[0].status, "OVERDUE");
    let assigned_id = rows[0].id.clone();
    let step = rows[0].programme.steps[0].id.clone();
    assert!(rows[0].programme.steps[0].media.is_some());
    let mut completion = CompleteTrainingStepInput {
        assignment_id: assigned_id.clone(),
        expected_revision: 1,
        step_id: step,
        acknowledged: false,
        evidence: "I understand the procedure".into(),
        request_id: request(),
    };
    assert!(
        progress::complete(&db, tenant, learner, completion.clone(), false, &|_| true)
            .await
            .is_err()
    );
    completion.acknowledged = true;
    completion.request_id = request();
    assert!(
        progress::complete(&db, tenant, learner2, completion.clone(), false, &|_| true)
            .await
            .is_err()
    );
    assert!(
        progress::complete(&db, tenant, learner, completion.clone(), false, &|_| false)
            .await
            .is_err()
    );
    progress::complete(&db, tenant, learner, completion.clone(), false, &|_| true)
        .await
        .unwrap();
    assert!(
        progress::complete(&db, tenant, learner, completion.clone(), false, &|_| true)
            .await
            .unwrap()
            .replayed
    );
    let completed = read::assignments(
        &db,
        tenant,
        learner,
        true,
        20,
        0,
        "2026-12-19".parse().unwrap(),
        &|_| true,
    )
    .await
    .unwrap();
    assert_eq!(completed[0].status, "COMPLETED");
    assert!(owner
        .execute_unprepared("DELETE FROM training_step_progress")
        .await
        .is_err());
    // New publication never changes assigned content or prior evidence.
    let mut next = publish.clone();
    next.programme_id = version.programme_id.map(|id| id.to_string());
    next.expected_version = 1;
    next.title = "New induction".into();
    next.mode = "INSTRUCTOR_LED".into();
    next.request_id = request();
    let next = programme::publish(&db, tenant, admin, next).await.unwrap();
    let mut instructor_arrangement = arrangement();
    instructor_arrangement.planned_start_at = Some("2026-12-17T09:00:00Z".into());
    instructor_arrangement.facilitator_user_id = Some(facilitator.to_string());
    let assigned = assignment::assign(
        &db,
        tenant,
        admin,
        AssignTrainingProgrammeInput {
            programme_version_id: next.programme_version_id.unwrap().to_string(),
            employee_ids: vec![employee.to_string()],
            arrangement: instructor_arrangement.clone(),
            reason: "Independent teaching".into(),
            request_id: request(),
        },
    )
    .await
    .unwrap();
    let instructor_id = assigned.assignment_ids[0];
    let rows = read::assignments(
        &db,
        tenant,
        learner,
        true,
        20,
        0,
        "2026-12-19".parse().unwrap(),
        &|_| true,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| row.programme.title == "Owned induction" && row.status == "COMPLETED"));
    let instructor = rows
        .iter()
        .find(|row| row.id == instructor_id.to_string())
        .unwrap();
    assert_eq!(instructor.facilitator_label.as_deref(), Some("facilitator"));
    let mut self_facilitator = arrangement();
    self_facilitator.planned_start_at = Some("2026-12-17T09:00:00Z".into());
    self_facilitator.facilitator_user_id = Some(learner.to_string());
    assert!(assignment::arrange(
        &db,
        tenant,
        admin,
        ArrangeTrainingAssignmentInput {
            assignment_id: instructor.id.clone(),
            expected_revision: 1,
            arrangement: self_facilitator,
            reason: "Invalid self facilitator".into(),
            request_id: request()
        }
    )
    .await
    .is_err());
    let verify = CompleteTrainingStepInput {
        assignment_id: instructor.id.clone(),
        expected_revision: 1,
        step_id: instructor.programme.steps[0].id.clone(),
        acknowledged: true,
        evidence: "Observed independent demonstration".into(),
        request_id: request(),
    };
    assert!(
        progress::complete(&db, tenant, learner, verify.clone(), false, &|_| true)
            .await
            .is_err()
    );
    assert!(
        progress::complete(&db, tenant, admin, verify.clone(), true, &|_| true)
            .await
            .is_err()
    );
    assignment::arrange(
        &db,
        tenant,
        admin,
        ArrangeTrainingAssignmentInput {
            assignment_id: instructor.id.clone(),
            expected_revision: 1,
            arrangement: instructor_arrangement,
            reason: "Confirm planned schedule".into(),
            request_id: request(),
        },
    )
    .await
    .unwrap();
    assert!(
        progress::complete(&db, tenant, facilitator, verify.clone(), true, &|_| true)
            .await
            .is_err()
    );
    let mut verify = verify;
    verify.expected_revision = 2;
    verify.request_id = request();
    progress::complete(&db, tenant, facilitator, verify, true, &|_| true)
        .await
        .unwrap();
    // Live authority revocation blocks even an old request receipt.
    owned::execute(
        &owner,
        "DELETE FROM user_role WHERE user_id=$1",
        vec![learner.into()],
    )
    .await;
    assert!(
        progress::complete(&db, tenant, learner, completion, false, &|_| true)
            .await
            .is_err()
    );
    assert!(read::assignments(
        &db,
        Uuid::new_v4(),
        admin,
        false,
        20,
        0,
        "2026-12-19".parse().unwrap(),
        &|_| true
    )
    .await
    .is_err());
    owned::execute(
        &owner,
        "UPDATE employee SET status='TERMINATED' WHERE tenant_id=$1 AND id=$2",
        vec![tenant.into(), employee.into()],
    )
    .await;
    owned::execute(
        &owner,
        "UPDATE \"user\" SET is_active=false WHERE tenant_id=$1 AND id=$2",
        vec![tenant.into(), facilitator.into()],
    )
    .await;
    let history = read::assignments(
        &db,
        tenant,
        admin,
        false,
        20,
        0,
        "2026-12-19".parse().unwrap(),
        &|_| true,
    )
    .await
    .unwrap();
    assert!(history
        .iter()
        .filter(|row| row.employee_id == employee.to_string())
        .all(|row| row.employee_label == format!("Former employee · {employee}")));
    assert!(history
        .iter()
        .any(|row| row.facilitator_label.as_deref() == Some("Inactive facilitator")));
    assert!(owner.execute_unprepared(&rollback).await.is_err());
    owned::cleanup(db, owner, runtime_role).await;
}
