//! Real positive FNF issuance; run only with a reviewed fresh fixture receipt.
use super::*;

#[path = "legacy_undated_owned.rs"]
mod legacy_undated_owned;

#[tokio::test]
#[ignore = "requires reviewed fresh payment fullchain fixture"]
async fn issue_positive_fnf_for_payment_acceptance() {
    let mut f = Fixture::load().await;
    let receipt_path = PathBuf::from(std::env::var("KABIPAY_FINANCIAL_OWNED_FIXTURE").unwrap());
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(record["sourceManifest"].as_str().unwrap())
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(manifest["purpose"], "payment-review-fresh-v1");
    {
        use sha2::{Digest, Sha256};
        let source_bytes =
            std::fs::read(manifest["reviewedSourceReceipt"].as_str().unwrap()).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(&source_bytes)),
            manifest["reviewedSourceReceiptSha256"].as_str().unwrap()
        );
        let source: serde_json::Value = serde_json::from_slice(&source_bytes).unwrap();
        assert_eq!(source["kind"], "payment-fixture-source-receipt-v1");
        let workspace = PathBuf::from("D:/work/heliorventures")
            .canonicalize()
            .unwrap();
        for (name, expected) in source["sources"].as_object().unwrap() {
            let file = workspace.join(name).canonicalize().unwrap();
            assert!(file.starts_with(&workspace));
            assert_eq!(
                format!("{:x}", Sha256::digest(std::fs::read(file).unwrap())),
                expected.as_str().unwrap()
            );
        }
    }
    let data_directory: String = f
        .admin
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SHOW data_directory",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "data_directory")
        .unwrap();
    assert_eq!(
        PathBuf::from(data_directory).canonicalize().unwrap(),
        PathBuf::from(manifest["data"].as_str().unwrap())
            .canonicalize()
            .unwrap()
    );
    let runtime=f.loan.db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AS restricted FROM pg_roles WHERE rolname=current_user")).await.unwrap().unwrap();
    assert!(runtime.try_get::<bool>("", "restricted").unwrap());
    assert_eq!(
        f.count("fnf_statement").await,
        0,
        "never reuse an issued fixture"
    );
    let tenant = f.loan.tenant;
    let employee = f.loan.employee;
    let context = f.loan.entitlements.clone().unwrap();
    for module in [
        "EMPLOYEE",
        "ATTENDANCE",
        "LEAVE",
        "PAYROLL",
        "EXPENSE",
        "TAX",
        "WORKFLOW",
        "RECRUITMENT",
        "LOANS",
    ] {
        context.require(module).unwrap();
    }
    let maker = f.claims(f.loan.manager);
    let checker = f.claims(f.checker);
    legacy_undated_owned::repair_legacy_undated_cycle(&mut f, &context, &maker).await;
    // Produce a real, separate salary payable for the bank return scenario.
    let monthly = json!({"year":2026,"month":11,"gross_rule":"SOURCE_OVERRIDE","fixed_gross":"10000","earned_gross_override":"10000","lwp_days":"0","lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION","variable_allowance_ot":"0","incentive":"0","advance_already_paid":"0","additional_deductions":[],"statutory_overrides":{"PF":"0","ESI":"0","PT":"0","TDS":"0"},"expected_earned_components":{"BASIC":"10000"},"expected_employer_contributions":{},"expected_statement":{},"historical_lwp_included":false,"ready":true});
    let cycle = f
        .monthly_source("Synthetic payment salary", 11, monthly, maker.sub)
        .await;
    let salary_draft =
        payroll_draft::calculate_payroll_cycle(&f.loan.db, tenant, &maker, &context, cycle, None)
            .await
            .unwrap();
    assert!(salary_draft.can_finalize);
    payroll_approval::change(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        cycle,
        salary_draft.revision,
        &salary_draft.fingerprint,
        "SUBMIT",
        "Maker reviewed synthetic salary",
        Default::default(),
    )
    .await
    .unwrap();
    payroll_approval::change(
        &f.loan.db,
        tenant,
        &checker,
        &context,
        cycle,
        salary_draft.revision,
        &salary_draft.fingerprint,
        "APPROVE",
        "Independent synthetic salary approval",
        Default::default(),
    )
    .await
    .unwrap();
    payroll_finalize::finalize_payroll_cycle(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        cycle,
        salary_draft.revision,
        &salary_draft.fingerprint,
        Default::default(),
    )
    .await
    .unwrap();
    let salary=f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT l.id,l.source_version,p.id AS payslip_id FROM employee_liability l JOIN payslip p ON p.tenant_id=l.tenant_id AND p.id=l.source_id WHERE l.tenant_id=$1 AND l.employee_id=$2 AND l.source_kind='PAYROLL' AND p.payroll_cycle_id=$3",[tenant.into(),employee.into(),cycle.into()])).await.unwrap().unwrap();
    let salary_id: Uuid = salary.try_get("", "id").unwrap();
    let salary_version: String = salary.try_get("", "source_version").unwrap();
    let salary_payslip_id: Uuid = salary.try_get("", "payslip_id").unwrap();
    let bank_id = Uuid::new_v4();
    f.sql("INSERT INTO employee_bank(id,tenant_id,employee_id,account_number,ifsc_code,bank_name,is_primary,is_verified) VALUES($1,$2,$3,'001234567890','ABCD0123456','Synthetic Bank',true,true)",vec![bank_id.into(),tenant.into(),employee.into()]).await;
    let bank_updated: chrono::DateTime<chrono::Utc> = f
        .admin
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT updated_at FROM employee_bank WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), bank_id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "updated_at")
        .unwrap();
    let separation = Uuid::new_v4();
    f.sql("INSERT INTO separation(id,tenant_id,employee_id,separation_type,status,resignation_date,last_working_date) VALUES($1,$2,$3,'RESIGNATION','APPROVED',$4,$4)",vec![separation.into(),tenant.into(),employee.into(),f.loan.today.into()]).await;
    let row = f
        .admin
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT resignation_date,updated_at FROM separation WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), separation.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    let version = command_hash(&(
        tenant,
        separation,
        employee,
        "APPROVED",
        f.loan.today,
        row.try_get::<Option<chrono::NaiveDate>>("", "resignation_date")
            .unwrap(),
        row.try_get::<chrono::DateTime<chrono::Utc>>("", "updated_at")
            .unwrap(),
    ))
    .unwrap();
    let subject = ExitSubject {
        separation_id: separation,
        employee_id: employee,
        last_working_date: f.loan.today,
        status: "APPROVED".into(),
        fingerprint: version,
    };
    let tx = f.loan.db.begin().await.unwrap();
    let configure = PayableAuthority::local(&maker, tenant, Action::FnfConfigure).unwrap();
    fnf::policy::publish(
        &tx,
        &configure,
        &fnf::policy::Publish {
            expected_revision: 0,
            effective_from: f.loan.today,
            definition: fnf::policy::Definition {
                salary_basis: "FROZEN_LWP_BASIS".into(),
                divisor_days: 30,
                rounding: "HALF_UP".into(),
                encashable_leave_types: vec![],
                encashment_cap_half_days: 0,
                notice_start: "RESIGNATION_DATE".into(),
                recovery_order: "OTHER_THEN_LOANS".into(),
                allow_other_setoff: true,
                allow_loan_setoff: true,
            },
            policy_reference: "Synthetic reviewed company policy".into(),
            legal_reference: "Synthetic legal assessment".into(),
            reason: "Independent fixture policy review".into(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let request = fnf::valuation_model::Request {
        separation_id: separation,
        kind: fnf::valuation_model::Kind::OtherPayment,
        basis_date: f.loan.today,
        source_key: "ACTUAL_AWARD".into(),
        salary_payslip_id: None,
        leave_type_id: None,
        half_days: 0,
        waived_notice_days: 0,
        waiver_reference: String::new(),
        gross_minor: Some(10000),
        taxable_minor: 0,
        exempt_minor: 10000,
        withholding_minor: 0,
        other_setoff: false,
        loan_setoff: false,
        assessment_reference: "Reviewed actual payment obligation".into(),
        source_evidence: json!({"document_reference":"synthetic award source","eligibility_decision":"reviewed approved award","formula_reference":"reviewed fixed award formula"}),
        reason: "Reviewed actual award obligation".into(),
    };
    let mut valuation_ids = Vec::new();
    for kind in [
        fnf::valuation_model::Kind::LeaveEncashment,
        fnf::valuation_model::Kind::Gratuity,
        fnf::valuation_model::Kind::Bonus,
        fnf::valuation_model::Kind::NoticeRecovery,
        fnf::valuation_model::Kind::OtherPayment,
    ] {
        let award = kind == fnf::valuation_model::Kind::OtherPayment;
        let rated = matches!(
            kind,
            fnf::valuation_model::Kind::LeaveEncashment
                | fnf::valuation_model::Kind::NoticeRecovery
        );
        let request = fnf::valuation_model::Request {
            kind,
            source_key: if kind == fnf::valuation_model::Kind::Bonus {
                "PERFORMANCE_BONUS".into()
            } else {
                request.source_key.clone()
            },
            gross_minor: (!rated).then_some(if award { 10000 } else { 0 }),
            exempt_minor: if award { 10000 } else { 0 },
            ..request.clone()
        };
        let tx = f.loan.db.begin().await.unwrap();
        let maker_authority = PayableAuthority::local(&maker, tenant, Action::FnfPrepare).unwrap();
        let valuation =
            fnf::valuation_command::propose(&tx, &maker_authority, &context, &subject, &request, 0)
                .await
                .unwrap();
        assert_eq!(valuation.amounts.gross_minor, if award { 10000 } else { 0 });
        tx.commit().await.unwrap();
        let tx = f.loan.db.begin().await.unwrap();
        let checker_authority =
            PayableAuthority::local(&checker, tenant, Action::FnfApprove).unwrap();
        fnf::valuation_command::decide(
            &tx,
            &checker_authority,
            &context,
            &subject,
            valuation.id,
            &valuation.source_version,
            true,
            "Independent source valuation approval including evidenced zero",
            json!({"reference":"independent actual source eligibility and valuation evidence"}),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        valuation_ids.push(valuation.id);
    }
    let input = fnf::model::FinancialInput {
        separation_id: separation,
        value_date: f.loan.today,
        currency: f.loan.currency(),
        exit_review_id: None,
        financial_approval_reference: "Independent actual award review".into(),
        sources: vec![],
        legacy_review: None,
        authoritative: Some(fnf::statement_model::Request {
            version: 2,
            valuation_ids,
            liability_ids: vec![],
            claim_assessments: vec![],
            reason: "Actual approved award source selection".into(),
        }),
        loan_decision: ExitFinancialDecision {
            reason: "No active loan exposures for this employee".into(),
            loans: vec![],
        },
    };
    let review = fnf::draft::save(
        &f.loan.db, tenant, &maker, &context, &subject, &input, None, None,
    )
    .await
    .unwrap();
    assert!(review.snapshot.employee_payout > Decimal::ZERO);
    fnf::statement_review::transition(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        &subject,
        review.fnf_id,
        review.revision,
        &review.fingerprint,
        "SUBMIT",
        "Maker reviewed actual award",
    )
    .await
    .unwrap();
    fnf::statement_review::transition(
        &f.loan.db,
        tenant,
        &checker,
        &context,
        &subject,
        review.fnf_id,
        review.revision,
        &review.fingerprint,
        "APPROVE",
        "Independent exact award approval",
    )
    .await
    .unwrap();
    fnf::finalize::finalize(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        &subject,
        review.revision,
        &review.fingerprint,
    )
    .await
    .unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let liability = kabipay_payables::find_generated(
        &tx,
        tenant,
        employee,
        kabipay_payables::GeneratedKind::Fnf,
        review.fnf_id,
    )
    .await
    .unwrap();
    assert_eq!(liability.amount_minor, 10000);
    assert_eq!(
        kabipay_payables::remaining(&tx, tenant, employee, liability.id)
            .await
            .unwrap(),
        10000
    );
    tx.rollback().await.unwrap();
    // Create unrelated actual exposures after issuance, before recording FNF cash.
    // They must not be consumed or rewritten by the payment command.
    let unrelated_loan = f.funded().await;
    let expense_path = receipt_path
        .parent()
        .unwrap()
        .join("financial-expense-service.json");
    let expense_record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&expense_path).unwrap()).unwrap();
    assert_eq!(expense_record["kind"], "owned-financial-expense-fixture-v1");
    assert_eq!(expense_record["tenant"], tenant.to_string());
    assert_eq!(
        PathBuf::from(expense_record["sourceServiceReceipt"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        receipt_path.canonicalize().unwrap()
    );
    assert_eq!(
        expense_record["sourceServiceReceiptSha256"],
        format!(
            "{:x}",
            Sha256::digest(std::fs::read(&receipt_path).unwrap())
        )
    );
    let grants = std::fs::read_to_string(
        receipt_path
            .parent()
            .unwrap()
            .join("financial-expense-runtime.sql"),
    )
    .unwrap()
    .replace("\r\n", "\n");
    assert_eq!(
        expense_record["runtimeContractSha256"],
        format!("{:x}", Sha256::digest(grants.as_bytes()))
    );
    let keys = PathBuf::from(expense_record["privateDeliveryKeysFile"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        keys.parent().unwrap(),
        receipt_path.parent().unwrap().canonicalize().unwrap()
    );
    assert_eq!(
        PathBuf::from(
            std::env::var_os("KABIPAY_PRIVATE_EVENT_KEYS_FILE")
                .expect("reviewed synthetic delivery keys required")
        )
        .canonicalize()
        .unwrap(),
        keys
    );
    assert_eq!(
        expense_record["privateDeliveryKeysSha256"],
        format!("{:x}", Sha256::digest(std::fs::read(keys).unwrap()))
    );
    let role = expense_record["runtimeRole"].as_str().unwrap();
    let mut options = ConnectOptions::new(format!(
        "postgres://{}@127.0.0.1:{}/{}?sslmode=disable",
        role,
        manifest["port"].as_u64().unwrap(),
        record["database"].as_str().unwrap()
    ));
    options
        .set_schema_search_path(format!("{},public", record["schema"].as_str().unwrap()))
        .max_connections(2)
        .sqlx_logging(false);
    let expense_db = Database::connect(options).await.unwrap();
    let identity=expense_db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_user::text AS actor, current_schema() AS schema, NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AS restricted FROM pg_roles WHERE rolname=current_user")).await.unwrap().unwrap();
    assert_eq!(identity.try_get::<String>("", "actor").unwrap(), role);
    assert_eq!(
        identity.try_get::<String>("", "schema").unwrap(),
        record["schema"].as_str().unwrap()
    );
    assert!(identity.try_get::<bool>("", "restricted").unwrap());
    let key = |name: &str| Uuid::parse_str(expense_record[name].as_str().unwrap()).unwrap();
    let claim = kabipay_expense::services::expense_service::submit_expense(
        &expense_db,
        tenant,
        employee,
        f.loan.user,
        key("category"),
        Decimal::from(500),
        "INR",
        chrono::NaiveDate::from_ymd_opt(2026, 10, 15).unwrap(),
        "Unrelated actual employee claim",
        None,
        Some(key("file")),
    )
    .await
    .unwrap();
    let permissions = ["expense:approve"];
    let checker_claims:ClientClaims=serde_json::from_value(json!({"sub":f.checker,"tenant_id":tenant,"employee_id":key("approverEmployee"),"iss":"kabipay-client","exp":0,"iat":0,"permissions":permissions,"permission_scopes":{"expense:approve":"ALL"}})).unwrap();
    let authority =
        kabipay_expense::services::approval_authority::ExpenseApprovalAuthority::from_claims(
            &checker_claims,
            "expense:approve",
        )
        .unwrap();
    let claim = kabipay_expense::services::expense_service::approve_expense(
        &expense_db,
        tenant,
        claim.id,
        key("expenseStep"),
        &authority,
        None,
    )
    .await
    .unwrap();
    assert_eq!(claim.status, "APPROVED");
    let tx = f.loan.db.begin().await.unwrap();
    let claim_authority = PayableAuthority::local(&maker, tenant, Action::FnfPrepare).unwrap();
    kabipay_payables::expense::register_approved(&tx, &claim_authority, claim.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let exposure:serde_json::Value=f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT jsonb_build_object('loan',(SELECT to_jsonb(l) FROM loan_account l WHERE l.tenant_id=$1 AND l.id=$2),'postings',(SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY p.id),'[]') FROM loan_posting p WHERE p.tenant_id=$1 AND p.loan_id=$2),'ledger',(SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY p.id),'[]') FROM loan_ledger_entry p WHERE p.tenant_id=$1 AND p.loan_id=$2),'claim',(SELECT to_jsonb(e) FROM expense e WHERE e.tenant_id=$1 AND e.id=$3),'claimLiability',(SELECT to_jsonb(l) FROM employee_liability l WHERE l.tenant_id=$1 AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=$3),'claimAllocations',(SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id),'[]') FROM employee_liability_allocation a JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id WHERE l.tenant_id=$1 AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=$3)) AS snapshot",[tenant.into(),unrelated_loan.into(),claim.id.into()])).await.unwrap().unwrap().try_get("","snapshot").unwrap();
    assert!(
        exposure["loan"].is_object()
            && exposure["claim"].is_object()
            && exposure["claimLiability"].is_object()
    );
    assert!(!exposure["postings"].as_array().unwrap().is_empty());
    let destination = receipt_path
        .parent()
        .unwrap()
        .join("positive-fnf-issuance.json");
    assert!(!destination.exists(), "preserve prior issuance evidence");
    std::fs::write(destination,serde_json::to_vec_pretty(&json!({"kind":"payment-positive-issued-fnf-v1","tenant":tenant,"employee":employee,"separation":separation,"fnf":review.fnf_id,"revision":review.revision,"fingerprint":review.fingerprint,"liability":liability.id,"sourceVersion":liability.source_version,"issuedMinor":liability.amount_minor,"salaryLiability":salary_id,"salarySourceVersion":salary_version,"salaryPayslip":salary_payslip_id,"bankId":bank_id,"bankUpdatedAt":bank_updated,"salaryYear":2026,"salaryMonth":11,"unrelatedLoan":unrelated_loan,"unrelatedClaim":claim.id,"unrelatedExposure":exposure})).unwrap()).unwrap();
    // Preserve independently verified payment prerequisites before exercising
    // the separate LWP closure workflow. Its failure still fails this test.
    super::lwp_review_fixture::verify_proposal_lifecycle(
        &f,
        salary_payslip_id,
        &maker,
        &checker,
        &context,
    )
    .await;
}
