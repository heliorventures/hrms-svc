//! Runs only against the explicitly owned controls fixture.
use kabipay_employee::services::employee_code_service as codes;
use kabipay_tenant_import::{apply::lock_reviewed_tables, preview::TableState};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;

fn sql(query: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, values)
}
async fn fixture() -> DatabaseConnection {
    let path = std::fs::canonicalize(std::env::var("HRMS_CONTROLS_EMPLOYEE_FIXTURE_MANIFEST").expect("owned fixture manifest required")).unwrap();
    let m: serde_json::Value = serde_json::from_str(std::fs::read_to_string(&path).unwrap().trim_start_matches('\u{feff}')).unwrap();
    assert_eq!(m["kind"], "owned-local-controls-fixture-v1");
    assert_eq!(m["host"], "127.0.0.1");
    assert_eq!(m["user"], "controls_fixture");
    let root = std::fs::canonicalize(m["root"].as_str().unwrap()).unwrap();
    assert_eq!(path.parent().unwrap(), root);
    let expected = std::fs::canonicalize(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().join(".codex-tmp")).unwrap();
    assert_eq!(root.parent().unwrap(), expected);
    assert!(root.file_name().unwrap().to_str().unwrap().starts_with("controls-fixture-"));
    let name = m["databases"]["employee"].as_str().unwrap();
    assert_eq!(name, format!("hrms_controls_employee_{}", &m["fixtureId"].as_str().unwrap()[..12]));
    let port = m["port"].as_u64().unwrap();
    let db = Database::connect(format!("postgres://controls_fixture@127.0.0.1:{port}/{name}")).await.unwrap();
    let identity = db.query_one(sql("SELECT current_database() AS db,current_user AS who,inet_server_port() AS port,current_setting('data_directory') AS data", vec![])).await.unwrap().unwrap();
    assert_eq!(identity.try_get::<String>("", "db").unwrap(), name);
    assert_eq!(identity.try_get::<String>("", "who").unwrap(), "controls_fixture");
    assert_eq!(identity.try_get::<i32>("", "port").unwrap(), port as i32);
    assert_eq!(std::fs::canonicalize(identity.try_get::<String>("", "data").unwrap()).unwrap(), std::fs::canonicalize(m["data"].as_str().unwrap()).unwrap());
    db
}

