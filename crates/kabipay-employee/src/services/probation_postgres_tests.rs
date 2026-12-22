//! Explicitly owned local fixture only; exercises real staged service transactions.
use super::{probation_case, probation_decision, probation_legacy, probation_policy};
use chrono::NaiveDate;
use kabipay_common::context::ScopeType;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use uuid::Uuid;

#[path = "../../../kabipay-tenant-maintenance/src/probation_owned_fixture.rs"]
mod current_chain_fixture;

#[tokio::test]
#[ignore = "requires a fresh restricted probation runtime on an actual full-chain receipt"]
async fn persisted_team_delegation_survives_higher_all_claim() {
    use super::probation_admission::{self, Actor, Decision};
    use sea_orm::TransactionTrait;
    let (owner, tenant) = current_chain_fixture::connect("controls_fixture").await;
    let (runtime, _) = current_chain_fixture::connect("employee").await;
    let manager = Uuid::new_v4();
    let hod = Uuid::new_v4();
    let delegate = Uuid::new_v4();
    let team_user = Uuid::new_v4();
    let hr = Uuid::new_v4();
    let subject = Uuid::new_v4();
    let hod_employee = Uuid::new_v4();
    let delegate_employee = Uuid::new_v4();
    let team_employee = Uuid::new_v4();
    let department = Uuid::new_v4();
    let workflow = Uuid::new_v4();
    let hod_step = Uuid::new_v4();
    let hr_step = Uuid::new_v4();
    for actor in [manager, hod, delegate, hr, team_user] {
        sql(&owner, &format!("INSERT INTO \"user\"(id,tenant_id,username,password_hash,must_change_password) VALUES('{actor}','{tenant}','probation-{actor}','synthetic',false)")).await;
    }
    let mut team_role = None;
    for (actor, action, scope) in [(manager,"probation_manage","ALL"),(hod,"probation_hod","ALL"),(delegate,"probation_hod","TEAM"),(delegate,"probation_hod","ALL"),(hr,"probation_hr","ALL")] {
        let role = Uuid::new_v4();
        if actor == delegate && scope == "TEAM" { team_role = Some(role); }
        sql(&owner, &format!("INSERT INTO role(id,tenant_id,name) VALUES('{role}','{tenant}','Synthetic {role}')")).await;
        sql(&owner, &format!("INSERT INTO user_role(user_id,role_id) VALUES('{actor}','{role}')")).await;
        sql(&owner, &format!("INSERT INTO role_permission(role_id,permission_id) SELECT '{role}',id FROM permission WHERE resource='employee' AND action='{action}'")).await;
        sql(&owner, &format!("INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES('{}','{tenant}','{role}','employee','{action}','{scope}')", Uuid::new_v4())).await;
    }
    sql(&owner, &format!("INSERT INTO department(id,tenant_id,code,name) VALUES('{department}','{tenant}','D-{department}','Synthetic department')")).await;
    sql(&owner, &format!("INSERT INTO workflow(id,tenant_id,name,entity_type,is_active) VALUES('{workflow}','{tenant}','Synthetic probation','PROBATION_CONFIRMATION',true)")).await;
    for (id, sequence, action) in [(hod_step,1,"probation_hod"),(hr_step,2,"probation_hr")] {
        sql(&owner, &format!("INSERT INTO workflow_step(id,tenant_id,workflow_id,sequence_order,step_name,approver_type,approver_permission,can_skip) VALUES('{id}','{tenant}','{workflow}',{sequence},'Review','PERMISSION','employee:{action}',false)")).await;
    }
    let day = |m,d| NaiveDate::from_ymd_opt(2026,m,d).unwrap();
    let initial = probation_policy::configure(&runtime, tenant, manager, 0, 3, "HR_ONLY", None, "NO_NEW_HIRES", &[], day(1,1), "Fixture policy").await.unwrap();
    for (employee, user) in [(hod_employee,hod),(delegate_employee,delegate),(team_employee,team_user)] {
        let tx = owner.begin().await.unwrap();
        probation_admission::record(&tx, tenant, employee, Actor::Local(manager), &Decision { policy_id: initial.id, business_date: day(1,2), employment_type: None, required: false }).await.unwrap();
        sql(&tx, &format!("INSERT INTO employee(id,tenant_id,user_id,department_id,employee_code,first_name,last_name,status,date_of_joining,employment_type) VALUES('{employee}','{tenant}','{user}','{department}','E-{employee}','Synthetic','Reviewer','ACTIVE','2020-01-01',NULL)")).await;
        tx.commit().await.unwrap();
    }
    sql(&owner, &format!("UPDATE employee SET reporting_manager_id='{delegate_employee}' WHERE tenant_id='{tenant}' AND id='{team_employee}'")).await;
    sql(&owner, &format!("UPDATE department SET head_employee_id='{hod_employee}' WHERE tenant_id='{tenant}' AND id='{department}'")).await;
    let policy = probation_policy::configure(&runtime, tenant, manager, initial.version, 3, "HOD_HR", Some(workflow), "ALL_NEW_HIRES", &[], day(2,1), "Applicable fixture policy").await.unwrap();
    let tx = owner.begin().await.unwrap();
    let admission = probation_admission::record(&tx, tenant, subject, Actor::Local(manager), &Decision { policy_id: policy.id, business_date: day(6,1), employment_type: None, required: true }).await.unwrap();
    sql(&tx, &format!("INSERT INTO employee(id,tenant_id,department_id,reporting_manager_id,employee_code,first_name,last_name,status,date_of_joining,employment_type) VALUES('{subject}','{tenant}','{department}','{team_employee}','E-{subject}','Synthetic','Subject','PROBATION','2026-06-01',NULL)")).await;
    let case = probation_case::start_admitted(&tx, tenant, Some(manager), subject, day(6,1), policy.id, admission).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(case.state, "HOD_REVIEW");
    probation_decision::delegate_hod(&runtime, tenant, hod, ScopeType::All, case.id, case.revision, hod_step, delegate, ScopeType::Team, day(9,1), day(9,2), "Delegated review", day(9,1)).await.unwrap();
    let tx = runtime.begin().await.unwrap();
    let visible = super::probation_authority::current_delegation(&tx, tenant, case.id, delegate, day(9,1)).await.unwrap().unwrap();
    assert_eq!(visible.1, ScopeType::Team);
    assert!(super::probation_authority::current_delegation(&tx, tenant, case.id, delegate, day(9,3)).await.unwrap().is_none());
    tx.commit().await.unwrap();
    let team_role = team_role.unwrap();
    assert!(probation_decision::assess(&runtime, tenant, delegate, ScopeType::All, case.id, case.revision + 1, hod_step, "Review", "CONFIRM", "Stale", day(9,1)).await.is_err());
    assert!(probation_decision::assess(&runtime, tenant, delegate, ScopeType::All, case.id, case.revision, hod_step, "Review", "CONFIRM", "Expired", day(9,3)).await.is_err());
    sql(&owner, &format!("DELETE FROM user_role WHERE user_id='{delegate}' AND role_id='{team_role}'")).await;
    let tx = runtime.begin().await.unwrap();
    assert!(super::probation_authority::current_delegation(&tx, tenant, case.id, delegate, day(9,1)).await.unwrap().is_none());
    tx.commit().await.unwrap();
    assert!(probation_decision::assess(&runtime, tenant, delegate, ScopeType::All, case.id, case.revision, hod_step, "Review", "CONFIRM", "Revoked TEAM", day(9,1)).await.is_err());
    sql(&owner, &format!("INSERT INTO user_role(user_id,role_id) VALUES('{delegate}','{team_role}')")).await;
    // Pending subject facts are protected. Change an upstream manager's team
    // instead, exercising current recursive TEAM scope without bypassing that guard.
    let protected = owner.execute(Statement::from_string(DbBackend::Postgres,
        format!("UPDATE employee SET reporting_manager_id=NULL WHERE tenant_id='{tenant}' AND id='{subject}'"))).await.unwrap_err();
    assert!(protected.to_string().contains("pending probation case must be superseded"), "{protected}");
    sql(&owner, &format!("UPDATE employee SET reporting_manager_id=NULL WHERE tenant_id='{tenant}' AND id='{team_employee}'")).await;
    assert!(probation_decision::assess(&runtime, tenant, delegate, ScopeType::All, case.id, case.revision, hod_step, "Review", "CONFIRM", "Changed team", day(9,1)).await.is_err());
    sql(&owner, &format!("UPDATE employee SET reporting_manager_id='{delegate_employee}' WHERE tenant_id='{tenant}' AND id='{team_employee}'")).await;
    probation_decision::assess(&runtime, tenant, delegate, ScopeType::All, case.id, case.revision, hod_step, "Meets expectations", "CONFIRM", "Recommend", day(9,1)).await.unwrap();
    let recorded = owner.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT hod_decision_scope FROM probation_case_revision WHERE id='{}'",case.id))).await.unwrap().unwrap();
    assert_eq!(recorded.try_get::<String>("", "hod_decision_scope").unwrap(), "TEAM");
    sql(&owner, &format!("DELETE FROM user_role WHERE user_id='{delegate}' AND role_id='{team_role}'")).await;
    assert!(probation_decision::decide(&runtime, tenant, hr, ScopeType::All, case.id, case.revision, hr_step, "CONFIRM", Some(day(9,1)), "Revoked delegate", day(9,2)).await.is_err());
    sql(&owner, &format!("INSERT INTO user_role(user_id,role_id) VALUES('{delegate}','{team_role}')")).await;
    probation_decision::decide(&runtime, tenant, hr, ScopeType::All, case.id, case.revision, hr_step, "CONFIRM", Some(day(9,1)), "Approved", day(9,2)).await.unwrap();
}

