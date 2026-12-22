//! Execute only against the explicitly owned, loopback payroll fixture.
use kabipay_payables::*;
use sea_orm::{ConnectionTrait, Database, DbBackend, Statement, TransactionTrait};
use serde_json::json;
use uuid::Uuid;
const MANIFEST:&str="D:/work/heliorventures/.codex-tmp/controls-fixture-7c673aed04e640249d68b0202e0cd96a/manifest.json";

#[tokio::test]
#[ignore = "explicit owned local payroll fixture only"]
async fn workbench_returns_first_page_when_more_than_two_hundred_claims_qualify() {
    let text = std::fs::read_to_string(MANIFEST).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap();
    assert_eq!(manifest["kind"], "owned-local-controls-fixture-v1");
    assert_eq!(manifest["host"], "127.0.0.1");
    assert_eq!(manifest["user"], "controls_fixture");
    let root = manifest["root"].as_str().unwrap().replace('\\', "/");
    let suffix = root
        .strip_prefix("D:/work/heliorventures/.codex-tmp/controls-fixture-")
        .unwrap();
    assert_eq!(suffix.len(), 32);
    assert!(suffix.bytes().all(|b| b.is_ascii_hexdigit()));
    let port = manifest["port"]
        .as_u64()
        .filter(|p| *p > 1024 && *p < 65536)
        .unwrap();
    let database = manifest["databases"]["payroll"].as_str().unwrap();
    assert!(database.starts_with("hrms_controls_payroll_"));
    assert!(database
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let db = Database::connect(format!(
        "postgres://controls_fixture@127.0.0.1:{port}/{database}?sslmode=disable"
    ))
    .await
    .unwrap();
    let actual=db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port")).await.unwrap().unwrap();
    assert_eq!(actual.try_get::<String>("", "db").unwrap(), database);
    assert_eq!(
        actual.try_get::<String>("", "actor").unwrap(),
        "controls_fixture"
    );
    assert_eq!(actual.try_get::<String>("", "host").unwrap(), "127.0.0.1");
    assert_eq!(actual.try_get::<i64>("", "port").unwrap(), port as i64);
    let schema = format!("payables_service_{}", Uuid::new_v4().simple());
    let tenant = Uuid::new_v4();
    let employee = Uuid::new_v4();
    let user = Uuid::new_v4();
    let category = Uuid::new_v4();
    let expense = Uuid::new_v4();
    let role = Uuid::new_v4();
    db.execute_unprepared(&format!("CREATE SCHEMA {schema}"))
        .await
        .unwrap();
    let tx = db.begin().await.unwrap();
    tx.execute_unprepared(&format!("SET LOCAL search_path={schema}; CREATE TABLE \"user\"(tenant_id uuid,id uuid,is_active boolean DEFAULT true,is_deleted boolean DEFAULT false,PRIMARY KEY(tenant_id,id));CREATE TABLE employee(tenant_id uuid,id uuid,user_id uuid,status text DEFAULT 'ACTIVE',is_deleted boolean DEFAULT false,PRIMARY KEY(tenant_id,id));CREATE TABLE role(id uuid,tenant_id uuid,is_deleted boolean DEFAULT false);CREATE TABLE user_role(user_id uuid,role_id uuid);CREATE TABLE permission(id uuid,resource text,action text);CREATE TABLE role_permission(role_id uuid,permission_id uuid);CREATE TABLE permission_scope(role_id uuid,tenant_id uuid,resource text,action text,scope_type text);CREATE TABLE expense_category(tenant_id uuid,id uuid,name text DEFAULT 'Travel',is_active boolean DEFAULT true,is_deleted boolean DEFAULT false);CREATE TABLE expense(tenant_id uuid,id uuid,employee_id uuid,expense_category_id uuid,amount numeric(15,4),approved_amount numeric(15,4),currency text,expense_date date,title text,approved_by uuid,receipt_file_storage_id uuid,travel_request_id uuid,status text,payment_status text,paid_at timestamptz,payment_reference text,is_deleted boolean DEFAULT false,updated_at timestamptz DEFAULT now());CREATE TABLE payslip(tenant_id uuid,id uuid,employee_id uuid,payroll_cycle_id uuid);CREATE TABLE payslip_statement(tenant_id uuid,payslip_id uuid,statement jsonb);CREATE TABLE payroll_review_state(tenant_id uuid,cycle_id uuid,status text,revision integer DEFAULT 1);")).await.unwrap();
    tx.execute_unprepared("CREATE UNIQUE INDEX fixture_expense_category_key ON expense_category(tenant_id,id); CREATE UNIQUE INDEX fixture_expense_key ON expense(tenant_id,id)").await.unwrap();
    let migration=include_str!("../../../../hrms-database/changelog/migrations/0152_payable_liabilities/payable_liabilities.xml");
    for part in migration.split("<![CDATA[").skip(1) {
        let sql = part
            .split("]]>")
            .next()
            .unwrap()
            .replace("${schema}", &schema);
        if sql.contains("-- permission-catalogue:") {
            continue;
        }
        tx.execute_unprepared(&sql).await.unwrap();
    }
    tx.execute_unprepared("CREATE TABLE actor_ref(tenant_id uuid, principal_id uuid, PRIMARY KEY(tenant_id,principal_id))").await.unwrap();
    let actor_migration = include_str!("../../../../hrms-database/changelog/migrations/0155_organization_payable_actor/organization_payable_actor.xml");
    let actor_sql = actor_migration.split("<![CDATA[").nth(1).unwrap().split("]]>").next().unwrap().replace("${schema}", &schema);
    tx.execute_unprepared(&actor_sql).await.unwrap();
    tx.execute_unprepared(&format!("INSERT INTO \"user\"(tenant_id,id) VALUES('{tenant}','{user}');INSERT INTO employee(tenant_id,id) VALUES('{tenant}','{employee}');INSERT INTO role(id,tenant_id) VALUES('{role}','{tenant}');INSERT INTO user_role VALUES('{user}','{role}');INSERT INTO expense_category(tenant_id,id) VALUES('{tenant}','{category}');INSERT INTO expense(tenant_id,id,employee_id,expense_category_id,amount,approved_amount,currency,expense_date,title,approved_by,receipt_file_storage_id,status,payment_status) VALUES('{tenant}','{expense}','{employee}','{category}',100.0000,100.0000,'INR','2026-12-01','Actual trip receipts','{user}','{expense}','APPROVED','PENDING_PAYMENT')")).await.unwrap();
    let actions = [
        Action::PayrollPrepare,
        Action::PayrollGenerate,
        Action::ExpensePay,
        Action::ExpenseTaxReview,
        Action::ExpenseTaxConfigure,
        Action::BankPrepare,
        Action::BankReconcile,
    ];
    for action in actions {
        let (code_resource, code_action) = action.permission().split_once(':').unwrap();
        let permission = Uuid::new_v4();
        tx.execute_unprepared(&format!("INSERT INTO permission VALUES('{permission}','{code_resource}','{code_action}');INSERT INTO role_permission VALUES('{role}','{permission}');INSERT INTO permission_scope VALUES('{role}','{tenant}','{code_resource}','{code_action}','ALL')")).await.unwrap();
    }
    tx.commit().await.unwrap();
    let claims:kabipay_common::context::ClientClaims=serde_json::from_value(json!({"sub":user,"iss":"kabipay-client","exp":0,"iat":0,"tenant_id":tenant,"permissions":actions.iter().map(|a|a.permission()).collect::<Vec<_>>(),"permission_scopes":actions.iter().map(|a|(a.permission(),"ALL")).collect::<std::collections::HashMap<_,_>>()})).unwrap();
    let tx = db.begin().await.unwrap();
    tx.execute_unprepared(&format!("SET LOCAL search_path={schema}; INSERT INTO expense(tenant_id,id,employee_id,expense_category_id,amount,approved_amount,currency,expense_date,title,approved_by,receipt_file_storage_id,status,payment_status) SELECT '{tenant}',gen_random_uuid(),'{employee}','{category}',100,100,'INR','2026-12-01','Claim '||n,'{user}',NULL,'APPROVED','PENDING_PAYMENT' FROM generate_series(1,201) n")).await.unwrap();
    tx.commit().await.unwrap();
    let url = format!("postgres://controls_fixture@127.0.0.1:{port}/{database}?sslmode=disable");
    let binding = kabipay_common::db::BoundTenantDatabase::from_values(
        Some(&tenant.to_string()), Some(&url), Some(&schema)).unwrap().unwrap();
    let cache = kabipay_common::db::TenantDbCache::with_binding(binding);
    let config = kabipay_common::db::TenantDbConfig {
        db_host: "127.0.0.1".into(), db_port: port as u16, db_name: database.into(),
        db_user: "controls_fixture".into(), db_password: String::new(), schema_name: schema.clone(),
    };
    let graphql = async_graphql::Schema::build(kabipay_expense::resolvers::QueryRoot,
        async_graphql::EmptyMutation, async_graphql::EmptySubscription)
        .data(cache).data(config).data(sea_orm::DatabaseConnection::Disconnected)
        .data(kabipay_common::subgraph::TenantId(tenant)).data(claims).finish();
    let response = graphql.execute("{ expenseTaxWorkbench }").await;
    assert!(response.errors.is_empty(), "a large queue must return a bounded page: {:?}", response.errors);
    let data = response.data.into_json().unwrap();
    let workbench = &data["expenseTaxWorkbench"];
    assert_eq!(workbench["claims"].as_array().unwrap().len(), 200);
    assert!(workbench["next_cursor"].is_object(), "the next page must be reachable");
    let cursor = &workbench["next_cursor"];
    let next_query = format!("{{ expenseTaxWorkbench(afterDate: \"{}\", afterId: \"{}\") }}",
        cursor["date"].as_str().unwrap(), cursor["id"].as_str().unwrap());
    let next = graphql.execute(next_query).await;
    assert!(next.errors.is_empty(), "next page: {:?}", next.errors);
    let next = next.data.into_json().unwrap();
    let next_claims = next["expenseTaxWorkbench"]["claims"].as_array().unwrap();
    assert_eq!(next_claims.len(), 2);
    assert!(next["expenseTaxWorkbench"]["next_cursor"].is_null());
    let first_ids = workbench["claims"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect::<std::collections::HashSet<_>>();
    assert!(next_claims.iter().all(|claim| !first_ids.contains(claim["id"].as_str().unwrap())));
    let wrong_category = graphql.execute(format!("{{ expenseTaxWorkbench(categoryId: \"{}\") }}",Uuid::new_v4())).await;
    assert!(wrong_category.errors.is_empty());
    assert!(wrong_category.data.into_json().unwrap()["expenseTaxWorkbench"]["claims"].as_array().unwrap().is_empty());
    assert!(!graphql.execute("{ expenseTaxWorkbench(afterDate: \"2026-12-01\") }").await.errors.is_empty());
    let tx = db.begin().await.unwrap();
    tx.execute_unprepared(&format!("SET LOCAL search_path={schema}; INSERT INTO expense_tax_policy(tenant_id,category_id,revision,fiscal_year,effective_from,jurisdiction,currency,exempt_limit_minor,receipt_required,policy_reference,legal_reference,reason,published_by) VALUES('{tenant}','{category}',1,2026,'2026-04-01','IN','INR',100000,false,'reviewed category policy','reviewed legal evidence','reviewed company policy','{user}'); INSERT INTO expense_tax_decision(tenant_id,expense_id,revision,employee_id,category_id,source_version,policy_revision,fiscal_year,basis_date,payment_route,approved_minor,taxable_minor,exempt_minor,evidence,reason,reviewed_by) VALUES('{tenant}','{expense}',1,'{employee}','{category}','{}',1,2026,'2026-12-01','PAYROLL',10000,0,10000,'{{\"assessment_reference\":\"reviewed\"}}','reviewed claim evidence','{user}')", "a".repeat(64))).await.unwrap();
    tx.commit().await.unwrap();
    let tx = db.begin().await.unwrap();
    tx.execute_unprepared(&format!("SET LOCAL search_path={schema}; INSERT INTO expense_tax_policy(tenant_id,category_id,revision,fiscal_year,effective_from,effective_until,jurisdiction,currency,exempt_limit_minor,receipt_required,policy_reference,legal_reference,reason,published_by) VALUES('{tenant}','{category}',2,2027,'2027-04-01',NULL,'IN','INR',100000,false,'reviewed category policy','reviewed legal evidence','reviewed future policy','{user}'),('{tenant}','{category}',3,2026,'2026-04-01','2026-11-30','IN','INR',100000,false,'reviewed category policy','reviewed legal evidence','reviewed expired policy','{user}')")).await.unwrap();
    tx.commit().await.unwrap();
    let backdated = graphql.execute("{ expenseTaxWorkbench(basisDate: \"2026-12-01\") }").await;
    assert!(backdated.errors.is_empty(), "dated policy lookup: {:?}", backdated.errors);
    let backdated = backdated.data.into_json().unwrap();
    assert_eq!(backdated["expenseTaxWorkbench"]["basis_date"], "2026-12-01");
    let category_data = &backdated["expenseTaxWorkbench"]["categories"][0];
    assert_eq!(category_data["policy"]["revision"], 3, "publishing still uses latest overall revision");
    assert_eq!(category_data["effective_policy"]["revision"], 1, "future and expired revisions must not mask the policy effective on the basis date");
    let no_policy = graphql.execute("{ expenseTaxWorkbench(basisDate: \"2025-01-01\") }").await;
    assert!(no_policy.errors.is_empty());
    assert!(no_policy.data.into_json().unwrap()["expenseTaxWorkbench"]["categories"][0]["effective_policy"].is_null());
    let reviewed = graphql.execute("{ expenseTaxWorkbench(reviewState: \"REVIEWED\") }").await;
    assert!(reviewed.errors.is_empty(), "reviewed filter: {:?}", reviewed.errors);
    let reviewed = reviewed.data.into_json().unwrap();
    let reviewed_claims = reviewed["expenseTaxWorkbench"]["claims"].as_array().unwrap();
    assert_eq!(reviewed_claims.len(), 1);
    assert_eq!(reviewed_claims[0]["id"], expense.to_string());
    let unreviewed = graphql.execute("{ expenseTaxWorkbench(reviewState: \"UNREVIEWED\") }").await;
    assert!(unreviewed.errors.is_empty(), "unreviewed filter: {:?}", unreviewed.errors);
    let unreviewed = unreviewed.data.into_json().unwrap();
    assert!(unreviewed["expenseTaxWorkbench"]["claims"].as_array().unwrap().iter().all(|claim| claim["id"] != expense.to_string()));
    let tx = db.begin().await.unwrap();
    tx.execute_unprepared(&format!("SET LOCAL search_path={schema}; UPDATE permission_scope SET scope_type='SELF' WHERE resource='expense' AND action='tax_review'")).await.unwrap();
    tx.commit().await.unwrap();
    assert!(!graphql.execute("{ expenseTaxWorkbench }").await.errors.is_empty(), "each page must revalidate current review authority");
}
