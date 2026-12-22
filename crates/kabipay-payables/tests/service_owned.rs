//! Execute only against the explicitly owned, loopback payroll fixture.
use kabipay_payables::*;
use sea_orm::{ConnectionTrait, Database, DbBackend, Statement, TransactionTrait};
use serde_json::json;
use uuid::Uuid;
const MANIFEST:&str="D:/work/heliorventures/.codex-tmp/controls-fixture-7c673aed04e640249d68b0202e0cd96a/manifest.json";

#[tokio::test]
#[ignore = "explicit owned local payroll fixture only"]
async fn actual_claim_transfer_cash_rollback_and_current_authority() {
    service_scenario(false).await;
}

#[tokio::test]
#[ignore = "explicit owned local payroll fixture only"]
async fn tax_cap_uses_current_decisions_and_preserves_committed_year() {
    service_scenario(true).await;
}

async fn service_scenario(tax_year: bool) {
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
    let prep = PayableAuthority::local(&claims, tenant, Action::PayrollPrepare).unwrap();
    let generate = PayableAuthority::local(&claims, tenant, Action::PayrollGenerate).unwrap();
    let pay = PayableAuthority::local(&claims, tenant, Action::ExpensePay).unwrap();
    let configure = PayableAuthority::local(&claims, tenant, Action::ExpenseTaxConfigure).unwrap();
    let review = PayableAuthority::local(&claims, tenant, Action::ExpenseTaxReview).unwrap();
    let bank = PayableAuthority::local(&claims, tenant, Action::BankPrepare).unwrap();
    let reconcile = PayableAuthority::local(&claims, tenant, Action::BankReconcile).unwrap();
    let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
    let begin = || async {
        let tx = db.begin().await.unwrap();
        tx.execute_unprepared(&format!("SET LOCAL search_path={schema}"))
            .await
            .unwrap();
        tx
    };
    let tx = begin().await;
    assert!(expense::settle_actual(
        &tx,
        &pay,
        expense,
        10000,
        "DIRECT-1",
        date,
        json!({"evidence_reference":"bank observation"}),
        "direct-unknown"
    )
    .await
    .is_err());
    tx.rollback().await.unwrap();
    let tx = begin().await;
    tax::publish(
        &tx,
        &configure,
        &tax::PolicyInput {
            category_id: category,
            fiscal_year: 2026,
            effective_from: chrono::NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            effective_until: None,
            jurisdiction: "IN".into(),
            currency: "INR".into(),
            exempt_limit_minor: 50000,
            receipt_required: true,
            policy_reference: "reviewed company actual-expense policy".into(),
            legal_reference: "reviewed category legal evidence".into(),
            reason: "actual official travel assessment".into(),
        },
        0,
    )
    .await
    .unwrap();
    tax::decide(
        &tx,
        &review,
        &tax::DecisionInput {
            expense_id: expense,
            policy_revision: 1,
            fiscal_year: 2026,
            basis_date: date,
            payment_route: "PAYROLL".into(),
            taxable_minor: 0,
            exempt_minor: 10000,
            evidence: json!({"assessment_reference":"reviewed official duty receipts"}),
            reason: "reviewed actual receipts and category limit".into(),
        },
        0,
    )
    .await
    .unwrap();
    let source = expense::register_approved(&tx, &prep, expense)
        .await
        .unwrap();
    assert_eq!(source.amount_minor, 10000);
    tx.commit().await.unwrap();
    if tax_year {
    // Superseding an unpaid review into a different year must release its old-year cap.
    let moved_claim = Uuid::new_v4();
    let new_claim = Uuid::new_v4();
    let tx = begin().await;
    tx.execute_unprepared(&format!("INSERT INTO expense(tenant_id,id,employee_id,expense_category_id,amount,approved_amount,currency,expense_date,title,approved_by,receipt_file_storage_id,status,payment_status) VALUES('{tenant}','{moved_claim}','{employee}','{category}',100,100,'INR','2026-12-01','Moved claim','{user}','{moved_claim}','APPROVED','PENDING_PAYMENT'),('{tenant}','{new_claim}','{employee}','{category}',400,400,'INR','2026-12-01','New claim','{user}','{new_claim}','APPROVED','PENDING_PAYMENT')")).await.unwrap();
    tax::publish(&tx, &configure, &tax::PolicyInput {
        category_id: category, fiscal_year: 2027,
        effective_from: chrono::NaiveDate::from_ymd_opt(2027, 4, 1).unwrap(),
        effective_until: None, jurisdiction: "IN".into(), currency: "INR".into(),
        exempt_limit_minor: 50000, receipt_required: true,
        policy_reference: "reviewed company expense policy".into(),
        legal_reference: "reviewed category legal evidence".into(),
        reason: "reviewed annual category policy".into(),
    }, 1).await.unwrap();
    let mut moved_decision = tax::DecisionInput {
        expense_id: moved_claim, policy_revision: 1, fiscal_year: 2026,
        basis_date: date, payment_route: "PAYROLL".into(), taxable_minor: 0,
        exempt_minor: 10000, evidence: json!({"assessment_reference":"reviewed official receipts"}),
        reason: "reviewed actual claim evidence".into(),
    };
    tax::decide(&tx, &review, &moved_decision, 0).await.unwrap();
    moved_decision.policy_revision = 2;
    moved_decision.fiscal_year = 2027;
    moved_decision.basis_date = chrono::NaiveDate::from_ymd_opt(2027, 12, 1).unwrap();
    tax::decide(&tx, &review, &moved_decision, 1).await.unwrap();
    let replacement = tax::DecisionInput {
        expense_id: new_claim, policy_revision: 1, fiscal_year: 2026,
        basis_date: date, payment_route: "PAYROLL".into(), taxable_minor: 0,
        exempt_minor: 40000, evidence: json!({"assessment_reference":"reviewed official receipts"}),
        reason: "reviewed actual claim evidence".into(),
    };
    let result = tax::decide(&tx, &review, &replacement, 0).await;
    assert!(result.is_ok(), "superseded unpaid review must not consume old-year cap: {result:?}");
    tx.rollback().await.unwrap();
    let committed_claim = Uuid::new_v4();
    let replacement_claim = Uuid::new_v4();
    let excess_claim = Uuid::new_v4();
    let tx = begin().await;
    tx.execute_unprepared(&format!("INSERT INTO expense(tenant_id,id,employee_id,expense_category_id,amount,approved_amount,currency,expense_date,title,approved_by,receipt_file_storage_id,status,payment_status) VALUES('{tenant}','{committed_claim}','{employee}','{category}',100,100,'INR','2026-12-01','Partly paid claim','{user}','{committed_claim}','APPROVED','PENDING_PAYMENT'),('{tenant}','{replacement_claim}','{employee}','{category}',350,350,'INR','2026-12-01','Replacement claim','{user}','{replacement_claim}','APPROVED','PENDING_PAYMENT'),('{tenant}','{excess_claim}','{employee}','{category}',1,1,'INR','2026-12-01','Over cap claim','{user}','{excess_claim}','APPROVED','PENDING_PAYMENT')")).await.unwrap();
    tax::publish(&tx, &configure, &tax::PolicyInput {
        category_id: category, fiscal_year: 2027,
        effective_from: chrono::NaiveDate::from_ymd_opt(2027, 4, 1).unwrap(),
        effective_until: None, jurisdiction: "IN".into(), currency: "INR".into(),
        exempt_limit_minor: 5000, receipt_required: true,
        policy_reference: "reviewed company expense policy".into(),
        legal_reference: "reviewed category legal evidence".into(),
        reason: "reviewed annual category policy".into(),
    }, 1).await.unwrap();
    let mut partial = tax::DecisionInput {
        expense_id: committed_claim, policy_revision: 1, fiscal_year: 2026,
        basis_date: date, payment_route: "DIRECT".into(), taxable_minor: 0,
        exempt_minor: 10000, evidence: json!({"assessment_reference":"reviewed official receipts"}),
        reason: "reviewed actual claim evidence".into(),
    };
    tax::decide(&tx, &review, &partial, 0).await.unwrap();
    expense::settle_actual(&tx, &pay, committed_claim, 5000, "PARTIAL-CASH", date,
        json!({"evidence_reference":"observed partial bank payment"}), "partial-cash").await.unwrap();
    partial.policy_revision = 2;
    partial.fiscal_year = 2027;
    partial.basis_date = chrono::NaiveDate::from_ymd_opt(2027, 12, 1).unwrap();
    tax::decide(&tx, &review, &partial, 1).await.unwrap();
    let mut candidate = tax::DecisionInput {
        expense_id: replacement_claim, policy_revision: 1, fiscal_year: 2026,
        basis_date: date, payment_route: "PAYROLL".into(), taxable_minor: 0,
        exempt_minor: 35000, evidence: json!({"assessment_reference":"reviewed official receipts"}),
        reason: "reviewed actual claim evidence".into(),
    };
    assert!(tax::decide(&tx, &review, &candidate, 0).await.is_ok(),
        "only the committed 5000 remains in the old year");
    candidate.expense_id = excess_claim;
    candidate.exempt_minor = 100;
    assert!(tax::decide(&tx, &review, &candidate, 0).await.is_err(),
        "the committed old-year share must still consume its cap");
    tx.rollback().await.unwrap();
    return;
    }
    let owner = Owner {
        kind: OwnerKind::PayrollDraft,
        id: Uuid::new_v4(),
        revision: 1,
    };
    let selection = Selection {
        liability_id: source.id,
        employee_id: employee,
        source_version: source.source_version.clone(),
        amount_minor: 10000,
    };
    let tx = begin().await;
    let reserved = reserve(&tx, &prep, &owner, &[selection.clone()], "draft-one")
        .await
        .unwrap();
    assert_eq!(
        available(&tx, tenant, employee, source.id).await.unwrap(),
        0
    );
    assert_eq!(
        reserve(&tx, &prep, &owner, &[selection.clone()], "draft-one")
            .await
            .unwrap()[0]
            .id,
        reserved[0].id
    );
    assert!(reserve(
        &tx,
        &prep,
        &Owner {
            id: Uuid::new_v4(),
            ..owner.clone()
        },
        &[selection],
        "another-route"
    )
    .await
    .is_err());
    tx.rollback().await.unwrap();
    let tx = begin().await;
    assert_eq!(
        available(&tx, tenant, employee, source.id).await.unwrap(),
        10000
    );
    let reserved = reserve(
        &tx,
        &prep,
        &owner,
        &[Selection {
            liability_id: source.id,
            employee_id: employee,
            source_version: source.source_version.clone(),
            amount_minor: 10000,
        }],
        "draft-two",
    )
    .await
    .unwrap();
    let payslip = Uuid::new_v4();
    tx.execute_unprepared(&format!("INSERT INTO payslip VALUES('{tenant}','{payslip}','{employee}','{}');INSERT INTO payslip_statement VALUES('{tenant}','{payslip}','{{\"payables\":{{\"face_minor\":10000}}}}');INSERT INTO payroll_review_state(tenant_id,cycle_id,status) VALUES('{tenant}','{}','APPROVED_LOCKED')",owner.id,owner.id)).await.unwrap();
    let target = create_generated(
        &tx,
        &generate,
        GeneratedKind::Payroll,
        payslip,
        employee,
        10000,
        json!({"review":"sealed payroll"}),
    )
    .await
    .unwrap();
    commit_transfer(&tx, &generate, &owner, &[reserved[0].id], &target)
        .await
        .unwrap();
    let claim_summary = expense::summary(&tx, tenant, expense).await.unwrap();
    assert_eq!(claim_summary["generated_payables"][0]["allocated_minor"], 10000);
    assert!(
        claim_summary["generated_payables"][0]
            .get("generated_outstanding_minor")
            .is_none(),
        "a claim summary must not disclose the balance of the generated salary payable"
    );
    assert!(claim_summary["generated_payables"][0].get("source_id").is_none(),
        "a claim summary must not disclose the generated salary payable identifier");
    assert_eq!(
        remaining(&tx, tenant, employee, source.id).await.unwrap(),
        0
    );
    assert_eq!(
        remaining(&tx, tenant, employee, target.id).await.unwrap(),
        10000
    );
    tx.commit().await.unwrap();
    let bank_owner = Owner {
        kind: OwnerKind::BankBatch,
        id: Uuid::new_v4(),
        revision: 1,
    };
    let tx = begin().await;
    let held = reserve_payment(
        &tx,
        &bank,
        &bank_owner,
        &[Selection {
            liability_id: target.id,
            employee_id: employee,
            source_version: target.source_version.clone(),
            amount_minor: 10000,
        }],
        "bank-one",
    )
    .await
    .unwrap();
    assert!(held[0].expires_at.is_none());
    tx.commit().await.unwrap();
    let tx = begin().await;
    settle_payment(
        &tx,
        &reconcile,
        &bank_owner,
        &[PaymentAmount {
            allocation_id: held[0].id,
            amount_minor: 3000,
        }],
        "BANK-DEBIT",
        "CASH-ONE",
        json!({"observed":"confirmed credit"}),
        "bank-cash",
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    let tx = begin().await;
    assert_eq!(
        remaining(&tx, tenant, employee, target.id).await.unwrap(),
        10000
    );
    settle_payment(
        &tx,
        &reconcile,
        &bank_owner,
        &[PaymentAmount {
            allocation_id: held[0].id,
            amount_minor: 3000,
        }],
        "BANK-DEBIT",
        "CASH-ONE",
        json!({"observed":"confirmed credit"}),
        "bank-cash",
    )
    .await
    .unwrap();
    assert_eq!(
        remaining(&tx, tenant, employee, target.id).await.unwrap(),
        7000
    );
    assert_eq!(
        available(&tx, tenant, employee, target.id).await.unwrap(),
        0
    );
    tx.commit().await.unwrap();
    let tx = begin().await;
    tx.execute_unprepared("UPDATE permission_scope SET scope_type='SELF' WHERE resource='payroll' AND action='bank_reconcile'").await.unwrap();
    assert!(settle_payment(
        &tx,
        &reconcile,
        &bank_owner,
        &[PaymentAmount {
            allocation_id: held[0].id,
            amount_minor: 3000
        }],
        "BANK-DEBIT",
        "CASH-ONE",
        json!({"observed":"confirmed credit"}),
        "bank-cash"
    )
    .await
    .is_err());
    tx.commit().await.unwrap();
    let tx = begin().await;
    tx.execute_unprepared(&format!("UPDATE permission_scope SET scope_type='ALL' WHERE resource='payroll' AND action='bank_reconcile';UPDATE employee SET user_id='{user}',status='EXITED' WHERE tenant_id='{tenant}' AND id='{employee}'")).await.unwrap();
    assert!(
        reconcile.revalidate(&tx).await.is_err(),
        "ended employment must not authorize cash reconciliation"
    );
    tx.execute_unprepared("UPDATE employee SET status='PROBATION'")
        .await
        .unwrap();
    reconcile.revalidate(&tx).await.unwrap();
    tx.execute_unprepared("UPDATE employee SET is_deleted=true")
        .await
        .unwrap();
    assert!(reconcile.revalidate(&tx).await.is_err());
    tx.execute_unprepared(
        "UPDATE employee SET is_deleted=false;UPDATE \"user\" SET is_active=false",
    )
    .await
    .unwrap();
    assert!(reconcile.revalidate(&tx).await.is_err());
    tx.rollback().await.unwrap();
    let tx = begin().await;
    let recorded = salary::record_prepayment(
        &tx,
        &prep,
        employee,
        2026,
        12,
        15000,
        date,
        "SALARY-ACCOUNT",
        "ALREADY-PAID-1",
        json!({"evidence_reference":"confirmed salary bank item"}),
        "record-salary-prepayment",
    )
    .await
    .unwrap();
    assert_eq!(
        salary::record_prepayment(
            &tx,
            &prep,
            employee,
            2026,
            12,
            15000,
            date,
            "SALARY-ACCOUNT",
            "ALREADY-PAID-1",
            json!({"evidence_reference":"confirmed salary bank item"}),
            "record-salary-prepayment"
        )
        .await
        .unwrap(),
        recorded
    );
    let salary_slip = Uuid::new_v4();
    let salary_cycle = Uuid::new_v4();
    tx.execute_unprepared(&format!("INSERT INTO payslip VALUES('{tenant}','{salary_slip}','{employee}','{salary_cycle}');INSERT INTO payslip_statement VALUES('{tenant}','{salary_slip}','{{\"payables\":{{\"face_minor\":10000}}}}');INSERT INTO payroll_review_state(tenant_id,cycle_id,status) VALUES('{tenant}','{salary_cycle}','APPROVED_LOCKED')")).await.unwrap();
    let salary_target = create_generated(
        &tx,
        &generate,
        GeneratedKind::Payroll,
        salary_slip,
        employee,
        10000,
        json!({"review":"sealed salary with recorded payment"}),
    )
    .await
    .unwrap();
    salary::apply_prepayment(
        &tx,
        &generate,
        &salary_target,
        recorded,
        10000,
        5000,
        salary_slip,
    )
    .await
    .unwrap();
    assert_eq!(
        remaining(&tx, tenant, employee, salary_target.id)
            .await
            .unwrap(),
        0
    );
    let debt=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM employee_liability WHERE tenant_id=$1 AND source_kind='SALARY_OVERPAYMENT' AND source_id=$2",[tenant.into(),recorded.into()])).await.unwrap().unwrap().try_get::<Uuid>("","id").unwrap();
    assert_eq!(remaining(&tx, tenant, employee, debt).await.unwrap(), 5000);
    assert!(salary::apply_prepayment(
        &tx,
        &generate,
        &salary_target,
        recorded,
        10000,
        5000,
        salary_slip
    )
    .await
    .is_err());
    tx.commit().await.unwrap();
    let tx = begin().await;
    let reviewer = Uuid::new_v4();
    let proposal = Uuid::new_v4();
    let adjustment = Uuid::new_v4();
    tx.execute_unprepared(&format!("INSERT INTO \"user\"(tenant_id,id) VALUES('{tenant}','{reviewer}');INSERT INTO payroll_liability_policy(tenant_id,revision,effective_from,protected_salary_minor,recovery_basis_points,recovery_order,cutoff_days,policy_reference,legal_reference,reason,actor_id) VALUES('{tenant}',1,'2026-04-01',2000,5000,'LWP_THEN_LOANS',366,'reviewed recovery policy','reviewed statutory net assessment','approved policy reason','{user}');INSERT INTO payroll_lwp_proposal(tenant_id,id,original_payslip_id,source_version,assessment,reason,created_by) VALUES('{tenant}','{proposal}','{salary_slip}',repeat('b',64),'{{\"assessment_reference\":\"reviewed late LWP assessment\"}}','late approved unpaid leave','{user}');INSERT INTO payroll_lwp_adjustment(id,tenant_id,employee_id,original_payslip_id,source_version,policy_revision,proposal_id,gross_signed_minor,net_signed_minor,assessment,reason,created_by,reviewed_by) VALUES('{adjustment}','{tenant}','{employee}','{salary_slip}',repeat('b',64),1,'{proposal}',-8000,-8000,'{{\"assessment_reference\":\"independently reviewed net correction\"}}','late signed correction','{user}','{reviewer}')")).await.unwrap();
    let correction = salary::register_lwp(&tx, &prep, adjustment).await.unwrap();
    assert_eq!(correction.direction, "RECEIVABLE");
    let correction_owner = Owner {
        kind: OwnerKind::PayrollDraft,
        id: Uuid::new_v4(),
        revision: 1,
    };
    let reserved = reserve(
        &tx,
        &prep,
        &correction_owner,
        &[Selection {
            liability_id: correction.id,
            employee_id: employee,
            source_version: correction.source_version.clone(),
            amount_minor: 3000,
        }],
        "protected-lwp-recovery",
    )
    .await
    .unwrap();
    let correction_slip = Uuid::new_v4();
    tx.execute_unprepared(&format!("INSERT INTO payslip VALUES('{tenant}','{correction_slip}','{employee}','{}');INSERT INTO payslip_statement VALUES('{tenant}','{correction_slip}','{{\"payables\":{{\"face_minor\":7000}}}}');INSERT INTO payroll_review_state(tenant_id,cycle_id,status) VALUES('{tenant}','{}','APPROVED_LOCKED')",correction_owner.id,correction_owner.id)).await.unwrap();
    let correction_target = create_generated(
        &tx,
        &generate,
        GeneratedKind::Payroll,
        correction_slip,
        employee,
        7000,
        json!({"review":"protected signed LWP recovery"}),
    )
    .await
    .unwrap();
    commit_transfer(
        &tx,
        &generate,
        &correction_owner,
        &[reserved[0].id],
        &correction_target,
    )
    .await
    .unwrap();
    commit_transfer(
        &tx,
        &generate,
        &correction_owner,
        &[reserved[0].id],
        &correction_target,
    )
    .await
    .unwrap();
    assert_eq!(
        remaining(&tx, tenant, employee, correction.id)
            .await
            .unwrap(),
        5000
    );
    assert_eq!(
        available(&tx, tenant, employee, correction.id)
            .await
            .unwrap(),
        5000
    );
    tx.commit().await.unwrap();
    println!("owned payable service acceptance retained schema {schema}; claim tax/transfer, bank hold/rollback, current identity, salary payment/overpayment and residual signed LWP passed");
}
