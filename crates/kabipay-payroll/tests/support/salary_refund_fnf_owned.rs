//! Real positive FNF issuance; run only with a reviewed fresh fixture receipt.
use super::*;

#[path = "fnf_refund_evidence.rs"]
mod fnf_refund_evidence;
use fnf_refund_evidence::{cash_evidence, return_cash, review_evidence};

#[tokio::test]
#[ignore = "requires reviewed fresh payment fullchain fixture"]
async fn salary_refund_fnf_issued_snapshot_excludes_direct_allocation() {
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
    // The real November issuance must see the recorded 100.00 prepayment and
    // apply 80.00 salary, leaving an evidenced 20.00 overpayment.
    let prepare = PayableAuthority::local(&maker, tenant, Action::PayrollPrepare).unwrap();
    let generate = PayableAuthority::local(&maker, tenant, Action::PayrollGenerate).unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let prepayment = kabipay_payables::salary::record_prepayment(
        &tx,
        &prepare,
        employee,
        2026,
        11,
        10000,
        f.loan.today,
        "fixture salary account",
        "fixture prepayment",
        json!({"evidence_reference":"synthetic actual salary evidence"}),
        "fnf-refund-prepayment",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let monthly = json!({"year":2026,"month":11,"gross_rule":"SOURCE_OVERRIDE","fixed_gross":"80","earned_gross_override":"80","lwp_days":"0","lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION","variable_allowance_ot":"0","incentive":"0","advance_already_paid":"0","additional_deductions":[],"statutory_overrides":{"PF":"0","ESI":"0","PT":"0","TDS":"0"},"expected_earned_components":{"BASIC":"80"},"expected_employer_contributions":{},"expected_statement":{},"historical_lwp_included":false,"ready":true});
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
    let applied = f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT a.applied_minor,p.payroll_cycle_id,l.amount_minor FROM employee_salary_prepayment_application a JOIN payslip p ON p.tenant_id=a.tenant_id AND p.id=a.payslip_id JOIN employee_liability l ON l.tenant_id=p.tenant_id AND l.source_kind='PAYROLL' AND l.source_id=p.id WHERE a.tenant_id=$1 AND a.prepayment_id=$2", [tenant.into(),prepayment.into()])).await.unwrap().unwrap();
    assert_eq!(applied.try_get::<i64>("", "applied_minor").unwrap(), 8000);
    assert_eq!(applied.try_get::<i64>("", "amount_minor").unwrap(), 8000);
    assert_eq!(
        applied.try_get::<Uuid>("", "payroll_cycle_id").unwrap(),
        cycle
    );
    let debt = f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT id,source_version FROM employee_liability WHERE tenant_id=$1 AND employee_id=$2 AND source_kind='SALARY_OVERPAYMENT' AND source_id=$3", [tenant.into(), employee.into(), prepayment.into()])).await.unwrap().unwrap();
    let debt_id: Uuid = debt.try_get("", "id").unwrap();
    let debt_version: String = debt.try_get("", "source_version").unwrap();
    // Synthetic sealed follow-on target, matching the separately owned salary
    // fixture pattern. The recovery itself uses real shared-payables commands;
    // this does not claim an outer Payroll recovery workflow.
    let recovery_cycle = Uuid::new_v4();
    let recovery_slip = Uuid::new_v4();
    f.sql("INSERT INTO payroll_cycle(id,tenant_id,name,month,year,status,payment_date) VALUES($1,$2,'Synthetic recovery owner',12,2026,'PROCESSED',$3)", vec![recovery_cycle.into(),tenant.into(),f.loan.today.into()]).await;
    f.sql("INSERT INTO payslip(id,tenant_id,employee_id,payroll_cycle_id,gross_salary,total_deductions,net_salary,status) VALUES($1,$2,$3,$4,100,0,100,'GENERATED')", vec![recovery_slip.into(),tenant.into(),employee.into(),recovery_cycle.into()]).await;
    f.sql(
        "INSERT INTO payslip_statement(tenant_id,payslip_id,statement) VALUES($1,$2,$3)",
        vec![
            tenant.into(),
            recovery_slip.into(),
            json!({"payables":{"face_minor":10000}}).into(),
        ],
    )
    .await;
    f.sql("INSERT INTO payroll_review_state(tenant_id,cycle_id,revision,fingerprint,register_fingerprint,status,prepared_by,submitted_by,approved_by,policy_revision,single_operator,reason,acknowledgement) VALUES($1,$2,1,repeat('a',64),repeat('b',64),'APPROVED_LOCKED',$3,$3,$4,0,false,'Synthetic independent recovery target','{}'::jsonb)", vec![tenant.into(),recovery_cycle.into(),maker.sub.into(),checker.sub.into()]).await;
    let debt_owner = kabipay_payables::Owner {
        kind: kabipay_payables::OwnerKind::PayrollDraft,
        id: recovery_cycle,
        revision: 1,
    };
    let tx = f.loan.db.begin().await.unwrap();
    let target = kabipay_payables::create_generated(
        &tx,
        &generate,
        kabipay_payables::GeneratedKind::Payroll,
        recovery_slip,
        employee,
        10000,
        json!({"fixture":"synthetic sealed recovery target"}),
    )
    .await
    .unwrap();
    let reserved = kabipay_payables::reserve(
        &tx,
        &prepare,
        &debt_owner,
        &[kabipay_payables::Selection {
            liability_id: debt_id,
            employee_id: employee,
            source_version: debt_version,
            amount_minor: 1000,
        }],
        "fnf-refund-debt-reserve",
    )
    .await
    .unwrap();
    kabipay_payables::commit_transfer(&tx, &generate, &debt_owner, &[reserved[0].id], &target)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let correction = kabipay_payables::salary_correction::correct(
        &tx,
        &prepare,
        f.loan.today,
        kabipay_payables::salary_correction::CorrectionRequest {
            employee_id: employee,
            prepayment_id: prepayment,
            kind: "RETURNED_FUNDS".into(),
            amount: "50.00".into(),
            value_date: f.loan.today,
            external_reference: "fixture return".into(),
            evidence_reference: "verified actual return".into(),
            reason: "verified returned prepayment".into(),
            command_key: "fnf-refund-correction".into(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(correction["consumed_refund_minor"], 1000);
    let refund_id = Uuid::parse_str(correction["refund_liability_id"].as_str().unwrap()).unwrap();
    let refund = f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT source_id,source_version FROM employee_liability WHERE tenant_id=$1 AND id=$2 AND source_kind='SALARY_PAYMENT_REFUND'", [tenant.into(), refund_id.into()])).await.unwrap().unwrap();
    let correction_id: Uuid = refund.try_get("", "source_id").unwrap();
    let refund_version: String = refund.try_get("", "source_version").unwrap();
    let role_id = Uuid::parse_str(record["role"].as_str().unwrap()).unwrap();
    let added = f.admin.execute(Statement::from_sql_and_values(DbBackend::Postgres, "INSERT INTO role_permission(role_id,permission_id) SELECT $1,id FROM permission WHERE resource='payroll' AND action='salary_payment_refund'", [role_id.into()])).await.unwrap();
    assert_eq!(added.rows_affected(), 1);
    f.sql("INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES($1,$2,$3,'payroll','salary_payment_refund','ALL')", vec![Uuid::new_v4().into(),tenant.into(),role_id.into()]).await;
    let direct_claims: ClientClaims = serde_json::from_value(json!({"sub":maker.sub,"tenant_id":tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":["payroll:salary_payment_refund"],"permission_scopes":{"payroll:salary_payment_refund":"ALL"}})).unwrap();
    let direct =
        PayableAuthority::local(&direct_claims, tenant, Action::SalaryPaymentRefund).unwrap();
    let direct_owner = kabipay_payables::Owner {
        kind: kabipay_payables::OwnerKind::SalaryPaymentRefund,
        id: correction_id,
        revision: 1,
    };
    let selection = |amount_minor| kabipay_payables::Selection {
        liability_id: refund_id,
        employee_id: employee,
        source_version: refund_version.clone(),
        amount_minor,
    };
    let tx = f.loan.db.begin().await.unwrap();
    let direct_hold = kabipay_payables::reserve(
        &tx,
        &direct,
        &direct_owner,
        &[selection(600)],
        "fnf-direct-held",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let bank_id = Uuid::new_v4();
    f.sql("INSERT INTO employee_bank(id,tenant_id,employee_id,account_number,ifsc_code,bank_name,is_primary,is_verified) VALUES($1,$2,$3,'001234567890','ABCD0123456','Synthetic Bank',true,true)",vec![bank_id.into(),tenant.into(),employee.into()]).await;
    let _bank_updated: chrono::DateTime<chrono::Utc> = f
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
            liability_ids: vec![refund_id],
            claim_assessments: vec![],
            reason: "Actual approved award source selection".into(),
        }),
        loan_decision: ExitFinancialDecision {
            reason: "No active loan exposures for this employee".into(),
            loans: vec![],
        },
    };
    assert!(
        fnf::draft::save(&f.loan.db, tenant, &maker, &context, &subject, &input, None, None,)
            .await
            .is_err(),
        "FNF cannot select a source held by direct payment"
    );
    let tx = f.loan.db.begin().await.unwrap();
    let cash = kabipay_payables::settle_payment(
        &tx,
        &direct,
        &direct_owner,
        &[kabipay_payables::PaymentAmount {
            allocation_id: direct_hold[0].id,
            amount_minor: 600,
        }],
        "fixture refund account",
        "fixture refund payment",
        json!({"valueDate":f.loan.today,"evidenceReference":"verified direct refund"}),
        "fnf-direct-settled",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let first_return = return_cash(&f.loan.db, &direct, cash[0], 200, f.loan.today, "first").await;
    let proof_before = cash_evidence(&f.admin, tenant, &[cash[0], first_return]).await;
    let review = fnf::draft::save(
        &f.loan.db, tenant, &maker, &context, &subject, &input, None, None,
    )
    .await
    .unwrap();
    let sources = &review.snapshot.authoritative.as_ref().unwrap().sources;
    let line = sources
        .iter()
        .find(|line| line.liability_id == refund_id)
        .expect("reviewed correction refund line");
    assert_eq!(line.kind, "SALARY_PAYMENT_REFUND");
    assert_eq!(line.source_id, correction_id);
    assert_eq!(line.selected_minor, 600);
    assert_eq!(line.prior_paid_minor, 400);
    assert_eq!(line.taxable_minor, 0);
    assert_eq!(line.withholding_minor, 0);
    assert!(!line.other_setoff && !line.loan_setoff);
    // Model an old gross-paid snapshot in memory without mutating stored review evidence.
    let mut legacy = review.clone();
    let legacy_line = legacy
        .snapshot
        .authoritative
        .as_mut()
        .unwrap()
        .sources
        .iter_mut()
        .find(|line| line.liability_id == refund_id)
        .unwrap();
    legacy_line.prior_paid_minor = 600;
    let fnf_authority = PayableAuthority::local(&maker, tenant, Action::FnfPrepare).unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let legacy_error = fnf::statement_review::verify(
        &tx,
        &maker,
        &context,
        &subject,
        &legacy,
        &fnf_authority,
        LoanPermission::FnfPreparation,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(legacy_error, kabipay_common::KabiPayError::Conflict(ref message) if message.contains("recorded prior payments changed"))
    );
    tx.rollback().await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    assert!(
        kabipay_payables::reserve(
            &tx,
            &direct,
            &direct_owner,
            &[selection(1)],
            "fnf-direct-conflict"
        )
        .await
        .is_err(),
        "FNF reservation must block direct payment of its remainder"
    );
    tx.rollback().await.unwrap();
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
    let _second_return =
        return_cash(&f.loan.db, &direct, cash[0], 150, f.loan.today, "second").await;
    let frozen_before = review_evidence(&f.admin, tenant, review.fnf_id, employee).await;
    let denied = fnf::statement_review::transition(
        &f.loan.db,
        tenant,
        &checker,
        &context,
        &subject,
        review.fnf_id,
        review.revision,
        &review.fingerprint,
        "APPROVE",
        "Stale prior payment review must be rejected",
    )
    .await;
    assert!(matches!(
        denied,
        Err(kabipay_common::KabiPayError::Conflict(_))
    ));
    assert_eq!(
        review_evidence(&f.admin, tenant, review.fnf_id, employee).await,
        frozen_before,
        "failed approval must not mutate financial or review evidence"
    );
    let submitted = fnf::draft::save(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        &subject,
        &input,
        Some(review.revision),
        Some(&review.fingerprint),
    )
    .await;
    assert!(
        matches!(submitted, Err(kabipay_common::KabiPayError::Conflict(_))),
        "a submitted stale revision must be rejected before refresh"
    );
    assert_eq!(
        review_evidence(&f.admin, tenant, review.fnf_id, employee).await,
        frozen_before
    );
    let missing = fnf::draft::save(
        &f.loan.db, tenant, &maker, &context, &subject, &input, None, None,
    )
    .await;
    assert!(
        matches!(missing, Err(kabipay_common::KabiPayError::Conflict(_))),
        "a stale same-request replay needs current references"
    );
    assert_eq!(
        review_evidence(&f.admin, tenant, review.fnf_id, employee).await,
        frozen_before
    );
    assert_eq!(
        cash_evidence(&f.admin, tenant, &[cash[0], first_return]).await,
        proof_before,
        "subsequent return preserves earlier payment evidence"
    );
    fnf::statement_review::transition(
        &f.loan.db,
        tenant,
        &checker,
        &context,
        &subject,
        review.fnf_id,
        review.revision,
        &review.fingerprint,
        "REJECT",
        "Review stale after actual refund return",
    )
    .await
    .unwrap();
    let rejected_before = review_evidence(&f.admin, tenant, review.fnf_id, employee).await;
    let wrong = fnf::draft::save(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        &subject,
        &input,
        Some(review.revision + 1),
        Some(&review.fingerprint),
    )
    .await;
    assert!(
        matches!(wrong, Err(kabipay_common::KabiPayError::Conflict(_))),
        "refresh must reject stale optimistic references"
    );
    assert_eq!(
        review_evidence(&f.admin, tenant, review.fnf_id, employee).await,
        rejected_before
    );
    // The request is deliberately unchanged: current references must allow a
    // stale rejected review to be recalculated rather than replayed.
    let refreshed = fnf::draft::save(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        &subject,
        &input,
        Some(review.revision),
        Some(&review.fingerprint),
    )
    .await
    .unwrap();
    assert_eq!(
        refreshed.revision,
        review.revision + 1,
        "same request with exact current references must refresh stale financial evidence"
    );
    assert_ne!(refreshed.fingerprint, review.fingerprint);
    let line = refreshed
        .snapshot
        .authoritative
        .as_ref()
        .unwrap()
        .sources
        .iter()
        .find(|line| line.liability_id == refund_id)
        .unwrap();
    assert_eq!(line.prior_paid_minor, 250);
    assert_eq!(line.selected_minor, 750);
    assert_eq!(line.gross_minor, 750);
    let review = refreshed;
    let fresh_before = review_evidence(&f.admin, tenant, review.fnf_id, employee).await;
    let replay = fnf::draft::save(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        &subject,
        &input,
        Some(review.revision),
        Some(&review.fingerprint),
    )
    .await
    .unwrap();
    assert_eq!(replay.revision, review.revision);
    assert_eq!(replay.fingerprint, review.fingerprint);
    assert_eq!(
        review_evidence(&f.admin, tenant, review.fnf_id, employee).await,
        fresh_before,
        "fresh replay must not persist verifier side effects"
    );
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
        "Maker reviewed current refund balance",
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
    let issued = f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT s.projection,to_jsonb(p) AS payout,p.withholding FROM fnf_statement s JOIN fnf_payout_source p ON p.tenant_id=s.tenant_id AND p.fnf_id=s.fnf_id WHERE s.tenant_id=$1 AND s.fnf_id=$2 AND p.liability_id=$3", [tenant.into(),review.fnf_id.into(),refund_id.into()])).await.unwrap().expect("issued statement must persist the reviewed refund source");
    let projection: serde_json::Value = issued.try_get("", "projection").unwrap();
    let payout: serde_json::Value = issued.try_get("", "payout").unwrap();
    assert_eq!(payout["source_kind"], "SALARY_PAYMENT_REFUND");
    assert_eq!(payout["selected_minor"], 750);
    assert_eq!(
        issued.try_get::<Decimal>("", "withholding").unwrap(),
        Decimal::ZERO
    );
    let source_after = f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT a.state,a.amount_minor,b.outstanding_minor FROM employee_liability_allocation a CROSS JOIN LATERAL hrms_payable_balance_v1(a.tenant_id,a.employee_id,a.liability_id) b WHERE a.tenant_id=$1 AND a.liability_id=$2 AND a.owner_kind='FNF_DRAFT' AND a.owner_id=$3 AND a.owner_revision=$4", [tenant.into(),refund_id.into(),review.fnf_id.into(),review.revision.into()])).await.unwrap().unwrap();
    assert_eq!(
        source_after.try_get::<String>("", "state").unwrap(),
        "TRANSFERRED"
    );
    assert_eq!(
        source_after.try_get::<i64>("", "amount_minor").unwrap(),
        750
    );
    assert_eq!(
        source_after
            .try_get::<i64>("", "outstanding_minor")
            .unwrap(),
        0
    );
    let tx = f.loan.db.begin().await.unwrap();
    assert!(
        kabipay_payables::reserve(
            &tx,
            &direct,
            &direct_owner,
            &[selection(1)],
            "fnf-direct-after-issue"
        )
        .await
        .is_err(),
        "issued FNF transfer cannot be paid directly"
    );
    tx.rollback().await.unwrap();
    let frozen = f
        .admin
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT projection FROM fnf_statement WHERE tenant_id=$1 AND fnf_id=$2",
            [tenant.into(), review.fnf_id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<serde_json::Value>("", "projection")
        .unwrap();
    assert_eq!(projection, frozen);
    assert_eq!(
        cash_evidence(&f.admin, tenant, &[cash[0], first_return]).await,
        proof_before
    );
    let issued_before = review_evidence(&f.admin, tenant, review.fnf_id, employee).await;
    let replay = fnf::draft::save(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        &subject,
        &input,
        Some(review.revision),
        Some(&review.fingerprint),
    )
    .await
    .unwrap();
    assert_eq!(replay.revision, review.revision);
    assert_eq!(replay.fingerprint, review.fingerprint);
    assert_eq!(
        review_evidence(&f.admin, tenant, review.fnf_id, employee).await,
        issued_before,
        "issued replay must preserve all evidence"
    );
}