#[tokio::test]
#[ignore = "requires this run's explicitly initialized owned employee PostgreSQL fixture"]
async fn import_lock_serializes_interactive_allocation_and_fresh_snapshot() {
    let db = fixture().await;
    let tenant = Uuid::parse_str("00000000-0000-0000-0000-000000000101").unwrap();
    let actor = Uuid::new_v4();
    let role = Uuid::new_v4();
    db.execute(sql("INSERT INTO \"user\"(id,tenant_id,username,is_active) VALUES($1,$2,$3,true)", vec![actor.into(),tenant.into(),format!("import-race-{actor}").into()])).await.unwrap();
    db.execute(sql("INSERT INTO role(id,tenant_id,name,is_system_role) VALUES($1,$2,$3,false)", vec![role.into(),tenant.into(),format!("import-race-{role}").into()])).await.unwrap();
    db.execute(sql("INSERT INTO user_role(user_id,role_id) VALUES($1,$2)", vec![actor.into(),role.into()])).await.unwrap();
    db.execute(sql("INSERT INTO role_permission(role_id,permission_id) SELECT $1,id FROM permission WHERE resource='employee' AND action='write'", vec![role.into()])).await.unwrap();
    db.execute(sql("INSERT INTO permission_scope(tenant_id,role_id,resource,action,scope_type) SELECT $1,$2,resource,action,'ALL' FROM permission WHERE resource='employee' AND action='write'", vec![tenant.into(),role.into()])).await.unwrap();
    // PostgreSQL propagates LOCK TABLE on a view to its underlying relation.
    // This valid import schema binds the fixture's real employee table.
    let schema = format!("tenant_locks_{}", Uuid::new_v4().simple());
    db.execute(Statement::from_string(DbBackend::Postgres, format!("CREATE SCHEMA \"{schema}\""))).await.unwrap();
    db.execute(Statement::from_string(DbBackend::Postgres, format!("CREATE VIEW \"{schema}\".employee AS SELECT * FROM public.employee"))).await.unwrap();
    let import = db.begin().await.unwrap();
    let tables = vec![TableState { name: "employee".into(), rows: 0, fingerprint: String::new() }];
    lock_reviewed_tables(&import, tenant, &schema, &tables, false).await.unwrap();
    let (format, high, _) = codes::load_or_bootstrap(&import, tenant).await.unwrap();
    let historical = format.next(high + 1).unwrap();
    let imported_id = Uuid::new_v4();
    import.execute(sql("INSERT INTO employee(id,tenant_id,employee_code,first_name,last_name,status,date_of_joining) VALUES($1,$2,$3,'Import','Race','ACTIVE','2020-01-01')", vec![imported_id.into(), tenant.into(), historical.into()])).await.unwrap();
    let waiter_db = db.clone();
    let mut waiter = tokio::spawn(async move {
        // This legacy fixture proves the real helper/allocator lock contract.
        // Full Employee creation/admission uses the separate actual-chain signed
        // barrier and current controls native, never a missing-table fallback.
        let allocation = waiter_db.begin().await.unwrap();
        allocation.execute(sql("SELECT pg_advisory_xact_lock(hashtextextended($1,0))", vec![format!("company-account-admin:{tenant}").into()])).await.unwrap();
        codes::lock_allocation(&allocation, tenant).await.unwrap();
        let code = codes::allocate(&allocation, tenant, None).await.unwrap();
        allocation.commit().await.unwrap();
        code
    });
    assert!(tokio::time::timeout(std::time::Duration::from_millis(150), &mut waiter).await.is_err());
    import.commit().await.unwrap();
    let allocated = tokio::time::timeout(std::time::Duration::from_secs(10), waiter).await.unwrap().unwrap();
    assert_eq!(allocated, format.next(high + 2).unwrap());
    let rollback = db.begin().await.unwrap();
    codes::lock_allocation(&rollback, tenant).await.unwrap();
    let unused = codes::allocate(&rollback, tenant, None).await.unwrap();
    rollback.rollback().await.unwrap();
    let retry = db.begin().await.unwrap();
    codes::lock_allocation(&retry, tenant).await.unwrap();
    assert_eq!(codes::allocate(&retry, tenant, None).await.unwrap(), unused);
    retry.rollback().await.unwrap();

    // An import transaction that begins before a competing writer commits must
    // see that commit when it recomputes the reviewed state after its lock wait.
    let writer = db.begin().await.unwrap();
    writer.execute(sql("SELECT pg_advisory_xact_lock(hashtextextended($1,0))", vec![format!("company-account-admin:{tenant}").into()])).await.unwrap();
    codes::lock_allocation(&writer, tenant).await.unwrap();
    let code = codes::allocate(&writer, tenant, None).await.unwrap();
    writer.execute(sql("INSERT INTO employee(id,tenant_id,employee_code,first_name,last_name,status,date_of_joining) VALUES($1,$2,$3,'Before','Review','ACTIVE','2020-01-01')", vec![Uuid::new_v4().into(), tenant.into(), code.into()])).await.unwrap();
    let review = db.begin().await.unwrap();
    review.execute(sql("SET TRANSACTION ISOLATION LEVEL READ COMMITTED", vec![])).await.unwrap();
    let count_sql = "SELECT count(*) AS n FROM employee WHERE tenant_id=$1";
    let before = review.query_one(sql(count_sql, vec![tenant.into()])).await.unwrap().unwrap().try_get::<i64>("", "n").unwrap();
    let mut review_waiter = tokio::spawn(async move {
        lock_reviewed_tables(&review, tenant, &schema, &tables, false).await.unwrap();
        let after = review.query_one(sql(count_sql, vec![tenant.into()])).await.unwrap().unwrap().try_get::<i64>("", "n").unwrap();
        review.rollback().await.unwrap();
        after
    });
    assert!(tokio::time::timeout(std::time::Duration::from_millis(150), &mut review_waiter).await.is_err());
    writer.commit().await.unwrap();
    assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(10), review_waiter).await.unwrap().unwrap(), before + 1);
}