async fn fixture() -> DatabaseConnection {
    let path = std::fs::canonicalize(
        std::env::var("HRMS_PROBATION_FIXTURE_MANIFEST")
            .expect("explicit fixture manifest required"),
    )
    .unwrap();
    let m: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&path)
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(m["kind"], "owned-local-controls-fixture-v1");
    let fixture_id = m["fixtureId"].as_str().unwrap();
    assert!(fixture_id.len() == 32 && fixture_id.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
    assert_eq!(m["host"], "127.0.0.1");
    assert_eq!(m["user"], "controls_fixture");
    let root = std::fs::canonicalize(m["root"].as_str().unwrap()).unwrap();
    assert_eq!(path.parent().unwrap(), root);
    let workspace = std::fs::canonicalize(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(root.parent().unwrap(), workspace.join(".codex-tmp"));
    assert_eq!(
        root.file_name().unwrap().to_str().unwrap(),
        format!("controls-fixture-{}", m["fixtureId"].as_str().unwrap())
    );
    let database = m["databases"]["migration"].as_str().unwrap();
    assert_eq!(
        database,
        format!(
            "hrms_controls_migration_{}",
            &m["fixtureId"].as_str().unwrap()[..12]
        )
    );
    let port = m["port"].as_u64().unwrap();
    let mut options = ConnectOptions::new(format!(
        "postgres://controls_fixture@127.0.0.1:{port}/{database}"
    ));
    options.max_connections(1);
    let db = Database::connect(options).await.unwrap();
    let row = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_database() AS db,current_user AS who,inet_server_port() AS port,current_setting('data_directory') AS data_directory"
                .to_owned(),
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<String>("", "db").unwrap(), database);
    assert_eq!(
        row.try_get::<String>("", "who").unwrap(),
        "controls_fixture"
    );
    assert_eq!(row.try_get::<i32>("", "port").unwrap(), port as i32);
    assert_eq!(
        std::fs::canonicalize(row.try_get::<String>("", "data_directory").unwrap()).unwrap(),
        std::fs::canonicalize(root.join("data")).unwrap()
    );
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("SET search_path TO probation_service_{}_k,public", &fixture_id[..12]),
    ))
    .await
    .unwrap();
    db
}
async fn sql<C: ConnectionTrait>(db: &C, source: &str) {
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        source.to_owned(),
    ))
    .await
    .unwrap();
}
#[tokio::test]
#[ignore = "requires explicitly initialized owned migration fixture"]
async fn staged_probation_requires_hod_then_hr_and_commits_one_outcome() {
    let db = fixture().await;
    let tenant = Uuid::from_u128(1);
    let subject = Uuid::from_u128(2);
    let hod_employee = Uuid::from_u128(3);
    let manager = Uuid::from_u128(11);
    let hod = Uuid::from_u128(12);
    let hr = Uuid::from_u128(13);
    let department = Uuid::from_u128(20);
    let workflow = Uuid::from_u128(30);
    let hod_step = Uuid::from_u128(31);
    let hr_step = Uuid::from_u128(32);
    for (actor, action) in [
        (manager, "probation_manage"),
        (hod, "probation_hod"),
        (hr, "probation_hr"),
    ] {
        let role = Uuid::new_v4();
        let permission = Uuid::new_v4();
        sql(
            &db,
            &format!("INSERT INTO \"user\"(id,tenant_id) VALUES('{actor}','{tenant}')"),
        )
        .await;
        sql(
            &db,
            &format!("INSERT INTO role(id,tenant_id) VALUES('{role}','{tenant}')"),
        )
        .await;
        sql(
            &db,
            &format!("INSERT INTO user_role VALUES('{actor}','{role}')"),
        )
        .await;
        sql(
            &db,
            &format!("INSERT INTO permission VALUES('{permission}','employee','{action}')"),
        )
        .await;
        sql(
            &db,
            &format!("INSERT INTO role_permission VALUES('{role}','{permission}')"),
        )
        .await;
        sql(&db,&format!("INSERT INTO permission_scope VALUES('{tenant}','{role}','employee','{action}','ALL')")).await;
    }
    sql(&db,&format!("INSERT INTO department(id,tenant_id,head_employee_id) VALUES('{department}','{tenant}','{hod_employee}')")).await;
    sql(&db,&format!("INSERT INTO employee(id,tenant_id,user_id,department_id,status,date_of_joining,probation_classification) VALUES('{hod_employee}','{tenant}','{hod}','{department}','ACTIVE','2020-01-01','NONE'),('{subject}','{tenant}',NULL,'{department}','PROBATION','2026-06-01','REQUIRED')")).await;
    sql(
        &db,
        &format!(
            "INSERT INTO workflow VALUES('{workflow}','{tenant}','PROBATION_CONFIRMATION',true)"
        ),
    )
    .await;
    sql(&db,&format!("INSERT INTO workflow_step VALUES('{hod_step}','{tenant}','{workflow}',1,'employee:probation_hod','PERMISSION',false),('{hr_step}','{tenant}','{workflow}',2,'employee:probation_hr','PERMISSION',false)")).await;
    let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    probation_policy::configure(
        &db,
        tenant,
        manager,
        0,
        3,
        "HOD_HR",
        Some(workflow),
        "ALL_NEW_HIRES",
        &[],
        date(2026, 1, 1),
        "Initial policy",
    )
    .await
    .unwrap();
    let case = probation_case::start(
        &db,
        tenant,
        manager,
        ScopeType::All,
        subject,
        0,
        date(2026, 8, 31),
    )
    .await
    .unwrap();
    assert_eq!(case.state, "HOD_REVIEW");
    assert_eq!(case.eligible_from, date(2026, 9, 1));
    assert!(probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        hr_step,
        "CONFIRM",
        Some(date(2026, 9, 1)),
        "approved",
        date(2026, 9, 1)
    )
    .await
    .is_err());
    probation_decision::assess(
        &db,
        tenant,
        hod,
        ScopeType::All,
        case.id,
        case.revision,
        hod_step,
        "Meets expectations",
        "CONFIRM",
        "Recommend confirmation",
        date(2026, 9, 1),
    )
    .await
    .unwrap();
    let notification_count=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT count(*) AS count FROM probation_notification_occurrence WHERE case_revision_id='{}'",case.id))).await.unwrap().unwrap().try_get::<i64>("","count").unwrap();
    assert_eq!(
        notification_count, 2,
        "HOD and HR receive one in-app task each"
    );
    assert!(probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        hr_step,
        "CONFIRM",
        Some(date(2026, 8, 31)),
        "approved",
        date(2026, 9, 1)
    )
    .await
    .is_err());
    probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        hr_step,
        "CONFIRM",
        Some(date(2026, 9, 1)),
        "approved",
        date(2026, 9, 1),
    )
    .await
    .unwrap();
    assert!(probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        hr_step,
        "CONFIRM",
        Some(date(2026, 9, 1)),
        "approved",
        date(2026, 9, 1)
    )
    .await
    .is_err());
    let row=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT status,confirmation_provenance,(SELECT count(*) FROM probation_outcome_event WHERE employee_id='{subject}' AND release_status='PENDING') AS events FROM employee WHERE id='{subject}'"))).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "ACTIVE");
    assert_eq!(
        row.try_get::<String>("", "confirmation_provenance")
            .unwrap(),
        "HR_CONFIRMED"
    );
    assert_eq!(row.try_get::<i64>("", "events").unwrap(), 1);
    sql(&db, &format!("UPDATE probation_outcome_event SET release_status='REVIEW_REQUIRED',release_reason='Legacy balance',next_year=2026 WHERE case_revision_id='{}'",case.id)).await;
    assert!(probation_decision::retry_release(
        &db,
        tenant,
        hod,
        ScopeType::All,
        case.id,
        case.revision,
        "Reviewed"
    )
    .await
    .is_err());
    assert!(probation_decision::retry_release(
        &db,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision + 1,
        "Reviewed"
    )
    .await
    .is_err());
    probation_decision::retry_release(
        &db,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        "Balance reconciled",
    )
    .await
    .unwrap();
    assert!(probation_decision::retry_release(
        &db,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        "Duplicate"
    )
    .await
    .is_err());
    let row=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT release_status,next_year,(SELECT count(*) FROM probation_release_review_action WHERE case_revision_id='{}' AND observed_reason='Legacy balance') AS reviews FROM probation_outcome_event WHERE case_revision_id='{}'",case.id,case.id))).await.unwrap().unwrap();
    assert_eq!(
        row.try_get::<String>("", "release_status").unwrap(),
        "PENDING"
    );
    assert_eq!(row.try_get::<i32>("", "next_year").unwrap(), 2026);
    assert_eq!(row.try_get::<i64>("", "reviews").unwrap(), 1);
    let extended_subject = Uuid::from_u128(4);
    sql(&db, &format!("INSERT INTO employee(id,tenant_id,department_id,status,date_of_joining,probation_classification) VALUES('{extended_subject}','{tenant}','{department}','PROBATION','2026-06-01','REQUIRED')")).await;
    let extended = probation_case::start(
        &db,
        tenant,
        manager,
        ScopeType::All,
        extended_subject,
        0,
        date(2026, 8, 31),
    )
    .await
    .unwrap();
    probation_decision::assess(
        &db,
        tenant,
        hod,
        ScopeType::All,
        extended.id,
        extended.revision,
        hod_step,
        "Needs development",
        "EXTEND",
        "Further review needed",
        date(2026, 9, 1),
    )
    .await
    .unwrap();
    assert!(probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        extended.id,
        extended.revision,
        hr_step,
        "EXTEND",
        Some(date(2026, 9, 1)),
        "Further review",
        date(2026, 9, 1)
    )
    .await
    .is_err());
    probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        extended.id,
        extended.revision,
        hr_step,
        "EXTEND",
        Some(date(2026, 10, 1)),
        "Further review",
        date(2026, 9, 1),
    )
    .await
    .unwrap();
    let row=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT e.status,e.probation_end_date,c.state,c.eligible_from,c.revision,(SELECT count(*) FROM probation_outcome_event WHERE employee_id=e.id AND outcome='EXTENDED' AND release_status='NOT_REQUIRED') AS events FROM employee e JOIN probation_case_revision c ON c.employee_id=e.id AND c.revision=2 WHERE e.id='{extended_subject}'"))).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "PROBATION");
    assert_eq!(row.try_get::<String>("", "state").unwrap(), "HOD_REVIEW");
    assert_eq!(
        row.try_get::<NaiveDate>("", "eligible_from").unwrap(),
        date(2026, 10, 1)
    );
    assert_eq!(
        row.try_get::<NaiveDate>("", "probation_end_date").unwrap(),
        date(2026, 9, 30)
    );
    assert_eq!(row.try_get::<i64>("", "events").unwrap(), 1);
    let current = db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT id FROM probation_case_revision WHERE employee_id='{extended_subject}' AND revision=2"))).await.unwrap().unwrap().try_get::<Uuid>("", "id").unwrap();
    assert!(probation_case::reroute(
        &db,
        tenant,
        hod,
        ScopeType::All,
        current,
        2,
        "Change routing",
        date(2026, 9, 1)
    )
    .await
    .is_err());
    let rerouted = probation_case::reroute(
        &db,
        tenant,
        manager,
        ScopeType::All,
        current,
        2,
        "Changed assignment",
        date(2026, 9, 1),
    )
    .await
    .unwrap();
    assert_eq!(rerouted.revision, 3);
    assert_eq!(rerouted.eligible_from, date(2026, 10, 1));
    let row=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT state,routing_actor_user_id,routing_reason FROM probation_case_revision WHERE id='{current}'"))).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "state").unwrap(), "SUPERSEDED");
    assert_eq!(
        row.try_get::<Uuid>("", "routing_actor_user_id").unwrap(),
        manager
    );
    assert!(probation_case::cancel(
        &db,
        tenant,
        hod,
        ScopeType::All,
        rerouted.id,
        rerouted.revision,
        "Cancel"
    )
    .await
    .is_err());
    probation_case::cancel(
        &db,
        tenant,
        manager,
        ScopeType::All,
        rerouted.id,
        rerouted.revision,
        "Case withdrawn",
    )
    .await
    .unwrap();
    let cancelled=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT c.state,e.status FROM probation_case_revision c JOIN employee e ON e.tenant_id=c.tenant_id AND e.id=c.employee_id WHERE c.id='{}'",rerouted.id))).await.unwrap().unwrap();
    assert_eq!(
        cancelled.try_get::<String>("", "state").unwrap(),
        "CANCELLED"
    );
    assert_eq!(
        cancelled.try_get::<String>("", "status").unwrap(),
        "PROBATION"
    );
    let delegated_subject = Uuid::from_u128(6);
    let delegate = Uuid::from_u128(15);
    let delegate_role = Uuid::new_v4();
    let delegate_permission = Uuid::new_v4();
    sql(
        &db,
        &format!("INSERT INTO \"user\"(id,tenant_id) VALUES('{delegate}','{tenant}')"),
    )
    .await;
    sql(
        &db,
        &format!("INSERT INTO role(id,tenant_id) VALUES('{delegate_role}','{tenant}')"),
    )
    .await;
    sql(
        &db,
        &format!("INSERT INTO user_role VALUES('{delegate}','{delegate_role}')"),
    )
    .await;
    sql(
        &db,
        &format!(
            "INSERT INTO permission VALUES('{delegate_permission}','employee','probation_hod')"
        ),
    )
    .await;
    sql(
        &db,
        &format!("INSERT INTO role_permission VALUES('{delegate_role}','{delegate_permission}')"),
    )
    .await;
    sql(&db,&format!("INSERT INTO permission_scope VALUES('{tenant}','{delegate_role}','employee','probation_hod','ALL')")).await;
    let team_role = Uuid::new_v4();
    let delegate_employee = Uuid::new_v4();
    sql(&db, "CREATE TABLE IF NOT EXISTS management_assignment (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, subject_employee_id uuid NOT NULL, manager_employee_id uuid NOT NULL, relationship_type text NOT NULL, status text NOT NULL, effective_from timestamptz NOT NULL, effective_to timestamptz)").await;
    sql(&db, &format!("INSERT INTO role(id,tenant_id) VALUES('{team_role}','{tenant}')")).await;
    sql(&db, &format!("INSERT INTO user_role VALUES('{delegate}','{team_role}')")).await;
    sql(&db, &format!("INSERT INTO role_permission VALUES('{team_role}','{delegate_permission}')")).await;
    sql(&db, &format!("INSERT INTO permission_scope VALUES('{tenant}','{team_role}','employee','probation_hod','TEAM')")).await;
    sql(&db,&format!("INSERT INTO employee(id,tenant_id,user_id,department_id,status,date_of_joining,probation_classification) VALUES('{delegate_employee}','{tenant}','{delegate}','{department}','ACTIVE','2020-01-01','NONE')")).await;
    sql(&db,&format!("INSERT INTO employee(id,tenant_id,department_id,reporting_manager_id,status,date_of_joining,probation_classification) VALUES('{delegated_subject}','{tenant}','{department}','{delegate_employee}','PROBATION','2026-06-01','REQUIRED')")).await;
    let delegated = probation_case::start(
        &db,
        tenant,
        manager,
        ScopeType::All,
        delegated_subject,
        0,
        date(2026, 8, 31),
    )
    .await
    .unwrap();
    assert!(probation_decision::delegate_hod(
        &db,
        tenant,
        delegate,
        ScopeType::All,
        delegated.id,
        delegated.revision,
        hod_step,
        hod,
        ScopeType::All,
        date(2026, 9, 1),
        date(2026, 9, 2),
        "Cover",
        date(2026, 9, 1)
    )
    .await
    .is_err());
    probation_decision::delegate_hod(
        &db,
        tenant,
        hod,
        ScopeType::All,
        delegated.id,
        delegated.revision,
        hod_step,
        delegate,
        ScopeType::Team,
        date(2026, 9, 1),
        date(2026, 9, 2),
        "Cover",
        date(2026, 9, 1),
    )
    .await
    .unwrap();
    probation_decision::assess(
        &db,
        tenant,
        delegate,
        ScopeType::All,
        delegated.id,
        delegated.revision,
        hod_step,
        "Meets expectations",
        "CONFIRM",
        "Recommend",
        date(2026, 9, 1),
    )
    .await
    .unwrap();
    assert!(probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        delegated.id,
        delegated.revision,
        hr_step,
        "CONFIRM",
        Some(date(2026, 9, 1)),
        "approved",
        date(2026, 9, 3)
    )
    .await
    .is_err());
    probation_decision::decide(
        &db,
        tenant,
        hr,
        ScopeType::All,
        delegated.id,
        delegated.revision,
        hr_step,
        "CONFIRM",
        Some(date(2026, 9, 1)),
        "approved",
        date(2026, 9, 2),
    )
    .await
    .unwrap();
    let waiver = Uuid::from_u128(14);
    let role = Uuid::new_v4();
    let permission = Uuid::new_v4();
    sql(
        &db,
        &format!("INSERT INTO \"user\"(id,tenant_id) VALUES('{waiver}','{tenant}')"),
    )
    .await;
    sql(
        &db,
        &format!("INSERT INTO role(id,tenant_id) VALUES('{role}','{tenant}')"),
    )
    .await;
    sql(
        &db,
        &format!("INSERT INTO user_role VALUES('{waiver}','{role}')"),
    )
    .await;
    sql(
        &db,
        &format!("INSERT INTO permission VALUES('{permission}','employee','probation_waive')"),
    )
    .await;
    sql(
        &db,
        &format!("INSERT INTO role_permission VALUES('{role}','{permission}')"),
    )
    .await;
    sql(&db,&format!("INSERT INTO permission_scope VALUES('{tenant}','{role}','employee','probation_waive','ALL')")).await;
    let legacy = Uuid::from_u128(5);
    sql(&db,&format!("INSERT INTO employee(id,tenant_id,department_id,status,date_of_joining,confirmation_date,confirmation_provenance,probation_classification) VALUES('{legacy}','{tenant}','{department}','ACTIVE','2020-01-01','2020-05-01','UNKNOWN','UNKNOWN')")).await;
    let preview = probation_legacy::preview(&db, tenant, waiver, ScopeType::All, legacy)
        .await
        .unwrap();
    assert!(preview.eligible);
    assert!(db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE employee SET probation_classification='NONE' WHERE id='{legacy}'"))).await.is_err());
    assert_eq!(preview.confirmation_date, Some(date(2020, 5, 1)));
    assert!(db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE employee SET probation_classification='LEGACY_EXEMPT',probation_revision=1 WHERE id='{legacy}'"))).await.is_err());
    assert!(
        probation_legacy::exempt(&db, tenant, manager, ScopeType::All, legacy, 0, "reviewed")
            .await
            .is_err()
    );
    assert!(
        probation_legacy::exempt(&db, tenant, waiver, ScopeType::All, legacy, 1, "reviewed")
            .await
            .is_err()
    );
    probation_legacy::exempt(
        &db,
        tenant,
        waiver,
        ScopeType::All,
        legacy,
        0,
        "Historical record checked",
    )
    .await
    .unwrap();
    let preview = probation_legacy::preview(&db, tenant, waiver, ScopeType::All, legacy)
        .await
        .unwrap();
    assert!(!preview.eligible);
    assert_eq!(preview.status, "ACTIVE");
    assert_eq!(preview.classification, "LEGACY_EXEMPT");
    assert_eq!(preview.provenance, "UNKNOWN");
    assert_eq!(preview.confirmation_date, Some(date(2020, 5, 1)));
}
