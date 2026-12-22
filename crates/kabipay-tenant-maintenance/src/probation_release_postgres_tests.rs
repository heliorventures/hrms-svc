//! Opt-in acceptance against one receipted local full-chain fixture.
use chrono::NaiveDate;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires explicitly initialized receipted local full-chain fixture"]
async fn confirmed_cross_year_release_is_capped_and_idempotent() {
    let manifest_path = std::fs::canonicalize(
        std::env::var("HRMS_PROBATION_FIXTURE_MANIFEST").expect("explicit manifest required"),
    )
    .unwrap();
    let m: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&manifest_path)
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(m["kind"], "owned-local-controls-fixture-v1");
    assert_eq!(m["host"], "127.0.0.1");
    assert_eq!(m["user"], "controls_fixture");
    let root = std::fs::canonicalize(m["root"].as_str().unwrap()).unwrap();
    assert_eq!(manifest_path.parent().unwrap(), root);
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
    let receipt_path = root.join("fullchain-2905249e4acd40e5b90cc497f3494aa1/receipt.json");
    let receipt: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(receipt_path)
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(receipt["kind"], "owned-controls-fullchain-v1");
    assert_eq!(receipt["domain"], "leave");
    assert_eq!(
        std::fs::canonicalize(receipt["sourceManifest"].as_str().unwrap()).unwrap(),
        manifest_path
    );
    let database = m["databases"]["leave"].as_str().unwrap();
    assert_eq!(
        database,
        format!(
            "hrms_controls_leave_{}",
            &m["fixtureId"].as_str().unwrap()[..12]
        )
    );
    assert_eq!(receipt["database"], database);
    assert_eq!(receipt["schema"], "controls_chain_1797468273946077900");
    assert_eq!(receipt["tenant"], "ef60c19c-5dfe-4c21-8470-f6338aa0315b");
    let port = m["port"].as_u64().unwrap();
    assert!((1..=65535).contains(&port));
    let mut options = ConnectOptions::new(format!(
        "postgres://controls_fixture@127.0.0.1:{port}/{database}"
    ));
    options.max_connections(1);
    let db = Database::connect(options).await.unwrap();
    let identity = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_database() AS db,current_user AS who,inet_server_port() AS port",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(identity.try_get::<String>("", "db").unwrap(), database);
    assert_eq!(
        identity.try_get::<String>("", "who").unwrap(),
        "controls_fixture"
    );
    assert_eq!(identity.try_get::<i32>("", "port").unwrap(), port as i32);
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        "SET search_path TO controls_chain_1797468273946077900,public",
    ))
    .await
    .unwrap();
    let tenant = Uuid::parse_str("ef60c19c-5dfe-4c21-8470-f6338aa0315b").unwrap();
    let employee = Uuid::parse_str("c0050000-0000-4000-8000-000000000001").unwrap();
    let leave_type = Uuid::parse_str("c0050000-0000-4000-8000-000000000002").unwrap();
    let policy = Uuid::parse_str("c0050000-0000-4000-8000-000000000003").unwrap();
    let probation_policy = Uuid::parse_str("c0050000-0000-4000-8000-000000000004").unwrap();
    let case = Uuid::parse_str("c0050000-0000-4000-8000-000000000005").unwrap();
    let event = Uuid::parse_str("c0050000-0000-4000-8000-000000000006").unwrap();
    let actor = Uuid::parse_str("c0050000-0000-4000-8000-000000000007").unwrap();
    let version = Uuid::parse_str("c0050000-0000-4000-8000-000000000008").unwrap();
    let close = Uuid::parse_str("c0050000-0000-4000-8000-000000000009").unwrap();
    let present=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT EXISTS(SELECT 1 FROM probation_outcome_event WHERE tenant_id='{tenant}' AND id='{event}' AND employee_id='{employee}') AS present"))).await.unwrap().unwrap().try_get::<bool>("","present").unwrap();
    if !present {
      let seed = db.begin().await.unwrap();
      for sql in [
        format!("INSERT INTO employee(id,tenant_id,employee_code,first_name,last_name,status,date_of_joining) VALUES('{employee}','{tenant}','TEST-PROB-RELEASE','Synthetic','Release','ACTIVE','2025-11-15')"),
        format!("INSERT INTO leave_type(id,tenant_id,name,code,carry_forward,max_carry_forward_days) VALUES('{leave_type}','{tenant}','Synthetic leave','TESTPROB',true,1)"),
        format!("INSERT INTO leave_policy(id,tenant_id,leave_type_id,accrual_frequency,accrual_days,updated_at) VALUES('{policy}','{tenant}','{leave_type}','MONTHLY',1.5,'2025-01-01T00:00:00Z')"),
        format!("INSERT INTO leave_policy_effective_version(id,tenant_id,leave_type_id,policy_id,source_policy_updated_at,source_type_updated_at,effective_from,mode,rate,applicable_to,carry_enabled,max_carry_days,expiry_mode,reason,created_by) SELECT '{version}','{tenant}','{leave_type}','{policy}',p.updated_at,t.updated_at,'2025-01-01','MONTHLY',1.5,'ALL',true,1,'STANDARD','Synthetic reviewed policy','{actor}' FROM leave_policy p JOIN leave_type t ON t.id=p.leave_type_id WHERE p.id='{policy}'"),
        format!("INSERT INTO leave_accrual_year_close_evidence(id,tenant_id,employee_id,leave_type_id,earning_year,policy_version_id,revision,opening_carry,used,reserved,encashed,reviewed_by,review_reason) VALUES('{close}','{tenant}','{employee}','{leave_type}',2025,'{version}',1,0,0,0,0,'{actor}','Synthetic reviewed closing obligations')"),
        format!("INSERT INTO leave_accrual_enrollment(tenant_id,employee_id,leave_type_id,year,joining_date,policy_id,policy_updated_at,mode,rate,baseline_actor,baseline_reason) VALUES('{tenant}','{employee}','{leave_type}',2025,'2025-11-15','{policy}','2025-01-01T00:00:00Z','MONTHLY',1.5,'{actor}','Synthetic reviewed opening')"),
        format!("INSERT INTO probation_policy_version(id,tenant_id,version,duration_months,topology,workflow_id,effective_from,reason,created_by) VALUES('{probation_policy}','{tenant}',1,3,'HR_ONLY','{actor}','2025-01-01','Synthetic policy','{actor}')"),
        format!("INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,state,confirmation_date,hr_actor_user_id,decided_at,decision_reason,created_by) VALUES('{case}','{tenant}','{employee}',1,'{probation_policy}','HR_ONLY','2025-11-15','2026-02-15','2026-02-15','CONFIRMED','2026-02-15','{actor}',now(),'Synthetic confirmation','{actor}')"),
        format!("INSERT INTO probation_outcome_event(id,tenant_id,employee_id,case_revision_id,outcome,release_status,confirmation_revision) VALUES('{event}','{tenant}','{employee}','{case}','CONFIRMED','PENDING',1)"),
        format!("UPDATE employee SET confirmation_date='2026-02-15',confirmation_provenance='HR_CONFIRMED',probation_classification='REQUIRED',probation_revision=1 WHERE tenant_id='{tenant}' AND id='{employee}'"),
      ] { seed.execute(Statement::from_string(DbBackend::Postgres,sql)).await.unwrap(); }
      seed.commit().await.unwrap();
    } else {
      db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE probation_outcome_event SET release_status='PENDING',next_year=NULL,claim_token=NULL,claim_until=NULL WHERE tenant_id='{tenant}' AND id='{event}' AND employee_id='{employee}'"))).await.unwrap();
    }
    let today = NaiveDate::from_ymd_opt(2026, 2, 28).unwrap();
    let first = super::probation_release_jobs::run(&db, tenant, today)
        .await
        .unwrap();
    assert_eq!(first.failed, 0);
    assert_eq!(first.processed, 1);
    let query=format!("SELECT release_status,(SELECT count(*) FROM leave_accrual_period WHERE employee_id='{employee}') AS periods,(SELECT count(*) FROM leave_carry_transfer WHERE employee_id='{employee}') AS carries,(SELECT balance_days::text FROM leave_balance WHERE employee_id='{employee}' AND year=2026) AS current_balance,(SELECT balance_days=4 FROM leave_balance WHERE employee_id='{employee}' AND year=2026) AS balance_ok FROM probation_outcome_event WHERE id='{event}'");
    let one = db
        .query_one(Statement::from_string(DbBackend::Postgres, query.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        one.try_get::<String>("", "release_status").unwrap(),
        "COMPLETED"
    );
    assert_eq!(one.try_get::<i64>("", "periods").unwrap(), 4);
    assert_eq!(one.try_get::<i64>("", "carries").unwrap(), 1);
    let balance = one.try_get::<String>("", "current_balance").unwrap();
    assert!(one.try_get::<bool>("", "balance_ok").unwrap());
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("UPDATE probation_outcome_event SET release_status='PENDING' WHERE id='{event}'"),
    ))
    .await
    .unwrap();
    let again = super::probation_release_jobs::run(&db, tenant, today)
        .await
        .unwrap();
    assert_eq!(again.processed, 1);
    let two = db
        .query_one(Statement::from_string(DbBackend::Postgres, query))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(two.try_get::<i64>("", "periods").unwrap(), 4);
    assert_eq!(two.try_get::<i64>("", "carries").unwrap(), 1);
    assert_eq!(
        two.try_get::<String>("", "release_status").unwrap(),
        "COMPLETED"
    );
    assert_eq!(
        two.try_get::<String>("", "current_balance").unwrap(),
        balance
    );

    // Two closed years with a reviewed rate change: each carry must be posted
    // once in order, using each year's policy, protection and closing evidence.
    let employee2=Uuid::parse_str("c0050000-0000-4000-8000-000000000101").unwrap();
    let case2=Uuid::parse_str("c0050000-0000-4000-8000-000000000105").unwrap();
    let event2=Uuid::parse_str("c0050000-0000-4000-8000-000000000106").unwrap();
    let version_old=Uuid::parse_str("c0050000-0000-4000-8000-000000000108").unwrap();
    let role=Uuid::parse_str("c0050000-0000-4000-8000-000000000111").unwrap();
    let scope=Uuid::parse_str("c0050000-0000-4000-8000-000000000112").unwrap();
    let present2=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT EXISTS(SELECT 1 FROM probation_outcome_event WHERE tenant_id='{tenant}' AND id='{event2}' AND employee_id='{employee2}') AS present"))).await.unwrap().unwrap().try_get::<bool>("","present").unwrap();
    if !present2 {
      let seed=db.begin().await.unwrap();
      for sql in [
        format!("INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES('{actor}','{tenant}','synthetic-probation-reviewer','not-a-login') ON CONFLICT(id) DO NOTHING"),
        format!("INSERT INTO role(id,tenant_id,name) VALUES('{role}','{tenant}','Synthetic leave reviewer') ON CONFLICT(id) DO NOTHING"),
        format!("INSERT INTO user_role(user_id,role_id) VALUES('{actor}','{role}') ON CONFLICT DO NOTHING"),
        format!("INSERT INTO role_permission(role_id,permission_id) SELECT '{role}',id FROM permission WHERE resource='leave' AND action='manage' ON CONFLICT DO NOTHING"),
        format!("INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES('{scope}','{tenant}','{role}','leave','manage','ALL') ON CONFLICT DO NOTHING"),
        format!("INSERT INTO employee(id,tenant_id,employee_code,first_name,last_name,status,date_of_joining) VALUES('{employee2}','{tenant}','TEST-PROB-RELEASE-TWO','Synthetic','TwoYear','ACTIVE','2024-11-15')"),
        format!("INSERT INTO leave_policy_effective_version(id,tenant_id,leave_type_id,policy_id,source_policy_updated_at,source_type_updated_at,effective_from,mode,rate,applicable_to,carry_enabled,max_carry_days,expiry_mode,reason,created_by) SELECT '{version_old}','{tenant}','{leave_type}','{policy}',p.updated_at,t.updated_at,'2024-01-01','MONTHLY',1,'ALL',true,1,'CONFIRMATION_DELAYED','Synthetic reviewed earlier rate and protection','{actor}' FROM leave_policy p JOIN leave_type t ON t.id=p.leave_type_id WHERE p.id='{policy}'"),
        format!("INSERT INTO leave_accrual_enrollment(tenant_id,employee_id,leave_type_id,year,joining_date,policy_id,policy_updated_at,mode,rate,baseline_actor,baseline_reason) VALUES('{tenant}','{employee2}','{leave_type}',2024,'2024-11-15','{policy}','2025-01-01T00:00:00Z','MONTHLY',1,'{actor}','Synthetic reviewed opening'),('{tenant}','{employee2}','{leave_type}',2025,'2024-11-15','{policy}','2025-01-01T00:00:00Z','MONTHLY',1.5,'{actor}','Synthetic reviewed opening')"),
        format!("INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,state,confirmation_date,hr_actor_user_id,decided_at,decision_reason,created_by) VALUES('{case2}','{tenant}','{employee2}',1,'{probation_policy}','HR_ONLY','2024-11-15','2025-02-15','2025-02-15','CONFIRMED','2026-02-15','{actor}',now(),'Synthetic confirmation','{actor}')"),
        format!("INSERT INTO probation_outcome_event(id,tenant_id,employee_id,case_revision_id,outcome,release_status,confirmation_revision) VALUES('{event2}','{tenant}','{employee2}','{case2}','CONFIRMED','PENDING',1)"),
        format!("UPDATE employee SET confirmation_date='2026-02-15',confirmation_provenance='HR_CONFIRMED',probation_classification='REQUIRED',probation_revision=1 WHERE tenant_id='{tenant}' AND id='{employee2}'"),
      ] { seed.execute(Statement::from_string(DbBackend::Postgres,sql)).await.unwrap(); }
      seed.commit().await.unwrap();
    } else {
      db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE probation_outcome_event SET release_status='PENDING',next_year=NULL,claim_token=NULL,claim_until=NULL WHERE tenant_id='{tenant}' AND id='{event2}' AND employee_id='{employee2}'"))).await.unwrap();
    }
    let close_count=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT count(*) AS n FROM leave_accrual_year_close_evidence WHERE tenant_id='{tenant}' AND employee_id='{employee2}' AND leave_type_id='{leave_type}'"))).await.unwrap().unwrap().try_get::<i64>("","n").unwrap();
    if close_count<2 {
      use kabipay_leave::services::policy_history::{record_year_close_review,YearCloseReview};
      use rust_decimal::Decimal;
      let review=||YearCloseReview{employee:employee2,leave_type,year:2024,policy_version:version_old,opening_carry:Decimal::ZERO,used:Decimal::ZERO,reserved:Decimal::ZERO,encashed:Decimal::ZERO,reason:"Synthetic reviewed close"};
      assert!(record_year_close_review(&db,tenant,Uuid::new_v4(),today,review()).await.is_err());
      let old_exists=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT EXISTS(SELECT 1 FROM leave_accrual_year_close_evidence WHERE tenant_id='{tenant}' AND employee_id='{employee2}' AND leave_type_id='{leave_type}' AND earning_year=2024) AS present"))).await.unwrap().unwrap().try_get::<bool>("","present").unwrap();
      if !old_exists { record_year_close_review(&db,tenant,actor,today,review()).await.unwrap(); }
      record_year_close_review(&db,tenant,actor,today,YearCloseReview{employee:employee2,leave_type,year:2025,policy_version:version,opening_carry:Decimal::new(15,1),used:Decimal::ZERO,reserved:Decimal::ZERO,encashed:Decimal::ZERO,reason:"Synthetic reviewed close"}).await.unwrap();
    } else { assert_eq!(close_count,2); }
    let scheduled=kabipay_leave::services::policy_accrual::run_batch(&db,tenant,2026,today,Some(employee),1).await.unwrap();
    assert_eq!(scheduled.len(),1);
    assert_eq!(scheduled[0].employee_id,employee2);
    assert!(scheduled[0].review.as_deref().unwrap().contains("release must complete"));
    let result=super::probation_release_jobs::run(&db,tenant,today).await.unwrap();
    assert_eq!(result.failed,0);
    assert_eq!(result.processed,1);
    let second=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT release_status,(SELECT count(*) FROM leave_carry_transfer WHERE tenant_id='{tenant}' AND employee_id='{employee2}') AS carries,(SELECT count(*) FROM probation_release_reconciliation WHERE tenant_id='{tenant}' AND employee_id='{employee2}') AS years,(SELECT balance_days=4 FROM leave_balance WHERE tenant_id='{tenant}' AND employee_id='{employee2}' AND year=2026) AS balance_ok,(SELECT expired=18.5 AND carried=1 FROM probation_release_reconciliation WHERE tenant_id='{tenant}' AND employee_id='{employee2}' AND earning_year=2025) AS close_ok,(SELECT expired=0 AND carried=1.5 FROM probation_release_reconciliation WHERE tenant_id='{tenant}' AND employee_id='{employee2}' AND earning_year=2024) AS protection_ok FROM probation_outcome_event WHERE tenant_id='{tenant}' AND id='{event2}'"))).await.unwrap().unwrap();
    assert_eq!(second.try_get::<String>("","release_status").unwrap(),"COMPLETED");
    assert_eq!(second.try_get::<i64>("","carries").unwrap(),2);
    assert_eq!(second.try_get::<i64>("","years").unwrap(),3);
    assert!(second.try_get::<bool>("","balance_ok").unwrap());
    assert!(second.try_get::<bool>("","close_ok").unwrap());
    assert!(second.try_get::<bool>("","protection_ok").unwrap());
    db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE probation_outcome_event SET release_status='PENDING',next_year=NULL WHERE tenant_id='{tenant}' AND id='{event2}'"))).await.unwrap();
    let retry=super::probation_release_jobs::run(&db,tenant,today).await.unwrap();
    assert_eq!(retry.failed,0);
    assert_eq!(retry.processed,1);
    let counts=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT (SELECT count(*) FROM leave_carry_transfer WHERE tenant_id='{tenant}' AND employee_id='{employee2}') AS carries,(SELECT count(*) FROM probation_release_reconciliation WHERE tenant_id='{tenant}' AND employee_id='{employee2}') AS years,(SELECT balance_days=4 FROM leave_balance WHERE tenant_id='{tenant}' AND employee_id='{employee2}' AND year=2026) AS balance_ok,(SELECT release_status FROM probation_outcome_event WHERE tenant_id='{tenant}' AND id='{event2}') AS status"))).await.unwrap().unwrap();
    assert_eq!(counts.try_get::<i64>("","carries").unwrap(),2);
    assert_eq!(counts.try_get::<i64>("","years").unwrap(),3);
    assert!(counts.try_get::<bool>("","balance_ok").unwrap());
    assert_eq!(counts.try_get::<String>("","status").unwrap(),"COMPLETED");

    db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE leave_policy SET updated_at='2026-03-01T00:00:00Z' WHERE tenant_id='{tenant}' AND id='{policy}'"))).await.unwrap();
    db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE probation_outcome_event SET release_status='PENDING',next_year=NULL WHERE tenant_id='{tenant}' AND id='{event2}'"))).await.unwrap();
    let changed=super::probation_release_jobs::run(&db,tenant,today).await.unwrap();
    assert_eq!(changed.processed,1);
    let parked=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT release_status,release_reason FROM probation_outcome_event WHERE tenant_id='{tenant}' AND id='{event2}'"))).await.unwrap().unwrap();
    assert_eq!(parked.try_get::<String>("","release_status").unwrap(),"REVIEW_REQUIRED");
    assert!(parked.try_get::<String>("","release_reason").unwrap().contains("reviewed effective version"));
    let latest=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT max(effective_from) AS date FROM leave_policy_effective_version WHERE tenant_id='{tenant}' AND leave_type_id='{leave_type}'"))).await.unwrap().unwrap().try_get::<NaiveDate>("","date").unwrap();
    let future=latest.checked_add_months(chrono::Months::new(12)).unwrap();
    assert!(kabipay_leave::services::policy_history::snapshot_current_policy(&db,tenant,Uuid::new_v4(),policy,future,"CONFIRMATION_DELAYED","Synthetic review").await.is_err());
    kabipay_leave::services::policy_history::snapshot_current_policy(&db,tenant,actor,policy,future,"CONFIRMATION_DELAYED","Synthetic reviewed policy change").await.unwrap();
    db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE probation_outcome_event SET release_status='PENDING',next_year=NULL WHERE tenant_id='{tenant}' AND id='{event2}'"))).await.unwrap();
    let recovered=super::probation_release_jobs::run(&db,tenant,today).await.unwrap();
    assert_eq!(recovered.processed,1);
    let recovered_status=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT release_status FROM probation_outcome_event WHERE tenant_id='{tenant}' AND id='{event2}'"))).await.unwrap().unwrap();
    assert_eq!(recovered_status.try_get::<String>("","release_status").unwrap(),"COMPLETED");

    // Imported ACTIVE staff keep their classification and confirmation facts,
    // but may accrue only after an explicit opening review for each year/type.
    let legacy=Uuid::parse_str("c0050000-0000-4000-8000-000000000201").unwrap();
    let legacy_review=Uuid::parse_str("c0050000-0000-4000-8000-000000000202").unwrap();
    let present3=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT EXISTS(SELECT 1 FROM employee WHERE tenant_id='{tenant}' AND id='{legacy}' AND probation_classification='LEGACY_EXEMPT') AS present"))).await.unwrap().unwrap().try_get::<bool>("","present").unwrap();
    if !present3 {
      let seed=db.begin().await.unwrap();
      for sql in [
        format!("INSERT INTO employee(id,tenant_id,employee_code,first_name,last_name,status,date_of_joining) VALUES('{legacy}','{tenant}','TEST-LEGACY-OPENING','Synthetic','Legacy','ACTIVE','2026-01-01')"),
        // Model an ACTIVE/UNKNOWN row that existed before 0138's insert trigger.
        format!("UPDATE employee SET probation_classification='UNKNOWN' WHERE tenant_id='{tenant}' AND id='{legacy}'"),
        format!("INSERT INTO probation_legacy_review(id,tenant_id,employee_id,employee_revision,actor_user_id,reason,observed_joining_date,observed_confirmation_date,observed_provenance) VALUES('{legacy_review}','{tenant}','{legacy}',1,'{actor}','Synthetic legacy review','2026-01-01',NULL,'UNKNOWN')"),
        format!("UPDATE employee SET probation_classification='LEGACY_EXEMPT',probation_revision=1 WHERE tenant_id='{tenant}' AND id='{legacy}'"),
      ] { seed.execute(Statement::from_string(DbBackend::Postgres,sql)).await.unwrap(); }
      seed.commit().await.unwrap();
      let missing=kabipay_leave::services::policy_accrual::provision_employee_history(&db,tenant,legacy,today,None,3).await.unwrap();
      assert!(missing.outcomes[0].outcome.review.is_some());
      db.execute(Statement::from_string(DbBackend::Postgres,format!("INSERT INTO leave_accrual_enrollment(tenant_id,employee_id,leave_type_id,year,joining_date,policy_id,policy_updated_at,mode,rate) SELECT '{tenant}','{legacy}','{leave_type}',2026,'2026-01-01','{policy}',p.updated_at,'MONTHLY',1.5 FROM leave_policy p WHERE p.tenant_id='{tenant}' AND p.id='{policy}'"))).await.unwrap();
      let unreviewed=kabipay_leave::services::policy_accrual::provision_employee_history(&db,tenant,legacy,today,None,3).await.unwrap();
      assert!(unreviewed.outcomes[0].outcome.review.is_some());
      db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE leave_accrual_enrollment SET baseline_actor='{actor}',baseline_reason='Synthetic reviewed opening' WHERE tenant_id='{tenant}' AND employee_id='{legacy}' AND leave_type_id='{leave_type}' AND year=2026"))).await.unwrap();
    }
    let reviewed=kabipay_leave::services::policy_accrual::provision_employee_history(&db,tenant,legacy,today,None,3).await.unwrap();
    assert!(reviewed.outcomes[0].outcome.review.is_none());
    let legacy_balance=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT balance_days=3 AS ok FROM leave_balance WHERE tenant_id='{tenant}' AND employee_id='{legacy}' AND leave_type_id='{leave_type}' AND year=2026"))).await.unwrap().unwrap();
    assert!(legacy_balance.try_get::<bool>("","ok").unwrap());

    let employee3=Uuid::parse_str("c0050000-0000-4000-8000-000000000301").unwrap();
    let case3=Uuid::parse_str("c0050000-0000-4000-8000-000000000305").unwrap();
    let event3=Uuid::parse_str("c0050000-0000-4000-8000-000000000306").unwrap();
    let present4=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT EXISTS(SELECT 1 FROM probation_outcome_event WHERE tenant_id='{tenant}' AND id='{event3}' AND employee_id='{employee3}') AS present"))).await.unwrap().unwrap().try_get::<bool>("","present").unwrap();
    if !present4 {
      let seed=db.begin().await.unwrap();
      for sql in [
        format!("INSERT INTO employee(id,tenant_id,employee_code,first_name,last_name,status,date_of_joining) VALUES('{employee3}','{tenant}','TEST-PROB-ENCASHED','Synthetic','Encashed','ACTIVE','2025-11-15')"),
        format!("INSERT INTO leave_accrual_enrollment(tenant_id,employee_id,leave_type_id,year,joining_date,policy_id,policy_updated_at,mode,rate,baseline_actor,baseline_reason) SELECT '{tenant}','{employee3}','{leave_type}',2025,'2025-11-15','{policy}',p.updated_at,'MONTHLY',1.5,'{actor}','Synthetic reviewed opening' FROM leave_policy p WHERE p.tenant_id='{tenant}' AND p.id='{policy}'"),
        format!("INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,state,confirmation_date,hr_actor_user_id,decided_at,decision_reason,created_by) VALUES('{case3}','{tenant}','{employee3}',1,'{probation_policy}','HR_ONLY','2025-11-15','2026-02-15','2026-02-15','CONFIRMED','2026-02-15','{actor}',now(),'Synthetic confirmation','{actor}')"),
        format!("INSERT INTO probation_outcome_event(id,tenant_id,employee_id,case_revision_id,outcome,release_status,confirmation_revision) VALUES('{event3}','{tenant}','{employee3}','{case3}','CONFIRMED','PENDING',1)"),
        format!("UPDATE employee SET confirmation_date='2026-02-15',confirmation_provenance='HR_CONFIRMED',probation_classification='REQUIRED',probation_revision=1 WHERE tenant_id='{tenant}' AND id='{employee3}'"),
      ] { seed.execute(Statement::from_string(DbBackend::Postgres,sql)).await.unwrap(); }
      seed.commit().await.unwrap();
    } else {
      db.execute(Statement::from_string(DbBackend::Postgres,format!("UPDATE probation_outcome_event SET release_status='PENDING',next_year=NULL WHERE tenant_id='{tenant}' AND id='{event3}'"))).await.unwrap();
    }
    let encash_reviewed=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT EXISTS(SELECT 1 FROM leave_accrual_year_close_evidence WHERE tenant_id='{tenant}' AND employee_id='{employee3}' AND leave_type_id='{leave_type}' AND earning_year=2025 AND encashed=0.5) AS present"))).await.unwrap().unwrap().try_get::<bool>("","present").unwrap();
    if !encash_reviewed {
      use kabipay_leave::services::policy_history::{record_year_close_review,YearCloseReview};
      use rust_decimal::Decimal;
      record_year_close_review(&db,tenant,actor,today,YearCloseReview{employee:employee3,leave_type,year:2025,policy_version:version,opening_carry:Decimal::ZERO,used:Decimal::ZERO,reserved:Decimal::ZERO,encashed:Decimal::new(5,1),reason:"Synthetic reviewed encashment"}).await.unwrap();
    }
    let encash_result=super::probation_release_jobs::run(&db,tenant,today).await.unwrap();
    assert_eq!(encash_result.processed,1);
    let encash_close=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT expired=0.5 AND carried=1 AS ok FROM probation_release_reconciliation WHERE tenant_id='{tenant}' AND employee_id='{employee3}' AND earning_year=2025"))).await.unwrap().unwrap();
    assert!(encash_close.try_get::<bool>("","ok").unwrap());
}