#[tokio::test]
#[ignore = "requires this run's explicitly initialized owned employee PostgreSQL fixture"]
async fn locked_import_revalidation_rejects_changed_reviewed_digest() {
    use kabipay_tenant_import::{apply::revalidate_reviewed_plan, contract::{ImportPackage, Period, Source}, options::ImportOptions, preview};
    let db = fixture().await;
    let tenant = Uuid::parse_str("00000000-0000-0000-0000-000000000101").unwrap();
    let schema = format!("tenant_review_{}", Uuid::new_v4().simple());
    db.execute(Statement::from_string(DbBackend::Postgres, format!("CREATE SCHEMA \"{schema}\""))).await.unwrap();
    db.execute(Statement::from_string(DbBackend::Postgres, format!("CREATE TABLE \"{schema}\".employee(id uuid PRIMARY KEY, tenant_id uuid NOT NULL, employee_code text NOT NULL)"))).await.unwrap();
    let package = ImportPackage { company_payroll_policy: None, format: "fixture".into(), version: 1,
        source: Source { file_label: "fixture".into(), file_hash: "fixture".into(), profile: "fixture".into(), profile_version: 1, formula_results: "fixture".into() },
        tenant_code: "fixture".into(), salary_effective_from: None, salary_effective_policy: "fixed".into(),
        leave_as_of: chrono::NaiveDate::from_ymd_opt(2020,1,1).unwrap(), period: Period { year: 2020, month: 1 },
        employees: vec![], configuration: serde_json::json!({}), issues: vec![] };
    let options = ImportOptions { tenant_id: tenant, tenant_code: "fixture".into(), schema_name: schema.clone(),
        db_host: "127.0.0.1".into(), connection_host: None, db_name: "fixture".into(), actor_id: Uuid::new_v4(), probation_import_mode: Some("HISTORICAL".into()), new_hire_code_override_reason: None,
        preserved_usernames: vec![], reviewed_absent_usernames: vec![], login_by_employee_code: Default::default(),
        payroll_excluded_employee_ids: vec![], runtime_contract_version: 1, review_reference: None,
        reset_delete_tables: vec![], reset_retain_tables: vec![], reset_truncate_tables: vec![], replacement_backup: Default::default() };
    let reviewed = preview::preview(&db, &package, &options, "fixture-hash", false).await.unwrap();
    db.execute(Statement::from_string(DbBackend::Postgres, format!("INSERT INTO \"{schema}\".employee VALUES ('{}','{tenant}','EMP0001')", Uuid::new_v4()))).await.unwrap();
    let tx = db.begin().await.unwrap();
    lock_reviewed_tables(&tx, tenant, &schema, &reviewed.tables, false).await.unwrap();
    let error = revalidate_reviewed_plan(&tx, &package, &options, "fixture-hash", false, &reviewed.digest).await.unwrap_err();
    assert_eq!(error.to_string(), "TARGET_CHANGED_REVIEW_A_NEW_PREVIEW");
    tx.rollback().await.unwrap();
}

#[path = "../../kabipay-employee/examples/support/owned_organization_employee.rs"]
mod owned_organization_employee;

