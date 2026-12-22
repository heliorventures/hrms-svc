//! Real Expense/Travel approvals bridge into Payroll without duplicate cash.
use super::*;
use kabipay_common::KabiPayError;
use kabipay_db_entities::tenant::d0012_payroll::{payslip, payslip_component};
use kabipay_expense::services::{
    approval_authority::ExpenseApprovalAuthority, expense_service, travel_request_service,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

async fn expense_runtime(f: &Fixture) -> (DatabaseConnection, serde_json::Value) {
    let source = PathBuf::from(std::env::var("KABIPAY_FINANCIAL_OWNED_FIXTURE").unwrap());
    let path = source
        .parent()
        .unwrap()
        .join("financial-expense-service.json");
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(record["kind"], "owned-financial-expense-fixture-v1");
    let keys = PathBuf::from(record["privateDeliveryKeysFile"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        keys.parent().unwrap(),
        path.parent().unwrap().canonicalize().unwrap()
    );
    assert_eq!(
        PathBuf::from(
            std::env::var_os("KABIPAY_PRIVATE_EVENT_KEYS_FILE")
                .expect("explicit owned synthetic delivery keys required")
        )
        .canonicalize()
        .unwrap(),
        keys
    );
    assert_eq!(
        record["privateDeliveryKeysSha256"],
        format!("{:x}", Sha256::digest(std::fs::read(&keys).unwrap()))
    );
    assert_eq!(record["tenant"], f.loan.tenant.to_string());
    assert_eq!(
        PathBuf::from(record["sourceServiceReceipt"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        source.canonicalize().unwrap()
    );
    assert_eq!(
        record["sourceServiceReceiptSha256"],
        format!("{:x}", Sha256::digest(std::fs::read(&source).unwrap()))
    );
    let grants =
        std::fs::read_to_string(path.parent().unwrap().join("financial-expense-runtime.sql"))
            .unwrap()
            .replace("\r\n", "\n");
    assert_eq!(
        record["runtimeContractSha256"],
        format!("{:x}", Sha256::digest(grants.as_bytes()))
    );
    let manifest: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(record["sourceManifest"].as_str().unwrap())
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    let role = record["runtimeRole"].as_str().unwrap();
    assert_eq!(
        role,
        format!(
            "expense_native_{}",
            &path
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .strip_prefix("financial-fullchain-")
                .unwrap()[..16]
        )
    );
    let database = record["database"].as_str().unwrap();
    assert_eq!(record["database"], manifest["databases"]["payroll"]);
    let port = manifest["port"].as_u64().unwrap();
    let schema = record["schema"].as_str().unwrap();
    let mut options = ConnectOptions::new(format!(
        "postgres://{role}@127.0.0.1:{port}/{database}?sslmode=disable"
    ));
    options
        .set_schema_search_path(format!("{schema},public"))
        .max_connections(2)
        .sqlx_logging(false);
    let db = Database::connect(options).await.unwrap();
    let identity=db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_schema() AS schema")).await.unwrap().unwrap();
    assert_eq!(identity.try_get::<String>("", "db").unwrap(), database);
    assert_eq!(identity.try_get::<String>("", "actor").unwrap(), role);
    assert_eq!(identity.try_get::<String>("", "host").unwrap(), "127.0.0.1");
    assert_eq!(identity.try_get::<i64>("", "port").unwrap(), port as i64);
    assert_eq!(identity.try_get::<String>("", "schema").unwrap(), schema);
    (db, record)
}

fn expense_claims(f: &Fixture, user: Uuid, employee: Uuid) -> ClientClaims {
    let permissions = [
        "expense:approve",
        "expense:pay",
        "expense:tax_review",
        "expense:tax_configure",
        "travel:approve",
    ];
    serde_json::from_value(json!({"sub":user,"tenant_id":f.loan.tenant,"employee_id":employee,"iss":"kabipay-client","exp":0,"iat":0,"permissions":permissions,"permission_scopes":permissions.iter().map(|p|(*p,"ALL")).collect::<HashMap<_,_>>()})).unwrap()
}

#[tokio::test]
#[ignore = "requires separate exact owned Expense runtime plus a fresh financial fixture"]
async fn actual_expense_travel_claims_and_salary_prepayment_issue_once() {
    let f = Fixture::load().await;
    assert_eq!(
        f.count("payslip").await,
        0,
        "use a fresh, unissued actual fullchain fixture"
    );
    assert_eq!(
        f.count("loan_posting").await,
        0,
        "claim/prepayment case has no recoverable Loan"
    );
    let (expense_db, record) = expense_runtime(&f).await;
    let id = |name: &str| Uuid::parse_str(record[name].as_str().unwrap()).unwrap();
    let tenant = f.loan.tenant;
    let employee = f.loan.employee;
    let checker_claims = expense_claims(&f, f.checker, id("approverEmployee"));
    let checker_authority =
        ExpenseApprovalAuthority::from_claims(&checker_claims, "expense:approve").unwrap();
    let self_claims = expense_claims(&f, f.loan.user, employee);
    let self_authority =
        ExpenseApprovalAuthority::from_claims(&self_claims, "expense:approve").unwrap();
    let date = chrono::NaiveDate::from_ymd_opt(2026, 10, 15).unwrap();
    let travel = travel_request_service::submit_travel_request(
        &expense_db,
        tenant,
        employee,
        Some("Pune".into()),
        Some("Mumbai".into()),
        date,
        date,
        "Actual travel supported by private receipt",
        Some(Decimal::from(10000)),
        "INR",
        f.loan.user,
        Some(id("file")),
    )
    .await
    .unwrap();
    let travel_checker =
        ExpenseApprovalAuthority::from_claims(&checker_claims, "travel:approve").unwrap();
    travel_request_service::approve_travel_request(
        &expense_db,
        tenant,
        travel.id,
        id("travelStep"),
        &travel_checker,
    )
    .await
    .unwrap();
    let normal = expense_service::submit_expense(
        &expense_db,
        tenant,
        employee,
        f.loan.user,
        id("category"),
        Decimal::from(500),
        "INR",
        date,
        "Actual employee expense",
        None,
        Some(id("file")),
    )
    .await
    .unwrap();
    assert!(
        expense_service::approve_expense(
            &expense_db,
            tenant,
            normal.id,
            id("expenseStep"),
            &self_authority,
            None
        )
        .await
        .is_err()
    );
    let pay_authority =
        PayableAuthority::local(&checker_claims, tenant, Action::ExpensePay).unwrap();
    let tx = expense_db.begin().await.unwrap();
    assert!(
        kabipay_payables::expense::register_approved(&tx, &pay_authority, normal.id)
            .await
            .is_err(),
        "pending expense cannot create a payable"
    );
    tx.rollback().await.unwrap();
    let normal = expense_service::approve_expense(
        &expense_db,
        tenant,
        normal.id,
        id("expenseStep"),
        &checker_authority,
        None,
    )
    .await
    .unwrap();
    assert_eq!(normal.status, "APPROVED");
    let linked = expense_service::submit_expense(
        &expense_db,
        tenant,
        employee,
        f.loan.user,
        id("category"),
        Decimal::from(200),
        "INR",
        date,
        "Travel actual rather than trip estimate",
        Some(travel.id),
        Some(id("file")),
    )
    .await
    .unwrap();
    let linked = expense_service::approve_expense(
        &expense_db,
        tenant,
        linked.id,
        id("expenseStep"),
        &checker_authority,
        Some(Decimal::from(150)),
    )
    .await
    .unwrap();
    assert_eq!(linked.status, "PARTIAL_APPROVED");
    let receipts: i64 = expense_db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT count(*) AS n FROM private_delivery_receipt WHERE tenant_id=$1 AND source_kind='webhook' AND status='NO_DESTINATION'",
        [tenant.into()])).await.unwrap().unwrap().try_get("", "n").unwrap();
    assert_eq!(
        receipts, 2,
        "both actual approvals preserve their private delivery receipt"
    );
    let encrypted: bool = f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT count(*)=2 AND bool_and(event_envelope->>'purpose'='delivery' AND event_envelope->>'tenant_id'=source_tenant_id::text AND event_envelope ? 'ciphertext' AND NOT event_envelope ? 'payload') AS verified FROM company_event_outbox WHERE source_tenant_id=$1 AND event_stream='delivery'",
        [tenant.into()])).await.unwrap().unwrap().try_get("", "verified").unwrap();
    assert!(
        encrypted,
        "approval publishes actual encrypted private frames atomically"
    );
    let tx = expense_db.begin().await.unwrap();
    assert!(
        kabipay_payables::expense::register_approved(&tx, &pay_authority, travel.id)
            .await
            .is_err(),
        "an approved travel estimate is not an actual expense payable"
    );
    tx.rollback().await.unwrap();
    let configure =
        PayableAuthority::local(&checker_claims, tenant, Action::ExpenseTaxConfigure).unwrap();
    let review =
        PayableAuthority::local(&checker_claims, tenant, Action::ExpenseTaxReview).unwrap();
    let tx = expense_db.begin().await.unwrap();
    let policy = kabipay_payables::tax::publish(
        &tx,
        &configure,
        &kabipay_payables::tax::PolicyInput {
            category_id: id("category"),
            fiscal_year: 2026,
            effective_from: chrono::NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            effective_until: None,
            jurisdiction: "IN".into(),
            currency: "INR".into(),
            exempt_limit_minor: 200000,
            receipt_required: true,
            policy_reference: "Owned actual expense exemption policy".into(),
            legal_reference: "Owned independently reviewed tax assessment".into(),
            reason: "Receipt supported employee actual expenses".into(),
        },
        0,
    )
    .await
    .unwrap();
    for (claim, amount) in [(normal.id, 50000), (linked.id, 15000)] {
        kabipay_payables::tax::decide(&tx,&review,&kabipay_payables::tax::DecisionInput{expense_id:claim,policy_revision:policy.revision,fiscal_year:2026,basis_date:f.loan.today,payment_route:"PAYROLL".into(),taxable_minor:0,exempt_minor:amount,evidence:json!({"assessment_reference":"Owned receipt assessment by independent checker"}),reason:"Reviewed non taxable actual reimbursement".into()},0).await.unwrap();
    }
    tx.commit().await.unwrap();
    let maker = f.claims(f.loan.manager);
    let checker = f.claims(f.checker);
    let prepare = PayableAuthority::local(&maker, tenant, Action::PayrollPrepare).unwrap();
    let context = f.loan.entitlements.as_ref().unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let prepayment = kabipay_payables::salary::record_prepayment(
        &tx,
        &prepare,
        employee,
        2026,
        10,
        300000,
        f.loan.today,
        "OWNED SALARY ACCOUNT",
        "OWNED-OCT-PREPAY",
        json!({"evidence_reference":"Actual bank salary prepayment receipt"}),
        "owned-oct-salary-prepayment",
    )
    .await
    .unwrap();
    let replay = kabipay_payables::salary::record_prepayment(
        &tx,
        &prepare,
        employee,
        2026,
        10,
        300000,
        f.loan.today,
        "OWNED SALARY ACCOUNT",
        "OWNED-OCT-PREPAY",
        json!({"evidence_reference":"Actual bank salary prepayment receipt"}),
        "owned-oct-salary-prepayment",
    )
    .await
    .unwrap();
    assert_eq!(prepayment, replay);
    tx.commit().await.unwrap();
    assert_eq!(f.count("employee_liability_payment").await, 1);
    assert_eq!(
        f.count("loan_posting").await,
        0,
        "already paid salary does not fund a recoverable Loan"
    );
    let cycle = Uuid::new_v4();
    f.sql("INSERT INTO payroll_cycle(id,tenant_id,name,year,month,status,payment_date) VALUES($1,$2,'Actual approved claims salary',2026,10,'DRAFT',$3)",vec![cycle.into(),tenant.into(),f.loan.today.into()]).await;
    let input = json!({"year":2026,"month":10,"gross_rule":"SOURCE_OVERRIDE","fixed_gross":"10000","earned_gross_override":"10000","lwp_days":"0","lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION","variable_allowance_ot":"0","incentive":"0","advance_already_paid":"0","additional_deductions":[],"statutory_overrides":{"PF":"0","ESI":"0","PT":"0","TDS":"0"},"expected_earned_components":{"BASIC":"10000"},"expected_employer_contributions":{},"expected_statement":{},"historical_lwp_included":false,"ready":true});
    f.sql("INSERT INTO payroll_period_input(id,tenant_id,employee_id,year,month,input,revision,ready,updated_by) VALUES($1,$2,$3,2026,10,$4,1,true,$5)",vec![Uuid::new_v4().into(),tenant.into(),employee.into(),input.into(),maker.sub.into()]).await;
    let draft =
        payroll_draft::calculate_payroll_cycle(&f.loan.db, tenant, &maker, context, cycle, None)
            .await
            .unwrap();
    assert!(draft.can_finalize, "{draft:?}");
    let register = kabipay_payroll::services::payroll_register::project(&draft).unwrap();
    let row = register
        .rows
        .iter()
        .find(|r| r.employee_id == employee)
        .unwrap();
    for (column, expected) in [
        ("gross", 10000),
        ("net_earned", 10000),
        ("cash_payable", 7650),
        ("reimbursement", 650),
        ("taxable_reimbursement", 0),
        ("already_paid_salary", 3000),
    ] {
        assert_eq!(
            row.values[column].parse::<Decimal>().unwrap(),
            Decimal::from(expected),
            "{column}"
        );
    }
    let prepared = draft
        .employees
        .iter()
        .find(|e| e.employee_id == employee)
        .unwrap()
        .prepared
        .as_ref()
        .unwrap();
    let claims = &prepared.payables.as_ref().unwrap().claims;
    assert_eq!(claims.len(), 2);
    for claim in claims {
        assert_eq!(
            kabipay_payables::remaining(
                &f.loan.db,
                tenant,
                employee,
                claim.reservation.liability_id
            )
            .await
            .unwrap(),
            claim.reservation.amount_minor
        );
        assert_eq!(
            kabipay_payables::available(
                &f.loan.db,
                tenant,
                employee,
                claim.reservation.liability_id
            )
            .await
            .unwrap(),
            0
        );
    }
    assert_duplicate_routes_denied(&f, &expense_db, &pay_authority, &maker, claims).await;
    for (actor, action, reason) in [
        (
            &maker,
            "SUBMIT",
            "Maker reviewed actual salary reimbursement and prior bank cash",
        ),
        (
            &checker,
            "APPROVE",
            "Independent review of the complete approved claims salary",
        ),
    ] {
        payroll_approval::change(
            &f.loan.db,
            tenant,
            actor,
            context,
            cycle,
            draft.revision,
            &draft.fingerprint,
            action,
            reason,
            Default::default(),
        )
        .await
        .unwrap();
    }
    assert_eq!(
        payroll_finalize::finalize_payroll_cycle(
            &f.loan.db,
            tenant,
            &maker,
            context,
            cycle,
            draft.revision,
            &draft.fingerprint,
            Default::default()
        )
        .await
        .unwrap()
        .payslips,
        1
    );
    assert!(
        payroll_finalize::finalize_payroll_cycle(
            &f.loan.db,
            tenant,
            &maker,
            context,
            cycle,
            draft.revision,
            &draft.fingerprint,
            Default::default()
        )
        .await
        .is_err()
    );
    assert_eq!(f.count("payslip").await, 1);
    assert_eq!(f.count("employee_salary_prepayment_application").await, 1);
    assert_eq!(
        f.count("employee_liability_payment").await,
        1,
        "issuance does not invent a second cash payment"
    );
    let slip = payslip::Entity::find()
        .filter(payslip::Column::TenantId.eq(tenant))
        .filter(payslip::Column::EmployeeId.eq(employee))
        .one(&f.loan.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(slip.gross_salary, Decimal::from(10000));
    assert_eq!(slip.net_salary, Decimal::from(10000));
    assert_eq!(slip.total_deductions, Decimal::ZERO);
    assert_eq!(slip.tds_amount, Some(Decimal::ZERO));
    let lines = payslip_component::Entity::find()
        .filter(payslip_component::Column::TenantId.eq(tenant))
        .filter(payslip_component::Column::PayslipId.eq(slip.id))
        .all(&f.loan.db)
        .await
        .unwrap();
    let presentation =
        kabipay_payroll::services::payslip_presentation::load(&f.loan.db, tenant, &slip, &lines)
            .await
            .unwrap();
    for (code, kind, amount) in [
        ("REIMBURSEMENT", "REIMBURSEMENT", 650),
        ("SALARY_ALREADY_PAID", "SETTLEMENT", 3000),
    ] {
        let line = presentation
            .lines
            .iter()
            .find(|line| line.code == code)
            .unwrap();
        assert_eq!(line.component_type, kind);
        assert_eq!(
            line.amount.parse::<Decimal>().unwrap(),
            Decimal::from(amount)
        );
    }
    assert_eq!(
        presentation.statement.as_ref().unwrap().0["payables"]["claims"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for claim in claims {
        assert_eq!(
            kabipay_payables::remaining(
                &f.loan.db,
                tenant,
                employee,
                claim.reservation.liability_id
            )
            .await
            .unwrap(),
            0
        );
    }
    assert_duplicate_routes_denied(&f, &expense_db, &pay_authority, &maker, claims).await;
    let payable = kabipay_payables::find_generated(
        &f.loan.db,
        tenant,
        employee,
        kabipay_payables::GeneratedKind::Payroll,
        slip.id,
    )
    .await
    .unwrap();
    assert_eq!(payable.amount_minor, 1065000);
    assert_eq!(
        kabipay_payables::remaining(&f.loan.db, tenant, employee, payable.id)
            .await
            .unwrap(),
        765000
    );
    assert_eq!(f.count("loan_posting").await, 0);
}

async fn assert_duplicate_routes_denied(
    f: &Fixture,
    expense_db: &DatabaseConnection,
    pay: &PayableAuthority,
    maker: &ClientClaims,
    claims: &[kabipay_payroll::services::payroll_liability_model::ReviewedClaim],
) {
    for claim in claims {
        let tx = expense_db.begin().await.unwrap();
        let direct_denial = kabipay_payables::expense::settle_actual(
            &tx,
            pay,
            claim.expense_id,
            claim.reservation.amount_minor,
            "OWNED-DUPLICATE-DIRECT",
            f.loan.today,
            json!({"evidence_reference":"Owned duplicate route must be denied"}),
            &format!("duplicate-direct:{}", claim.expense_id),
        )
        .await
        .expect_err("a Payroll-classified actual claim cannot be paid directly");
        assert!(
            matches!(direct_denial,KabiPayError::Conflict(ref message) if message.contains("route")),
            "unexpected direct-route denial: {direct_denial:?}"
        );
        tx.rollback().await.unwrap();
        let tx = f.loan.db.begin().await.unwrap();
        let fnf = PayableAuthority::local(maker, f.loan.tenant, Action::FnfPrepare).unwrap();
        let fnf_denial = kabipay_payables::reserve(
            &tx,
            &fnf,
            &kabipay_payables::Owner {
                kind: kabipay_payables::OwnerKind::FnfDraft,
                id: Uuid::new_v4(),
                revision: 1,
            },
            &[kabipay_payables::Selection {
                liability_id: claim.reservation.liability_id,
                employee_id: f.loan.employee,
                source_version: claim.reservation.source_version.clone(),
                amount_minor: claim.reservation.amount_minor,
            }],
            &format!("duplicate-fnf:{}", claim.expense_id),
        )
        .await
        .expect_err("the same claim cannot fund another FNF draft");
        assert!(
            matches!(fnf_denial,KabiPayError::Conflict(ref message) if message.contains("already reserved, transferred or settled")),
            "unexpected FNF-route denial: {fnf_denial:?}"
        );
        tx.rollback().await.unwrap();
    }
}
