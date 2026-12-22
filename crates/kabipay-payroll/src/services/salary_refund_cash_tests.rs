//! Run only after the salary-correction economic test on its fresh owned fixture.
use super::*;
use kabipay_common::context::ClientClaims;
use sea_orm::{ConnectOptions, Database, DbBackend, Statement};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf};

fn hash(path: &std::path::Path) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

#[tokio::test]
#[ignore = "requires the fresh source-bound salary correction fixture after its economic test"]
async fn actual_salary_refund_settlement_and_return_roundtrip() {
    let path = PathBuf::from(std::env::var("KABIPAY_SALARY_CORRECTION_FIXTURE").expect("owned fixture required")).canonicalize().unwrap();
    let record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(record["kind"], "owned-salary-correction-fixture-v1");
    let manifest_path = PathBuf::from(record["sourceManifest"].as_str().unwrap()).canonicalize().unwrap();
    let manifest: Value = serde_json::from_str(std::fs::read_to_string(&manifest_path).unwrap().trim_start_matches('\u{feff}')).unwrap();
    assert_eq!(manifest["kind"], "owned-local-controls-fixture-v1");
    assert_eq!(manifest["host"], "127.0.0.1");
    let root = PathBuf::from(manifest["root"].as_str().unwrap()).canonicalize().unwrap();
    assert_eq!(manifest_path.parent().unwrap(), root);
    assert_eq!(root.parent().unwrap(), PathBuf::from("D:/work/heliorventures/.codex-tmp").canonicalize().unwrap());
    assert_eq!(path.parent().unwrap().parent().unwrap(), root);
    let receipt = PathBuf::from(record["sourceReceipt"].as_str().unwrap()).canonicalize().unwrap();
    assert_eq!(receipt.parent().unwrap(), path.parent().unwrap());
    assert_eq!(hash(&receipt), record["sourceReceiptSha256"].as_str().unwrap());
    let reviewed = PathBuf::from(record["reviewedSourceReceipt"].as_str().unwrap()).canonicalize().unwrap();
    assert_eq!(hash(&reviewed), record["reviewedSourceReceiptSha256"].as_str().unwrap());
    let workspace = PathBuf::from("D:/work/heliorventures").canonicalize().unwrap();
    let approved: Value = serde_json::from_slice(&std::fs::read(&reviewed).unwrap()).unwrap();
    assert_eq!(approved["kind"], "payment-fixture-source-receipt-v1");
    for sources in [&approved["sources"], &record["sourceHashes"]] {
        for (name, expected) in sources.as_object().unwrap() {
            let file = workspace.join(name).canonicalize().unwrap();
            assert!(file.starts_with(&workspace));
            assert_eq!(hash(&file), expected.as_str().unwrap());
        }
    }
    assert_eq!(hash(&path.parent().unwrap().join("salary-runtime-grants.sql")), record["runtimeContractSha256"].as_str().unwrap());
    let schema = record["schema"].as_str().unwrap();
    assert!(schema.starts_with("controls_chain_") && schema.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let role = record["runtimeRole"].as_str().unwrap();
    let suffix = path.parent().unwrap().file_name().unwrap().to_str().unwrap().strip_prefix("fullchain-").unwrap();
    assert_eq!(role, format!("salary_native_{}", &suffix[..16]));
    let database = record["database"].as_str().unwrap();
    assert_eq!(record["database"], manifest["databases"]["leave"]);
    let port = manifest["port"].as_u64().filter(|p| *p > 1024 && *p < 65536).unwrap();
    let connect = |user: &str| {
        let mut options = ConnectOptions::new(format!("postgres://{user}@127.0.0.1:{port}/{database}?sslmode=disable"));
        options.set_schema_search_path(format!("{schema},public")).max_connections(2).sqlx_logging(false);
        options
    };
    let db = Database::connect(connect(role)).await.unwrap();
    let admin = Database::connect(connect("controls_fixture")).await.unwrap();
    for (connection, expected) in [(&db, role), (&admin, "controls_fixture")] {
        let row = connection.query_one(Statement::from_string(DbBackend::Postgres, "SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_schema() AS schema")).await.unwrap().unwrap();
        assert_eq!(row.try_get::<String>("", "db").unwrap(), database);
        assert_eq!(row.try_get::<String>("", "actor").unwrap(), expected);
        assert_eq!(row.try_get::<String>("", "host").unwrap(), "127.0.0.1");
        assert_eq!(row.try_get::<i64>("", "port").unwrap(), port as i64);
        assert_eq!(row.try_get::<String>("", "schema").unwrap(), schema);
    }
    let server = admin.query_one(Statement::from_string(DbBackend::Postgres, "SHOW data_directory")).await.unwrap().unwrap();
    assert_eq!(PathBuf::from(server.try_get::<String>("", "data_directory").unwrap()).canonicalize().unwrap(), PathBuf::from(manifest["data"].as_str().unwrap()).canonicalize().unwrap());
    let receipts: Value = admin.query_one(Statement::from_string(DbBackend::Postgres, "SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS receipts FROM databasechangelog")).await.unwrap().unwrap().try_get("", "receipts").unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(serde_json::to_vec(&receipts).unwrap())), record["migrationReceiptSha256"].as_str().unwrap());
    let role_check = db.query_one(Statement::from_string(DbBackend::Postgres, "SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolinherit AND NOT rolreplication AND NOT rolbypassrls AND NOT has_schema_privilege(current_user,current_schema(),'CREATE') AS ok FROM pg_roles WHERE rolname=current_user")).await.unwrap().unwrap();
    assert!(role_check.try_get::<bool>("", "ok").unwrap());
    let id = |name: &str| Uuid::parse_str(record[name].as_str().unwrap()).unwrap();
    let tenant = id("tenant");
    let employee = id("employee");
    let permission = "payroll:salary_payment_refund";
    let claims: ClientClaims = serde_json::from_value(json!({"sub":id("user"),"tenant_id":tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":[permission],"permission_scopes":HashMap::from([(permission,"ALL")])})).unwrap();
    let metadata = crate::metadata_test_support::payroll_metadata(tenant).await;
    let actor = BankActor::new(&claims, tenant, BankPermission::SalaryPaymentRefund, &metadata).unwrap();
    let row = admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT c.id,c.value_date,c.refund_liability_id,l.source_version FROM employee_salary_prepayment_correction c JOIN employee_liability l ON l.tenant_id=c.tenant_id AND l.id=c.refund_liability_id WHERE c.tenant_id=$1 AND c.employee_id=$2 AND c.external_reference='RETURN-3' AND c.consumed_refund_minor=1000", [tenant.into(), employee.into()])).await.unwrap().expect("run the economic fixture first");
    let correction: Uuid = row.try_get("", "id").unwrap();
    let liability: Uuid = row.try_get("", "refund_liability_id").unwrap();
    let version: String = row.try_get("", "source_version").unwrap();
    let correction_date: chrono::NaiveDate = row.try_get("", "value_date").unwrap();
    let before: Value = admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT to_jsonb(a) AS snapshot FROM employee_salary_prepayment_application a JOIN employee_salary_prepayment_correction c ON c.tenant_id=a.tenant_id AND c.prepayment_id=a.prepayment_id WHERE c.tenant_id=$1 AND c.id=$2", [tenant.into(), correction.into()])).await.unwrap().unwrap().try_get("", "snapshot").unwrap();
    let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    let payment = || RefundInput { correction_id: correction, employee_id: employee, amount: "6.00".into(), value_date: date, account_reference: "cash account".into(), external_reference: "refund payment".into(), evidence_reference: "verified payment".into(), reason: "verified refund".into(), command_key: "refund-roundtrip".into() };
    let list = candidates(&db, &actor, None, 100).await.unwrap();
    assert!(list["items"].as_array().unwrap().iter().any(|item| item["correctionId"] == correction.to_string() && item["liabilityId"] == liability.to_string() && item["availableMinor"] == "1000"));
    // The separate FNF claims grant only the authority needed to exercise the
    // same real reservation service used by FNF preparation.
    let grant = admin.execute(Statement::from_sql_and_values(DbBackend::Postgres, "INSERT INTO role_permission(role_id,permission_id) SELECT $1,id FROM permission WHERE resource='payroll' AND action='fnf_prepare'", [id("role").into()])).await.unwrap();
    assert_eq!(grant.rows_affected(), 1);
    admin.execute(Statement::from_sql_and_values(DbBackend::Postgres, "INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES($1,$2,$3,'payroll','fnf_prepare','ALL')", [Uuid::new_v4().into(), tenant.into(), id("role").into()])).await.unwrap();
    let fnf_claims: ClientClaims = serde_json::from_value(json!({"sub":id("user"),"tenant_id":tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":["payroll:fnf_prepare"],"permission_scopes":{"payroll:fnf_prepare":"ALL"}})).unwrap();
    let fnf_authority = kabipay_payables::PayableAuthority::local(&fnf_claims, tenant, kabipay_payables::Action::FnfPrepare).unwrap();
    let fnf_owner = kabipay_payables::Owner { kind: kabipay_payables::OwnerKind::FnfDraft, id: Uuid::new_v4(), revision: 1 };
    let selection = |amount_minor| kabipay_payables::Selection { liability_id: liability, employee_id: employee, source_version: version.clone(), amount_minor };
    let tx = db.begin().await.unwrap();
    kabipay_payables::reserve(&tx, &fnf_authority, &fnf_owner, &[selection(1000)], "fnf-refund-exclusive").await.unwrap();
    tx.commit().await.unwrap();
    assert!(settle(&db, &actor, payment(), date).await.is_err(), "FNF reservation must block direct payment");
    let tx = db.begin().await.unwrap();
    kabipay_payables::release_draft(&tx, &fnf_authority, &fnf_owner, "fixture FNF reservation released").await.unwrap();
    tx.commit().await.unwrap();
    let paid = settle(&db, &actor, payment(), date).await.unwrap();
    assert_eq!(paid["outstandingMinor"], "400");
    assert_eq!(settle(&db, &actor, payment(), date).await.unwrap(), paid);
    let next_fnf = kabipay_payables::Owner { kind: kabipay_payables::OwnerKind::FnfDraft, id: Uuid::new_v4(), revision: 1 };
    let tx = db.begin().await.unwrap();
    assert!(kabipay_payables::reserve(&tx, &fnf_authority, &next_fnf, &[selection(1000)], "fnf-refund-after-payment-excess").await.is_err(), "FNF cannot reserve the paid amount");
    tx.rollback().await.unwrap();
    let tx = db.begin().await.unwrap();
    kabipay_payables::reserve(&tx, &fnf_authority, &next_fnf, &[selection(400)], "fnf-refund-after-payment-remainder").await.unwrap();
    kabipay_payables::release_draft(&tx, &fnf_authority, &next_fnf, "fixture FNF remainder released").await.unwrap();
    tx.commit().await.unwrap();
    let mut changed = payment(); changed.amount = "7.00".into();
    assert!(settle(&db, &actor, changed, date).await.is_err());
    let mut wrong = payment(); wrong.employee_id = Uuid::new_v4(); wrong.command_key = "wrong-employee".into();
    assert!(settle(&db, &actor, wrong, date).await.is_err());
    let settlement = Uuid::parse_str(paid["settlementId"].as_str().unwrap()).unwrap();
    let returned = || RefundReturnInput { correction_id: correction, employee_id: employee, settlement_id: settlement, amount: "2.50".into(), value_date: date, external_reference: "refund returned".into(), evidence_reference: "verified return".into(), reason: "returned funds".into(), command_key: "refund-return-roundtrip".into() };
    let original_date: String = admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT p.evidence->>'valueDate' AS value_date FROM employee_liability_settlement s JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id WHERE s.tenant_id=$1 AND s.id=$2 AND s.amount_minor>0 AND p.kind='CASH'", [tenant.into(),settlement.into()])).await.unwrap().unwrap().try_get("", "value_date").unwrap();
    let original_date = chrono::NaiveDate::parse_from_str(&original_date, "%Y-%m-%d").unwrap();
    let mut early = returned();
    early.value_date = original_date.pred_opt().unwrap();
    early.external_reference = "refund returned too early".into();
    early.command_key = "refund-return-too-early".into();
    let ledger_before = cash_return_ledger(&admin, tenant, employee, liability).await;
    let denied = return_refund(&db, &actor, early, date).await;
    assert!(matches!(&denied, Err(KabiPayError::Validation(_))), "a return before the observed original payment must be rejected: {denied:?}");
    assert_eq!(cash_return_ledger(&admin, tenant, employee, liability).await, ledger_before, "rejected return must not write immutable evidence, a receipt, or change the balance");
    let mut early_payment = payment();
    early_payment.amount = "1.00".into();
    early_payment.value_date = correction_date.pred_opt().unwrap();
    early_payment.external_reference = "refund payment too early".into();
    early_payment.command_key = "refund-payment-too-early".into();
    let ledger_before = cash_return_ledger(&admin, tenant, employee, liability).await;
    let denied = settle(&db, &actor, early_payment, date).await;
    assert!(matches!(&denied, Err(KabiPayError::Validation(_))), "a refund payment before its correction source must be rejected: {denied:?}");
    assert_eq!(cash_return_ledger(&admin, tenant, employee, liability).await, ledger_before, "rejected refund payment must not write immutable evidence, a receipt, or change the balance");
    let reversal = return_refund(&db, &actor, returned(), date).await.unwrap();
    assert_eq!(reversal["outstandingMinor"], "650");
    assert_eq!(return_refund(&db, &actor, returned(), date).await.unwrap(), reversal);
    let mut excessive = returned(); excessive.amount = "4.00".into(); excessive.command_key = "refund-return-excess".into();
    assert!(return_refund(&db, &actor, excessive, date).await.is_err());
    let after: Value = admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT to_jsonb(a) AS snapshot FROM employee_salary_prepayment_application a JOIN employee_salary_prepayment_correction c ON c.tenant_id=a.tenant_id AND c.prepayment_id=a.prepayment_id WHERE c.tenant_id=$1 AND c.id=$2", [tenant.into(), correction.into()])).await.unwrap().unwrap().try_get("", "snapshot").unwrap();
    assert_eq!(before, after);
    admin.execute(Statement::from_sql_and_values(DbBackend::Postgres, "DELETE FROM role_permission WHERE role_id=$1 AND permission_id IN (SELECT id FROM permission WHERE resource='payroll' AND action='salary_payment_refund')", [id("role").into()])).await.unwrap();
    assert!(return_refund(&db, &actor, returned(), date).await.is_err(), "replay must revalidate current permission");
}

async fn cash_return_ledger(admin: &DatabaseConnection, tenant: Uuid, employee: Uuid, liability: Uuid) -> Value {
    admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT jsonb_build_object('payments',COALESCE((SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id) FROM employee_liability_payment p WHERE p.tenant_id=$1),'[]'::jsonb),'settlements',COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM employee_liability_settlement s WHERE s.tenant_id=$1),'[]'::jsonb),'allocations',COALESCE((SELECT jsonb_agg(to_jsonb(a) ORDER BY a.id) FROM employee_liability_allocation a WHERE a.tenant_id=$1),'[]'::jsonb),'commands',COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.command_key) FROM employee_liability_command c WHERE c.tenant_id=$1),'[]'::jsonb),'balance',(SELECT to_jsonb(b) FROM hrms_payable_balance_v1($1,$2,$3) b)) AS snapshot", [tenant.into(),employee.into(),liability.into()])).await.unwrap().unwrap().try_get("", "snapshot").unwrap()
}