/// Coordinates the real import lock helper with the separately signed Employee
/// HTTP driver. Alias views lock the exact existing fullchain relations.
#[tokio::test]
#[ignore = "requires the exact owned signed organization employee workflow receipt"]
async fn organization_employee_import_barrier_owned() {
    use sha2::{Digest, Sha256};
    use std::{io::Write, path::PathBuf};
    let receipt = PathBuf::from(std::env::var("HRMS_ORG_IMPORT_CONTENTION_RECEIPT").unwrap()).canonicalize().unwrap();
    assert_eq!(receipt, PathBuf::from(std::env::var("KABIPAY_ORGANIZATION_EMPLOYEE_FIXTURE").unwrap()).canonicalize().unwrap());
    let directory = PathBuf::from(std::env::var("HRMS_ORG_IMPORT_CONTENTION_DIRECTORY").unwrap()).canonicalize().unwrap();
    assert_eq!(directory.parent(), receipt.parent());
    let nonce = Uuid::parse_str(&std::env::var("HRMS_ORG_IMPORT_CONTENTION_NONCE").unwrap()).unwrap();
    assert!(!nonce.is_nil());
    assert_eq!(directory.file_name().unwrap().to_str().unwrap(), format!("signed-employee-{}", nonce.simple()));
    let receipt_hash = format!("{:x}", Sha256::digest(std::fs::read(&receipt).unwrap()));
    let owned = owned_organization_employee::OwnedEmployee::load().unwrap();
    let db = owned.connect(&owned.target, "controls_fixture").await.unwrap();
    let tenant = owned_organization_employee::OwnedEmployee::tenant(&owned.target).unwrap();
    let target = owned_organization_employee::OwnedEmployee::schema(&owned.target).unwrap();
    let database = owned.target["database"].as_str().unwrap();
    let alias = format!("tenant_org_lock_{}", nonce.simple());
    let rows = db.query_all(sql("SELECT tablename FROM pg_tables WHERE schemaname=$1 ORDER BY tablename", vec![target.to_owned().into()])).await.unwrap();
    let names: Vec<String> = rows.into_iter().map(|r| r.try_get("", "tablename").unwrap()).collect();
    assert!(!names.is_empty());
    assert!(names.iter().any(|name| name == "employee"));
    assert!(names.iter().any(|name| name == "organization_resource_version"));
    assert!(names.iter().all(|name| kabipay_tenant_import::preview::safe_identifier(name)));
    db.execute(Statement::from_string(DbBackend::Postgres, format!("CREATE SCHEMA \"{alias}\""))).await.unwrap();
    for name in &names {
        db.execute(Statement::from_string(DbBackend::Postgres, format!("CREATE VIEW \"{alias}\".\"{name}\" AS SELECT * FROM \"{target}\".\"{name}\""))).await.unwrap();
    }
    let tables: Vec<TableState> = names.iter().map(|name| TableState { name: name.clone(), rows: 0, fingerprint: String::new() }).collect();
    let tx = db.begin().await.unwrap();
    lock_reviewed_tables(&tx, tenant, &alias, &tables, false).await.unwrap();
    let pid: i32 = tx.query_one(sql("SELECT pg_backend_pid() AS pid", vec![])).await.unwrap().unwrap().try_get("", "pid").unwrap();
    let binding = serde_json::json!({"kind":"owned-org-import-barrier-v1","state":"LOCKED","receiptSha256":receipt_hash,"nonce":nonce.to_string(),"database":database,"schema":target,"aliasSchema":alias,"tenant":tenant,"pid":pid,"tables":names});
    let write_new = |name: &str, value: &serde_json::Value| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(directory.join(name)).unwrap();
        file.write_all(serde_json::to_string(value).unwrap().as_bytes()).unwrap();
        file.sync_all().unwrap();
    };
    write_new("import-locked.json", &binding);
    let release_path = directory.join("import-release.json");
    let release = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            if release_path.exists() { break std::fs::read_to_string(&release_path).unwrap(); }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }).await.expect("signed command did not release import barrier");
    let release: serde_json::Value = serde_json::from_str(&release).unwrap();
    assert_eq!(release["nonce"], nonce.to_string());
    assert_eq!(release["receiptSha256"], receipt_hash);
    tx.rollback().await.unwrap();
    let mut completed = binding;
    completed["state"] = "RELEASED".into();
    write_new("import-complete.json", &completed);
}
