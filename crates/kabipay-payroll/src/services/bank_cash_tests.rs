//! Execute only after the reviewed fresh fixture has issued a positive FNF.
use super::*;
use kabipay_common::{context::ClientClaims, entitlements::Entitlements};
use sea_orm::{ConnectOptions, Database};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf};

#[tokio::test]
#[ignore = "requires reviewed fresh payment runtime and positive FNF issuance receipt"]
async fn fnf_cash_uses_real_receipt_replay_and_current_authority() {
    let path = PathBuf::from(
        std::env::var("KABIPAY_PAYMENT_RUNTIME_FIXTURE")
            .expect("fresh payment runtime receipt required"),
    )
    .canonicalize()
    .unwrap();
    let record: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(record["kind"], "payment-restricted-runtime-v1");
    let manifest_path = PathBuf::from(record["sourceManifest"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    let manifest: Value = serde_json::from_str(
        std::fs::read_to_string(&manifest_path)
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(manifest["purpose"], "payment-review-fresh-v1");
    assert_eq!(manifest["host"], "127.0.0.1");
    assert_eq!(
        path.parent().unwrap().parent().unwrap(),
        manifest_path.parent().unwrap()
    );
    let root = PathBuf::from(manifest["root"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(manifest_path.parent().unwrap(), root);
    assert_eq!(
        root.parent().unwrap(),
        PathBuf::from("D:/work/heliorventures/.codex-tmp")
            .canonicalize()
            .unwrap()
    );
    let source_receipt = PathBuf::from(manifest["reviewedSourceReceipt"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    let source_bytes = std::fs::read(&source_receipt).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&source_bytes)),
        manifest["reviewedSourceReceiptSha256"].as_str().unwrap()
    );
    let source: Value = serde_json::from_slice(&source_bytes).unwrap();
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
    let database = record["database"].as_str().unwrap();
    assert_eq!(database, manifest["databases"]["payroll"].as_str().unwrap());
    let schema = record["schema"].as_str().unwrap();
    assert!(
        schema.starts_with("financial_chain_")
            && schema
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    );
    let role = record["runtimeRole"].as_str().unwrap();
    let suffix = path
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("financial-fullchain-")
        .unwrap();
    assert_eq!(role, format!("payment_native_{}", &suffix[..16]));
    let grants = std::fs::read(path.parent().unwrap().join("payment-runtime-grants.sql")).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(grants)),
        record["runtimeContractSha256"].as_str().unwrap()
    );
    let financial_path = PathBuf::from(record["sourceFinancialReceipt"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(financial_path.parent().unwrap(), path.parent().unwrap());
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(std::fs::read(&financial_path).unwrap())
        ),
        record["sourceFinancialReceiptSha256"].as_str().unwrap()
    );
    let port = manifest["port"]
        .as_u64()
        .filter(|port| *port > 1024 && *port < 65536)
        .unwrap();
    let connect = |user: &str| {
        let mut options = ConnectOptions::new(format!(
            "postgres://{user}@127.0.0.1:{port}/{database}?sslmode=disable"
        ));
        options
            .set_schema_search_path(format!("{schema},public"))
            .max_connections(2)
            .sqlx_logging(false);
        options
    };
    let admin = Database::connect(connect("controls_fixture"))
        .await
        .unwrap();
    let db = Database::connect(connect(role)).await.unwrap();
    let receipts:Value=admin.query_one(stmt(&format!("SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS receipts FROM {schema}.databasechangelog"),vec![])).await.unwrap().unwrap().try_get("","receipts").unwrap();
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&receipts).unwrap())
        ),
        record["migrationReceiptSha256"].as_str().unwrap()
    );
    for (connection, expected) in [(&admin, "controls_fixture"), (&db, role)] {
        let row=connection.query_one(stmt("SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_schema() AS schema",vec![])).await.unwrap().unwrap();
        assert_eq!(row.try_get::<String>("", "db").unwrap(), database);
        assert_eq!(row.try_get::<String>("", "actor").unwrap(), expected);
        assert_eq!(row.try_get::<String>("", "host").unwrap(), "127.0.0.1");
        assert_eq!(row.try_get::<i64>("", "port").unwrap(), port as i64);
        assert_eq!(row.try_get::<String>("", "schema").unwrap(), schema);
    }
    let server = admin
        .query_one(stmt("SHOW data_directory", vec![]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        PathBuf::from(server.try_get::<String>("", "data_directory").unwrap())
            .canonicalize()
            .unwrap(),
        PathBuf::from(manifest["data"].as_str().unwrap())
            .canonicalize()
            .unwrap()
    );
    let restricted=db.query_one(stmt("SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AS ok FROM pg_roles WHERE rolname=current_user",vec![])).await.unwrap().unwrap();
    assert!(restricted.try_get::<bool>("", "ok").unwrap());
    let boundary=db.query_one(stmt("SELECT NOT has_schema_privilege(current_user,$1,'CREATE') AND NOT has_any_column_privilege(current_user,$2,'INSERT') AND NOT has_any_column_privilege(current_user,$3,'INSERT') AND NOT has_table_privilege(current_user,$4,'DELETE') AS ok",vec![schema.into(),format!("{schema}.fnf_statement").into(),format!("{schema}.employee_liability").into(),format!("{schema}.employee_liability_settlement").into()])).await.unwrap().unwrap();
    assert!(
        boundary.try_get::<bool>("", "ok").unwrap(),
        "payment runtime must not own or create sources or delete evidence"
    );
    verify_restricted_boundary(&db, schema).await;
    let issued: Value = serde_json::from_str(
        &std::fs::read_to_string(path.parent().unwrap().join("positive-fnf-issuance.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(issued["kind"], "payment-positive-issued-fnf-v1");
    assert_eq!(issued["tenant"], record["tenant"]);
    let id = |value: &Value| Uuid::parse_str(value.as_str().unwrap()).unwrap();
    let tenant = id(&issued["tenant"]);
    let unrelated_loan = id(&issued["unrelatedLoan"]);
    let unrelated_claim = id(&issued["unrelatedClaim"]);
    assert_eq!(
        unrelated_exposure(&admin, tenant, unrelated_loan, unrelated_claim).await,
        issued["unrelatedExposure"]
    );
    let cash_user = id(&record["cash_user"]);
    let permission = "payroll:fnf_cash_settle";
    let claims:ClientClaims=serde_json::from_value(json!({"sub":cash_user,"tenant_id":tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":[permission],"permission_scopes":HashMap::from([(permission,"ALL")])})).unwrap();
    let entitlements = Entitlements::load(&admin, tenant).await.unwrap();
    let actor = BankActor::new(&claims, tenant, BankPermission::FnfCash, &entitlements).unwrap();
    let request = Uuid::new_v4();
    let input = json!({"requestId":request,"fnfId":issued["fnf"],"employeeId":issued["employee"],"liabilityId":issued["liability"],"sourceVersion":issued["sourceVersion"],"revision":issued["revision"],"fingerprint":issued["fingerprint"],"amount":"25.00","accountReference":"SYNTHETIC-ACCOUNT","externalReference":"OBSERVED-ONE","valueDate":entitlements.business_date(),"reason":"Confirmed actual synthetic cash","evidence":"Synthetic payment statement"});
    let parse = |input: Value| serde_json::from_value::<FnfCashInput>(input).unwrap();
    let first = settle(
        &db,
        &actor,
        parse(input.clone()),
        entitlements.business_date(),
    )
    .await
    .unwrap();
    assert_eq!(first["outstandingMinor"], "7500");
    let replay = settle(
        &db,
        &actor,
        parse(input.clone()),
        entitlements.business_date(),
    )
    .await
    .unwrap();
    assert_eq!(first["settlementId"], replay["settlementId"]);
    let mut changed = input.clone();
    changed["amount"] = json!("30.00");
    assert!(
        settle(&db, &actor, parse(changed), entitlements.business_date())
            .await
            .is_err()
    );
    for key in ["employeeId", "fnfId", "liabilityId"] {
        let mut wrong = input.clone();
        wrong["requestId"] = json!(Uuid::new_v4());
        wrong[key] = json!(Uuid::new_v4());
        assert!(
            settle(&db, &actor, parse(wrong), entitlements.business_date())
                .await
                .is_err()
        );
    }
    let mut wrong_claim = input.clone();
    wrong_claim["requestId"] = json!(Uuid::new_v4());
    wrong_claim["liabilityId"] = issued["unrelatedExposure"]["claimLiability"]["id"].clone();
    assert!(
        settle(
            &db,
            &actor,
            parse(wrong_claim),
            entitlements.business_date()
        )
        .await
        .is_err(),
        "an approved actual claim is not an FNF cash source"
    );
    let mut wrong_loan = input.clone();
    wrong_loan["requestId"] = json!(Uuid::new_v4());
    wrong_loan["fnfId"] = json!(unrelated_loan);
    assert!(
        settle(&db, &actor, parse(wrong_loan), entitlements.business_date())
            .await
            .is_err(),
        "a funded loan is not an FNF cash source"
    );
    for key in ["sourceVersion", "fingerprint"] {
        let mut wrong = input.clone();
        wrong["requestId"] = json!(Uuid::new_v4());
        wrong[key] = json!("0".repeat(64));
        assert!(
            settle(&db, &actor, parse(wrong), entitlements.business_date())
                .await
                .is_err()
        );
    }
    assert!(BankActor::new(
        &claims,
        Uuid::new_v4(),
        BankPermission::FnfCash,
        &entitlements
    )
    .is_err());
    let mut stale = input.clone();
    stale["requestId"] = json!(Uuid::new_v4());
    stale["revision"] = json!(999);
    assert!(
        settle(&db, &actor, parse(stale), entitlements.business_date())
            .await
            .is_err()
    );
    let mut excess = input.clone();
    excess["requestId"] = json!(Uuid::new_v4());
    excess["amount"] = json!("100.00");
    excess["externalReference"] = json!("OBSERVED-EXCESS");
    assert!(
        settle(&db, &actor, parse(excess), entitlements.business_date())
            .await
            .is_err()
    );
    let role_id = id(&record["cash_role"]);
    admin.execute(stmt("UPDATE permission_scope SET scope_type='SELF' WHERE tenant_id=$1 AND role_id=$2 AND resource='payroll' AND action='fnf_cash_settle'",vec![tenant.into(),role_id.into()])).await.unwrap();
    assert!(
        settle(
            &db,
            &actor,
            parse(input.clone()),
            entitlements.business_date()
        )
        .await
        .is_err(),
        "replay requires current ALL permission"
    );
    admin.execute(stmt("UPDATE permission_scope SET scope_type='ALL' WHERE tenant_id=$1 AND role_id=$2 AND resource='payroll' AND action='fnf_cash_settle'",vec![tenant.into(),role_id.into()])).await.unwrap();
    let mut second = input;
    second["requestId"] = json!(Uuid::new_v4());
    second["amount"] = json!("75.00");
    second["externalReference"] = json!("OBSERVED-TWO");
    let mut competing = second.clone();
    competing["requestId"] = json!(Uuid::new_v4());
    competing["externalReference"] = json!("OBSERVED-COMPETING");
    let (one, two) = tokio::join!(
        settle(&db, &actor, parse(second), entitlements.business_date()),
        settle(&db, &actor, parse(competing), entitlements.business_date())
    );
    assert_ne!(
        one.is_ok(),
        two.is_ok(),
        "only one competing payment may consume the remaining cash"
    );
    let complete = one.or(two).unwrap();
    assert_eq!(complete["outstandingMinor"], "0");
    let tx = db.begin().await.unwrap();
    let returned = kabipay_payables::reverse_settlement(
        &tx,
        &actor.payable().unwrap(),
        id(&first["settlementId"]),
        1000,
        "FNF-RETURN-ONE",
        "Confirmed return of FNF cash",
        json!({"evidenceReference":"Observed return statement"}),
        &format!("fnf-return-test:{}", Uuid::new_v4()),
    )
    .await;
    assert!(returned.is_ok(), "the dedicated FNF cash authority must be able to reverse its own recorded settlement: {returned:?}");
    assert_eq!(
        kabipay_payables::remaining(&tx, tenant, id(&issued["employee"]), id(&issued["liability"]))
            .await
            .unwrap(),
        1000
    );
    tx.rollback().await.unwrap();
    let statement_before: Value = admin.query_one(stmt("SELECT projection FROM fnf_statement WHERE tenant_id=$1 AND fnf_id=$2", vec![tenant.into(),id(&issued["fnf"]).into()])).await.unwrap().unwrap().try_get("", "projection").unwrap();
    let returned = json!({"requestId":Uuid::new_v4(),"fnfId":issued["fnf"],"employeeId":issued["employee"],"liabilityId":issued["liability"],"sourceVersion":issued["sourceVersion"],"revision":issued["revision"],"fingerprint":issued["fingerprint"],"settlementId":first["settlementId"],"amount":"10.00","valueDate":entitlements.business_date(),"externalReference":"FNF-RETURN-ONE","reason":"Confirmed FNF cash return","evidence":"Observed return bank evidence"});
    let parse_return = |v: Value| serde_json::from_value::<FnfReturnInput>(v).unwrap();
    let original_date: String = admin.query_one(stmt("SELECT p.evidence->>'valueDate' AS value_date FROM employee_liability_settlement s JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id WHERE s.tenant_id=$1 AND s.id=$2 AND s.amount_minor>0 AND p.kind='CASH'", vec![tenant.into(),id(&first["settlementId"]).into()])).await.unwrap().unwrap().try_get("", "value_date").unwrap();
    let original_date = chrono::NaiveDate::parse_from_str(&original_date, "%Y-%m-%d").unwrap();
    let mut early = returned.clone();
    early["requestId"] = json!(Uuid::new_v4());
    early["valueDate"] = json!(original_date.pred_opt().unwrap());
    early["externalReference"] = json!("FNF-RETURN-TOO-EARLY");
    let ledger_before = cash_return_ledger(&admin, tenant, id(&issued["employee"]), id(&issued["liability"])).await;
    let denied = return_fnf_cash(&db, &actor, parse_return(early), entitlements.business_date()).await;
    assert!(matches!(&denied, Err(KabiPayError::Validation(_))), "a return before the observed original payment must be rejected: {denied:?}");
    assert_eq!(cash_return_ledger(&admin, tenant, id(&issued["employee"]), id(&issued["liability"])).await, ledger_before, "rejected return must not write immutable evidence, a receipt, or change the balance");
    let first_return = return_fnf_cash(&db, &actor, parse_return(returned.clone()), entitlements.business_date()).await.unwrap();
    assert_eq!(first_return["outstandingMinor"], "1000");
    let replay = return_fnf_cash(&db, &actor, parse_return(returned.clone()), entitlements.business_date()).await.unwrap();
    assert_eq!(first_return["reversalId"], replay["reversalId"]);
    let mut changed = returned.clone();
    changed["amount"] = json!("11.00");
    assert!(return_fnf_cash(&db, &actor, parse_return(changed), entitlements.business_date()).await.is_err());
    for field in ["employeeId", "fnfId", "liabilityId", "settlementId"] {
        let mut wrong = returned.clone();
        wrong["requestId"] = json!(Uuid::new_v4());
        wrong[field] = json!(Uuid::new_v4());
        assert!(return_fnf_cash(&db, &actor, parse_return(wrong), entitlements.business_date()).await.is_err());
    }
    let statement_after: Value = admin.query_one(stmt("SELECT projection FROM fnf_statement WHERE tenant_id=$1 AND fnf_id=$2", vec![tenant.into(),id(&issued["fnf"]).into()])).await.unwrap().unwrap().try_get("", "projection").unwrap();
    assert_eq!(statement_before, statement_after, "returns cannot rewrite issued FNF evidence");
    assert_eq!(
        unrelated_exposure(&admin, tenant, unrelated_loan, unrelated_claim).await,
        issued["unrelatedExposure"],
        "FNF cash must not change the separately funded loan or approved claim"
    );
    salary_returns(
        &record,
        &issued,
        &path,
        &admin,
        &db,
        connect(record["prepareRuntimeRole"].as_str().unwrap()),
        &entitlements,
        tenant,
    )
    .await;
}

async fn cash_return_ledger(admin: &DatabaseConnection, tenant: Uuid, employee: Uuid, liability: Uuid) -> Value {
    admin.query_one(stmt("SELECT jsonb_build_object('payments',COALESCE((SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id) FROM employee_liability_payment p WHERE p.tenant_id=$1),'[]'::jsonb),'settlements',COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM employee_liability_settlement s WHERE s.tenant_id=$1),'[]'::jsonb),'allocations',COALESCE((SELECT jsonb_agg(to_jsonb(a) ORDER BY a.id) FROM employee_liability_allocation a WHERE a.tenant_id=$1),'[]'::jsonb),'commands',COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.command_key) FROM employee_liability_command c WHERE c.tenant_id=$1),'[]'::jsonb),'balance',(SELECT to_jsonb(b) FROM hrms_payable_balance_v1($1,$2,$3) b)) AS snapshot",vec![tenant.into(),employee.into(),liability.into()])).await.unwrap().unwrap().try_get("", "snapshot").unwrap()
}

async fn unrelated_exposure(
    admin: &DatabaseConnection,
    tenant: Uuid,
    loan: Uuid,
    claim: Uuid,
) -> Value {
    admin.query_one(stmt("SELECT jsonb_build_object('loan',(SELECT to_jsonb(l) FROM loan_account l WHERE l.tenant_id=$1 AND l.id=$2),'postings',(SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY p.id),'[]') FROM loan_posting p WHERE p.tenant_id=$1 AND p.loan_id=$2),'ledger',(SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY p.id),'[]') FROM loan_ledger_entry p WHERE p.tenant_id=$1 AND p.loan_id=$2),'claim',(SELECT to_jsonb(e) FROM expense e WHERE e.tenant_id=$1 AND e.id=$3),'claimLiability',(SELECT to_jsonb(l) FROM employee_liability l WHERE l.tenant_id=$1 AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=$3),'claimAllocations',(SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id),'[]') FROM employee_liability_allocation a JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id WHERE l.tenant_id=$1 AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=$3)) AS snapshot",vec![tenant.into(),loan.into(),claim.into()])).await.unwrap().unwrap().try_get("","snapshot").unwrap()
}

async fn verify_restricted_boundary(db: &DatabaseConnection, schema: &str) {
    let row=db.query_one(stmt("SELECT NOT EXISTS (SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid=m.member WHERE r.rolname=current_user) AND NOT EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace JOIN pg_roles r ON r.oid=c.relowner WHERE n.nspname=$1 AND r.rolname=current_user) AND NOT has_schema_privilege(current_user,$1,'CREATE') AND NOT EXISTS (SELECT 1 FROM unnest(ARRAY['fnf_settlement','fnf_statement','fnf_review_stage','fnf_financial_review','employee_liability','expense','loan_account','loan_posting']) t WHERE has_any_column_privilege(current_user,format('%I.%I',$1,t),'INSERT')) AND NOT EXISTS (SELECT 1 FROM unnest(ARRAY['fnf_settlement','fnf_statement','fnf_review_stage','fnf_financial_review','expense','loan_account','loan_posting']) t WHERE has_any_column_privilege(current_user,format('%I.%I',$1,t),'UPDATE')) AND NOT EXISTS (SELECT 1 FROM unnest(ARRAY['fnf_settlement','fnf_statement','fnf_review_stage','fnf_financial_review','employee_liability','employee_liability_allocation','employee_liability_payment','employee_liability_settlement','employee_liability_command','employee_liability_event','bank_payment_batch','bank_payment_item','bank_payment_event','expense','loan_account','loan_posting']) t WHERE has_table_privilege(current_user,format('%I.%I',$1,t),'DELETE')) AS restricted",vec![schema.into()])).await.unwrap().unwrap();
    assert!(row.try_get::<bool>("","restricted").unwrap(),"runtime cannot own tenant relations, inherit membership, create source facts, or delete financial evidence");
}

async fn salary_returns(
    record: &Value,
    issued: &Value,
    path: &std::path::Path,
    admin: &DatabaseConnection,
    db: &DatabaseConnection,
    options: ConnectOptions,
    entitlements: &Entitlements,
    tenant: Uuid,
) {
    use crate::services::{
        bank_batch_finish, bank_batch_prepare, bank_templates,
        bank_types::{PrepareBatch, ReconcileBatch, SaveTemplate},
    };
    let prep_role = record["prepareRuntimeRole"].as_str().unwrap();
    let payslip = Uuid::parse_str(issued["salaryPayslip"].as_str().unwrap()).unwrap();
    let stored: Value = admin
        .query_one(stmt(
            "SELECT d.snapshot FROM payroll_draft_calculation d JOIN payslip p ON p.tenant_id=d.tenant_id AND p.payroll_cycle_id=d.cycle_id WHERE p.tenant_id=$1 AND p.id=$2",
            vec![tenant.into(), payslip.into()],
        ))
        .await.unwrap().unwrap().try_get("", "snapshot").unwrap();
    let draft: crate::services::payroll_draft::PayrollDraft =
        serde_json::from_value(stored).unwrap();
    let baseline = payroll_fingerprint(admin, tenant, entitlements, &draft).await;
    let grants = std::fs::read(
        path.parent()
            .unwrap()
            .join("payment-prepare-runtime-grants.sql"),
    )
    .unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(grants)),
        record["prepareRuntimeContractSha256"].as_str().unwrap()
    );
    let prep = Database::connect(options).await.unwrap();
    let row=prep.query_one(stmt("SELECT current_user::text AS actor, NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AS restricted FROM pg_roles WHERE rolname=current_user",vec![])).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "actor").unwrap(), prep_role);
    assert!(row.try_get::<bool>("", "restricted").unwrap());
    verify_restricted_boundary(&prep, record["schema"].as_str().unwrap()).await;
    let uid = |key: &str| Uuid::parse_str(record[key].as_str().unwrap()).unwrap();
    let claims = |user: Uuid, permissions: Vec<&str>| -> ClientClaims {
        let scopes: HashMap<&str, &str> = permissions.iter().map(|p| (*p, "ALL")).collect();
        serde_json::from_value(json!({"sub":user,"tenant_id":tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":permissions,"permission_scopes":scopes})).unwrap()
    };
    let prep_claims = claims(
        uid("prepare_user"),
        vec!["payroll:bank_prepare", "payroll:bank_configure"],
    );
    let configure = BankActor::new(
        &prep_claims,
        tenant,
        BankPermission::Configure,
        entitlements,
    )
    .unwrap();
    let prepare =
        BankActor::new(&prep_claims, tenant, BankPermission::Prepare, entitlements).unwrap();
    let reconcile_claims = claims(uid("bank_user"), vec!["payroll:bank_reconcile"]);
    let reconcile = BankActor::new(
        &reconcile_claims,
        tenant,
        BankPermission::Reconcile,
        entitlements,
    )
    .unwrap();
    let template:SaveTemplate=serde_json::from_value(json!({"requestId":Uuid::new_v4(),"templateId":null,"expectedRevision":0,"name":"Reviewed salary CSV","enabled":true,"definition":{"columns":[{"field":"beneficiaryName","heading":"Beneficiary"},{"field":"accountNumber","heading":"Account"},{"field":"ifsc","heading":"IFSC"},{"field":"amount","heading":"Amount"},{"field":"reference","heading":"Reference"}],"delimiter":",","header":true,"bom":false,"debitAccount":""},"reason":"Synthetic reviewed bank mapping"})).unwrap();
    let saved = bank_templates::save(&prep, &configure, template)
        .await
        .unwrap();
    let make_batch = |amount: &str| -> PrepareBatch {
        serde_json::from_value(json!({"requestId":Uuid::new_v4(),"templateId":saved.template.id,"templateRevision":saved.template.revision,"month":issued["salaryMonth"],"year":issued["salaryYear"],"valueDate":entitlements.business_date(),"selections":[{"liabilityId":issued["salaryLiability"],"employeeId":issued["employee"],"sourceVersion":issued["salarySourceVersion"],"amount":amount,"bankId":issued["bankId"],"bankUpdatedAt":issued["bankUpdatedAt"],"beneficiaryName":"Synthetic Employee"}],"reason":"Reviewed salary and beneficiary details"})).unwrap()
    };
    let batch = bank_batch_prepare::prepare(&prep, &prepare, make_batch("100.00"))
        .await
        .unwrap();
    let id = |v: &Value| Uuid::parse_str(v.as_str().unwrap()).unwrap();
    let batch_id = id(&batch["id"]);
    let item_id = id(&batch["items"][0]["id"]);
    let outcome = |amount: &str| ReconcileBatch {
        request_id: Uuid::new_v4(),
        batch_id,
        item_id,
        outcome: "PAID".into(),
        amount: Some(amount.into()),
        external_reference: Some(format!("TXN-{}", Uuid::new_v4())),
        account_reference: Some("Synthetic paying account".into()),
        reason: "Verified synthetic bank outcome".into(),
        evidence: json!({"statementReference":"Synthetic bank reconciliation evidence"}),
    };
    let first = bank_batch_finish::reconcile(db, &reconcile, outcome("40.00"))
        .await
        .unwrap();
    let settlement = first["batch"]["items"][0]["settlements"][0]["id"].clone();
    let request = json!({"requestId":Uuid::new_v4(),"batchId":batch_id,"itemId":item_id,"settlementId":settlement.clone(),"amount":"10.00","externalReference":"BANK-RETURN-ONE","reason":"Confirmed bank return","evidence":"Bank return statement reference"});
    let parse = |v: Value| serde_json::from_value::<ReturnInput>(v).unwrap();
    let employee = id(&issued["employee"]);
    let liability = id(&issued["salaryLiability"]);
    let available_before: i64 = admin
        .query_one(stmt(
            "SELECT available_minor FROM hrms_payable_balance_v1($1,$2,$3)",
            vec![tenant.into(), employee.into(), liability.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "available_minor")
        .unwrap();
    let held_return = return_salary(db, &reconcile, parse(request.clone()))
        .await
        .expect("a verified partial return must be recorded while the remainder remains held");
    assert_eq!(held_return["batch"]["status"], "RECONCILING");
    assert_eq!(held_return["batch"]["items"][0]["state"], "PAYMENT_HELD");
    let available_after: i64 = admin
        .query_one(stmt(
            "SELECT available_minor FROM hrms_payable_balance_v1($1,$2,$3)",
            vec![tenant.into(), employee.into(), liability.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "available_minor")
        .unwrap();
    assert_eq!(
        available_after,
        available_before + 1000,
        "only the confirmed return becomes newly available"
    );
    let replacement_held = bank_batch_prepare::prepare(&prep, &prepare, make_batch("10.00"))
        .await
        .unwrap();
    let replacement_id = id(&replacement_held["id"]);
    let replacement_item = id(&replacement_held["items"][0]["id"]);
    for invalid in [
        json!({"documentReference":""}),
        json!({"documentReference":"  "}),
        json!({"other":"unrelated evidence"}),
    ] {
        let invalid_outcome = ReconcileBatch {
            request_id: Uuid::new_v4(),
            batch_id: replacement_id,
            item_id: replacement_item,
            outcome: "REJECTED".into(),
            amount: None,
            external_reference: None,
            account_reference: None,
            reason: "Verified synthetic bank rejection".into(),
            evidence: invalid,
        };
        assert!(
            bank_batch_finish::reconcile(db, &reconcile, invalid_outcome)
                .await
                .is_err(),
            "a rejected bank hold requires a meaningful document reference"
        );
    }
    let reject = ReconcileBatch {
        request_id: Uuid::new_v4(),
        batch_id: replacement_id,
        item_id: replacement_item,
        outcome: "REJECTED".into(),
        amount: None,
        external_reference: None,
        account_reference: None,
        reason: "Verified synthetic bank rejection".into(),
        evidence: json!({"documentReference":"Synthetic bank rejection evidence"}),
    };
    bank_batch_finish::reconcile(db, &reconcile, reject)
        .await
        .unwrap();
    assert_eq!(
        held_return["reversalId"],
        return_salary(db, &reconcile, parse(request.clone()))
            .await
            .unwrap()["reversalId"]
    );
    assert!(
        bank_batch_finish::reconcile(db, &reconcile, outcome("60.01"))
            .await
            .is_err(),
        "the original attempt cannot pay beyond its unposted gross amount"
    );
    let complete = bank_batch_finish::reconcile(db, &reconcile, outcome("60.00"))
        .await
        .unwrap();
    assert_eq!(complete["batch"]["status"], "COMPLETE");
    let paid_events:Value=admin.query_one(stmt("SELECT jsonb_agg(to_jsonb(e) ORDER BY id) AS entries FROM bank_payment_event e WHERE tenant_id=$1 AND batch_id=$2 AND kind='PAID'",vec![tenant.into(),batch_id.into()])).await.unwrap().unwrap().try_get("","entries").unwrap();
    assert_eq!(paid_events.as_array().unwrap().len(), 2);
    let partial = return_salary(db, &reconcile, parse(request.clone()))
        .await
        .unwrap();
    let replay = return_salary(db, &reconcile, parse(request.clone()))
        .await
        .unwrap();
    assert_eq!(partial["reversalId"], replay["reversalId"]);
    for key in ["batchId", "itemId", "settlementId"] {
        let mut bad = request.clone();
        bad["requestId"] = json!(Uuid::new_v4());
        bad[key] = json!(Uuid::new_v4());
        assert!(return_salary(db, &reconcile, parse(bad)).await.is_err());
    }
    let mut changed = request.clone();
    changed["amount"] = json!("11.00");
    assert!(return_salary(db, &reconcile, parse(changed)).await.is_err());
    let bank_role = uid("bank_role");
    admin.execute(stmt("UPDATE permission_scope SET scope_type='SELF' WHERE tenant_id=$1 AND role_id=$2 AND resource='payroll' AND action='bank_reconcile'",vec![tenant.into(),bank_role.into()])).await.unwrap();
    assert!(return_salary(db, &reconcile, parse(request.clone()))
        .await
        .is_err());
    admin.execute(stmt("UPDATE permission_scope SET scope_type='ALL' WHERE tenant_id=$1 AND role_id=$2 AND resource='payroll' AND action='bank_reconcile'",vec![tenant.into(),bank_role.into()])).await.unwrap();
    let mut rest = request.clone();
    rest["requestId"] = json!(Uuid::new_v4());
    rest["amount"] = json!("30.00");
    rest["externalReference"] = json!("BANK-RETURN-TWO");
    let returned = return_salary(db, &reconcile, parse(rest)).await.unwrap();
    assert_eq!(returned["batch"]["status"], "COMPLETE");
    assert_eq!(returned["batch"]["items"][0]["settledMinor"], "10000");
    assert_eq!(returned["batch"]["items"][0]["reversedMinor"], "4000");
    let originals = returned["batch"]["items"][0]["settlements"]
        .as_array()
        .unwrap();
    assert_eq!(originals.len(), 2);
    let original = originals
        .iter()
        .find(|entry| entry["id"] == settlement)
        .unwrap();
    assert_eq!(original["amountMinor"], "4000");
    assert_eq!(original["reversedMinor"], "4000");
    let returns = original["returns"].as_array().unwrap();
    assert_eq!(returns.len(), 2);
    assert!(returns
        .iter()
        .any(|entry| entry["externalReference"] == "BANK-RETURN-ONE"
            && entry["amountMinor"] == "1000"
            && entry["evidence"]
                .to_string()
                .contains("Bank return statement reference")));
    let after_events:Value=admin.query_one(stmt("SELECT jsonb_agg(to_jsonb(e) ORDER BY id) AS entries FROM bank_payment_event e WHERE tenant_id=$1 AND batch_id=$2 AND kind='PAID'",vec![tenant.into(),batch_id.into()])).await.unwrap().unwrap().try_get("","entries").unwrap();
    assert_eq!(
        paid_events, after_events,
        "returns must not rewrite original bank events"
    );
    let mut excess = request;
    excess["requestId"] = json!(Uuid::new_v4());
    excess["amount"] = json!("0.01");
    excess["externalReference"] = json!("BANK-RETURN-EXCESS");
    assert!(return_salary(db, &reconcile, parse(excess)).await.is_err());
    let replacement = bank_batch_prepare::prepare(&prep, &prepare, make_batch("40.00"))
        .await
        .unwrap();
    assert_ne!(replacement["id"], batch["id"]);
    assert_eq!(payroll_fingerprint(admin, tenant, entitlements, &draft).await, baseline,
        "salary outcomes, returns and replacement reservations must not change the actual combined payroll fingerprint");
}

async fn payroll_fingerprint(
    admin: &DatabaseConnection,
    tenant: Uuid,
    entitlements: &Entitlements,
    draft: &crate::services::payroll_draft::PayrollDraft,
) -> String {
    let tx = admin.begin().await.unwrap();
    let result = crate::services::loan_recovery::fingerprint(&tx, tenant, entitlements, draft)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    result
}
