//! Execute only against the explicitly owned, loopback payroll fixture.
use kabipay_payables::*;
use sea_orm::{ConnectionTrait, Database, DbBackend, Statement, TransactionTrait};
use serde_json::json;
use uuid::Uuid;
const MANIFEST:&str="D:/work/heliorventures/.codex-tmp/controls-fixture-7c673aed04e640249d68b0202e0cd96a/manifest.json";

#[tokio::test]
#[ignore = "explicit owned local payroll fixture only"]
async fn replayed_reversal_after_repayment_preserves_paid_status() {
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
    let mut options = sea_orm::ConnectOptions::new(format!(
        "postgres://controls_fixture@127.0.0.1:{port}/{database}?sslmode=disable"
    ));
    options.max_connections(1);
    let db = Database::connect(options)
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
    tx.execute_unprepared(&format!("SET LOCAL search_path={schema}; CREATE TABLE \"user\"(tenant_id uuid,id uuid,is_active boolean DEFAULT true,is_deleted boolean DEFAULT false,PRIMARY KEY(tenant_id,id));CREATE TABLE employee(tenant_id uuid,id uuid,user_id uuid,status text DEFAULT 'ACTIVE',is_deleted boolean DEFAULT false,PRIMARY KEY(tenant_id,id));CREATE TABLE role(id uuid,tenant_id uuid,is_deleted boolean DEFAULT false);CREATE TABLE user_role(user_id uuid,role_id uuid);CREATE TABLE permission(id uuid,resource text,action text);CREATE TABLE role_permission(role_id uuid,permission_id uuid);CREATE TABLE permission_scope(role_id uuid,tenant_id uuid,resource text,action text,scope_type text);CREATE TABLE expense_category(tenant_id uuid,id uuid,is_active boolean DEFAULT true,is_deleted boolean DEFAULT false);CREATE TABLE expense(tenant_id uuid,id uuid,employee_id uuid,expense_category_id uuid,amount numeric(15,4),approved_amount numeric(15,4),currency text,expense_date date,title text,approved_by uuid,receipt_file_storage_id uuid,travel_request_id uuid,status text,payment_status text,paid_at timestamptz,payment_reference text,is_deleted boolean DEFAULT false,updated_at timestamptz DEFAULT now());CREATE TABLE payslip(tenant_id uuid,id uuid,employee_id uuid,payroll_cycle_id uuid);CREATE TABLE payslip_statement(tenant_id uuid,payslip_id uuid,statement jsonb);CREATE TABLE payroll_review_state(tenant_id uuid,cycle_id uuid,status text,revision integer DEFAULT 1);")).await.unwrap();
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
    let pay = PayableAuthority::local(&claims, tenant, Action::ExpensePay).unwrap();
    let configure = PayableAuthority::local(&claims, tenant, Action::ExpenseTaxConfigure).unwrap();
    let review = PayableAuthority::local(&claims, tenant, Action::ExpenseTaxReview).unwrap();
    let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
    let begin = || async {
        let tx = db.begin().await.unwrap();
        tx.execute_unprepared(&format!("SET LOCAL search_path={schema}"))
            .await
            .unwrap();
        tx
    };
    let tx = begin().await;
    tax::publish(&tx, &configure, &tax::PolicyInput {
        category_id: category, fiscal_year: 2026,
        effective_from: chrono::NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
        effective_until: None, jurisdiction: "IN".into(), currency: "INR".into(),
        exempt_limit_minor: 50000, receipt_required: true,
        policy_reference: "reviewed company expense policy".into(),
        legal_reference: "reviewed category legal evidence".into(),
        reason: "reviewed annual category policy".into(),
    }, 0).await.unwrap();
    tax::decide(&tx, &review, &tax::DecisionInput {
        expense_id: expense, policy_revision: 1, fiscal_year: 2026,
        basis_date: date, payment_route: "DIRECT".into(), taxable_minor: 0,
        exempt_minor: 10000, evidence: json!({"assessment_reference":"reviewed official receipts"}),
        reason: "reviewed actual claim evidence".into(),
    }, 0).await.unwrap();
    let first = expense::settle_actual(&tx, &pay, expense, 10000, "FIRST-CASH", date,
        json!({"evidence_reference":"first bank payment"}), "first-cash").await.unwrap()[0];
    tx.execute_unprepared(&format!("UPDATE expense SET payment_status='PAID',paid_at=now() WHERE tenant_id='{tenant}' AND id='{expense}'")).await.unwrap();
    tx.commit().await.unwrap();
    db.execute_unprepared(&format!("SET search_path={schema}")).await.unwrap();
    let proof = json!({"bank_return":"confirmed return"});
    let reverse = || kabipay_expense::services::expense_liability::reverse_payment(
        &db, tenant, &claims, expense, first, 10000, "RETURN-ONE", "bank returned payment", proof.clone(), "return-one");
    let receipt = reverse().await.unwrap();
    let pending = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT payment_status,paid_at IS NULL AS cleared FROM expense WHERE tenant_id=$1 AND id=$2",
        [tenant.into(), expense.into()])).await.unwrap().unwrap();
    assert_eq!(pending.try_get::<String>("", "payment_status").unwrap(), "PENDING_PAYMENT");
    assert!(pending.try_get::<bool>("", "cleared").unwrap());
    let tx = begin().await;
    expense::settle_actual(&tx, &pay, expense, 10000, "SECOND-CASH", date,
        json!({"evidence_reference":"second bank payment"}), "second-cash").await.unwrap();
    tx.execute_unprepared(&format!("UPDATE expense SET payment_status='PAID',paid_at=now() WHERE tenant_id='{tenant}' AND id='{expense}'")).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(reverse().await.unwrap(), receipt, "retry must return the original receipt");
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT payment_status,paid_at IS NOT NULL AS has_paid_at FROM expense WHERE tenant_id=$1 AND id=$2",
        [tenant.into(), expense.into()])).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "payment_status").unwrap(), "PAID");
    assert!(row.try_get::<bool>("", "has_paid_at").unwrap());
    let events = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT count(*)::bigint AS count FROM employee_liability_settlement WHERE tenant_id=$1",
        [tenant.into()])).await.unwrap().unwrap();
    assert_eq!(events.try_get::<i64>("", "count").unwrap(), 3, "replay must not add another settlement");
}
