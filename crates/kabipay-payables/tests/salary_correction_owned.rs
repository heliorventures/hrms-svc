//! Explicitly invoked only with a newly prepared, source-bound owned full-chain fixture.
use kabipay_common::context::ClientClaims;
use kabipay_payables::{Action, Owner, OwnerKind, PayableAuthority, Selection};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;

fn hash(path: &std::path::Path) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}
fn request(employee: Uuid, prepayment: Uuid, amount: &str, key: &str, reference: &str) -> kabipay_payables::salary_correction::CorrectionRequest {
    kabipay_payables::salary_correction::CorrectionRequest {
        employee_id: employee, prepayment_id: prepayment, kind: "RETURNED_FUNDS".into(), amount: amount.into(),
        value_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
        external_reference: reference.into(), evidence_reference: "bank return evidence".into(),
        reason: "verified funds returned".into(), command_key: key.into(),
    }
}
async fn scalar(db: &DatabaseConnection, sql: &str, tenant: Uuid, id: Uuid) -> i64 {
    db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, [tenant.into(), id.into()]))
        .await.unwrap().unwrap().try_get("", "n").unwrap()
}

#[tokio::test]
#[ignore = "requires a fresh source-bound 0159 full-chain restricted runtime fixture"]
async fn actual_corrections_preserve_issued_evidence_and_refund_only_consumed_debt() {
    let path = PathBuf::from(std::env::var("KABIPAY_SALARY_CORRECTION_FIXTURE").expect("explicit owned fixture required")).canonicalize().unwrap();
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
    let approved: Value=serde_json::from_slice(&std::fs::read(&reviewed).unwrap()).unwrap();
    assert_eq!(approved["kind"], "payment-fixture-source-receipt-v1");
    for (name, expected) in approved["sources"].as_object().unwrap() {
        let file = workspace.join(name).canonicalize().unwrap();
        assert!(file.starts_with(&workspace));
        assert_eq!(hash(&file), expected.as_str().unwrap());
    }
    for (name, expected) in record["sourceHashes"].as_object().unwrap() {
        let file = workspace.join(name).canonicalize().unwrap();
        assert!(file.starts_with(&workspace));
        assert_eq!(hash(&file), expected.as_str().unwrap());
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
    let connect = |user: &str| { let mut options = ConnectOptions::new(format!("postgres://{user}@127.0.0.1:{port}/{database}?sslmode=disable")); options.set_schema_search_path(format!("{schema},public")).max_connections(2).sqlx_logging(false); options };
    let db = Database::connect(connect(role)).await.unwrap();
    let admin = Database::connect(connect("controls_fixture")).await.unwrap();
    for (connection, expected) in [(&db, role), (&admin, "controls_fixture")] {
        let row=connection.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_schema() AS schema")).await.unwrap().unwrap();
        assert_eq!(row.try_get::<String>("", "db").unwrap(), database);
        assert_eq!(row.try_get::<String>("", "actor").unwrap(), expected);
        assert_eq!(row.try_get::<String>("", "host").unwrap(), "127.0.0.1");
        assert_eq!(row.try_get::<i64>("", "port").unwrap(), port as i64);
        assert_eq!(row.try_get::<String>("", "schema").unwrap(), schema);
    }
    let server = admin.query_one(Statement::from_string(DbBackend::Postgres,"SHOW data_directory")).await.unwrap().unwrap();
    assert_eq!(PathBuf::from(server.try_get::<String>("", "data_directory").unwrap()).canonicalize().unwrap(), PathBuf::from(manifest["data"].as_str().unwrap()).canonicalize().unwrap());
    let receipts: Value=admin.query_one(Statement::from_string(DbBackend::Postgres,"SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS receipts FROM databasechangelog")).await.unwrap().unwrap().try_get("", "receipts").unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(serde_json::to_vec(&receipts).unwrap())), record["migrationReceiptSha256"].as_str().unwrap());
    let role_check=db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolinherit AND NOT rolreplication AND NOT rolbypassrls AS ok FROM pg_roles WHERE rolname=current_user")).await.unwrap().unwrap();
    assert!(role_check.try_get::<bool>("", "ok").unwrap());
    let boundaries=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT NOT has_schema_privilege(current_user,$1,'CREATE') AND NOT has_table_privilege(current_user,$2,'DELETE') AND NOT has_table_privilege(current_user,$3,'DELETE') AS ok",[schema.into(),format!("{schema}.employee_salary_prepayment_correction").into(),format!("{schema}.employee_liability_settlement").into()])).await.unwrap().unwrap();
    assert!(boundaries.try_get::<bool>("", "ok").unwrap());
    let id = |name: &str| Uuid::parse_str(record[name].as_str().unwrap()).unwrap();
    let tenant=id("tenant"); let employee=id("employee"); let user=id("user");
    let permissions = ["payroll:prepare", "payroll:generate", "payroll:salary_payment_refund"];
    let claims: ClientClaims=serde_json::from_value(json!({"sub":user,"tenant_id":tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":permissions,"permission_scopes":permissions.iter().map(|p|(*p,"ALL")).collect::<HashMap<_,_>>()})).unwrap();
    assert!(PayableAuthority::local(&claims,Uuid::new_v4(),Action::PayrollPrepare).is_err(),"authority cannot cross tenants");
    let prepare=PayableAuthority::local(&claims,tenant,Action::PayrollPrepare).unwrap();
    let generate=PayableAuthority::local(&claims,tenant,Action::PayrollGenerate).unwrap();
    let date=chrono::NaiveDate::from_ymd_opt(2026,12,17).unwrap();
    let tx=db.begin().await.unwrap();
    let first=kabipay_payables::salary::record_prepayment(&tx,&prepare,employee,2026,11,10000,date,"account-1","paid-1",json!({"evidence_reference":"observed bank salary"}),"prepaid-1").await.unwrap();
    tx.commit().await.unwrap();
    let tx=db.begin().await.unwrap();
    let mut future=request(employee,first,"1.00","future-correction","future-return");
    future.value_date=chrono::NaiveDate::from_ymd_opt(2026,12,18).unwrap();
    assert!(kabipay_payables::salary_correction::correct(&tx,&prepare,date,future).await.is_err(),"an observed return cannot be future-dated");
    tx.rollback().await.unwrap();
    let tx=db.begin().await.unwrap();
    let first_receipt=kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,first,"20.00","correction-1","return-1")).await.unwrap();
    tx.commit().await.unwrap();
    let tx=db.begin().await.unwrap();
    assert_eq!(kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,first,"20.00","correction-1","return-1")).await.unwrap(),first_receipt);
    assert!(kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,first,"21.00","correction-1","return-1")).await.is_err());
    assert!(kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,first,"81.00","correction-2","return-2")).await.is_err());
    tx.rollback().await.unwrap();
    let tx=db.begin().await.unwrap();
    let partial_target=kabipay_payables::create_generated(&tx,&generate,kabipay_payables::GeneratedKind::Payroll,id("partialSlip"),employee,6000,json!({"fixture":"reviewed partial salary"})).await.unwrap();
    kabipay_payables::salary::apply_prepayment(&tx,&generate,&partial_target,first,6000,2000,id("partialSlip")).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(scalar(&db,"SELECT amount_minor AS n FROM employee_liability WHERE tenant_id=$1 AND source_kind='SALARY_OVERPAYMENT' AND source_id=$2",tenant,first).await,2000);
    assert_eq!(scalar(&db,"SELECT applied_minor AS n FROM employee_salary_prepayment_application WHERE tenant_id=$1 AND prepayment_id=$2",tenant,first).await,6000);
    let tx=db.begin().await.unwrap();
    let zero=kabipay_payables::salary::record_prepayment(&tx,&prepare,employee,2026,12,10000,date,"account-zero","paid-zero",json!({"evidence_reference":"observed bank salary"}),"prepaid-zero").await.unwrap();
    tx.commit().await.unwrap();
    let tx=db.begin().await.unwrap();
    kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,zero,"100.00","zero-correction","zero-return")).await.unwrap();
    tx.commit().await.unwrap();
    let tx=db.begin().await.unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by,authority_context) VALUES($1,$2,$3,'SALARY_OVERPAYMENT',$4,$5,'RECEIVABLE',1000,'INR',$6,$7,$8)",[Uuid::new_v4().into(),tenant.into(),employee.into(),zero.into(),"a".repeat(64).into(),json!({"fixture":"orphan source attempt"}).into(),user.into(),json!({}).into()])).await.unwrap();
    let denied=tx.commit().await.unwrap_err();
    assert!(denied.to_string().contains("salary overpayment requires its exact applied net prepayment"),"{denied}");
    assert_eq!(scalar(&db,"SELECT COUNT(*)::bigint AS n FROM employee_liability WHERE tenant_id=$1 AND source_kind='SALARY_OVERPAYMENT' AND source_id=$2",tenant,zero).await,0);
    let tx=db.begin().await.unwrap();
    let prepayment=kabipay_payables::salary::record_prepayment(&tx,&prepare,employee,2026,12,10000,date,"account-2","paid-2",json!({"evidence_reference":"observed bank salary"}),"prepaid-2").await.unwrap();
    let target=kabipay_payables::create_generated(&tx,&generate,kabipay_payables::GeneratedKind::Payroll,id("slip"),employee,8000,json!({"fixture":"reviewed salary"})).await.unwrap();
    assert!(kabipay_payables::salary::apply_prepayment(&tx,&generate,&target,zero,0,0,id("slip")).await.is_err(),"a fully corrected payment cannot be applied");
    kabipay_payables::salary::apply_prepayment(&tx,&generate,&target,prepayment,8000,2000,id("slip")).await.unwrap();
    tx.commit().await.unwrap();
    let debt=admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id,source_version FROM employee_liability WHERE tenant_id=$1 AND source_kind='SALARY_OVERPAYMENT' AND source_id=$2",[tenant.into(),prepayment.into()])).await.unwrap().unwrap();
    let debt_id: Uuid=debt.try_get("", "id").unwrap(); let version: String=debt.try_get("", "source_version").unwrap();
    let owner=Owner {kind:OwnerKind::PayrollDraft,id:id("cycle"),revision:1};
    let tx=db.begin().await.unwrap();
    let reserved=kabipay_payables::reserve(&tx,&prepare,&owner,&[Selection {liability_id:debt_id,employee_id:employee,source_version:version,amount_minor:1000}],"recover-debt").await.unwrap();
    tx.commit().await.unwrap();
    let tx=db.begin().await.unwrap();
    let denied=tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_salary_prepayment_correction(tenant_id,id,prepayment_id,employee_id,kind,amount_minor,value_date,external_reference,evidence_reference,reason,applied,debt_cancelled_minor,consumed_refund_minor,salary_reversed_minor,actor_id) VALUES($1,$2,$3,$4,'RETURNED_FUNDS',100,$5,'FORGED-HELD','bank receipt','return evidence',true,100,0,0,$6)",[tenant.into(),Uuid::new_v4().into(),prepayment.into(),employee.into(),date.into(),user.into()])).await.unwrap_err();
    assert!(denied.to_string().contains("salary debt reservations"),"{denied}");
    tx.rollback().await.unwrap();
    let tx=db.begin().await.unwrap();
    assert!(kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,prepayment,"1.00","held-correction","held-return")).await.is_err(),"pending debt reservation must not be silently released");
    kabipay_payables::commit_transfer(&tx,&generate,&owner,&[reserved[0].id],&target).await.unwrap();
    tx.commit().await.unwrap();
    let tx=db.begin().await.unwrap();
    let result=kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,prepayment,"50.00","correction-3","return-3")).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(result["debt_cancelled_minor"],1000); assert_eq!(result["consumed_refund_minor"],1000); assert_eq!(result["salary_reversed_minor"],3000);
    assert_eq!(scalar(&db,"SELECT b.outstanding_minor AS n FROM employee_liability l CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=$1 AND l.source_kind='SALARY_OVERPAYMENT' AND l.source_id=$2",tenant,prepayment).await,0);
    assert_eq!(scalar(&db,"SELECT b.outstanding_minor AS n FROM employee_liability l CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=$1 AND l.id=$2",tenant,target.id).await,3000);
    let refund_id=Uuid::parse_str(result["refund_liability_id"].as_str().unwrap()).unwrap();
    assert_eq!(scalar(&db,"SELECT b.outstanding_minor AS n FROM employee_liability l CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=$1 AND l.id=$2",tenant,refund_id).await,1000);
    assert_eq!(scalar(&db,"SELECT applied_minor AS n FROM employee_salary_prepayment_application WHERE tenant_id=$1 AND prepayment_id=$2",tenant,prepayment).await,8000);
    let tx=db.begin().await.unwrap();
    let duplicate=kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,prepayment,"1.00","new-key","return-1")).await.unwrap_err();
    let constraint: String = admin.query_one(Statement::from_string(DbBackend::Postgres, "SELECT conname::text AS conname FROM pg_constraint WHERE conrelid='employee_salary_prepayment_correction'::regclass AND contype='u' AND pg_get_constraintdef(oid)='UNIQUE (tenant_id, external_reference)'")).await.unwrap().unwrap().try_get("", "conname").unwrap();
    let kabipay_common::KabiPayError::Database(ref database_error) = duplicate else { panic!("duplicate correction reference must fail as a database constraint") };
    assert_eq!(kabipay_common::db_constraint::constraint_name(database_error), Some(constraint.as_str()));
    let sqlstate = match database_error {
        sea_orm::DbErr::Exec(sea_orm::RuntimeErr::SqlxError(error))
        | sea_orm::DbErr::Query(sea_orm::RuntimeErr::SqlxError(error)) => error.as_database_error().and_then(|error| error.code()),
        _ => None,
    };
    assert_eq!(sqlstate.as_deref(), Some("23505"));
    tx.rollback().await.unwrap();
    let checker_claims: ClientClaims=serde_json::from_value(json!({"sub":id("checker"),"tenant_id":tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":permissions,"permission_scopes":permissions.iter().map(|p|(*p,"ALL")).collect::<HashMap<_,_>>()})).unwrap();
    let checker=PayableAuthority::local(&checker_claims,tenant,Action::PayrollPrepare).unwrap();
    let tx=db.begin().await.unwrap();
    assert!(matches!(kabipay_payables::salary_correction::correct(&tx,&checker,date,request(employee,first,"20.00","correction-1","return-1")).await,Err(kabipay_common::KabiPayError::Conflict(_))),"another authorized actor cannot replay a receipt");
    tx.rollback().await.unwrap();
    let tx=db.begin().await.unwrap();
    let denied=tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by,authority_context) VALUES($1,$2,$3,'SALARY_PAYMENT_REFUND',$4,$5,'PAYABLE',1000,'INR',$6,$7,$8)",[Uuid::new_v4().into(),tenant.into(),employee.into(),Uuid::new_v4().into(),"a".repeat(64).into(),json!({"fake":true}).into(),user.into(),json!({}).into()])).await.unwrap_err();
    assert!(denied.to_string().contains("authoritative correction"),"{denied}");
    tx.rollback().await.unwrap();
    let tx=db.begin().await.unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_salary_prepayment_correction(tenant_id,id,prepayment_id,employee_id,kind,amount_minor,value_date,external_reference,evidence_reference,reason,applied,debt_cancelled_minor,consumed_refund_minor,salary_reversed_minor,reversal_id,actor_id) VALUES($1,$2,$3,$4,'RETURNED_FUNDS',100,$5,'MISSING-REVERSAL','bank receipt','return evidence',true,0,0,100,$6,$7)",[tenant.into(),Uuid::new_v4().into(),prepayment.into(),employee.into(),date.into(),Uuid::new_v4().into(),user.into()])).await.unwrap();
    let missing = tx.commit().await.unwrap_err();
    let sqlstate = match &missing {
        sea_orm::DbErr::Exec(sea_orm::RuntimeErr::SqlxError(error))
        | sea_orm::DbErr::Query(sea_orm::RuntimeErr::SqlxError(error)) => error.as_database_error().and_then(|error| error.code()),
        _ => None,
    };
    assert_eq!(sqlstate.as_deref(), Some("23503"), "a salary correction cannot commit without its referenced reversal: {missing}");
    let tx=db.begin().await.unwrap();
    let wrong_period=kabipay_payables::salary::record_prepayment(&tx,&prepare,employee,2026,11,10000,date,"account-wrong","paid-wrong",json!({"evidence_reference":"observed bank salary"}),"prepaid-wrong").await.unwrap();
    kabipay_payables::salary::apply_prepayment(&tx,&generate,&target,wrong_period,0,10000,id("slip")).await.unwrap();
    let denied=tx.commit().await.unwrap_err();
    assert!(denied.to_string().contains("same employee and payroll period") || denied.to_string().contains("match the employee and payroll period"),"{denied}");
    admin.execute(Statement::from_sql_and_values(DbBackend::Postgres,"DELETE FROM role_permission WHERE role_id=$1 AND permission_id IN (SELECT id FROM permission WHERE resource='payroll' AND action='prepare')",[id("role").into()])).await.unwrap();
    let tx=db.begin().await.unwrap();
    assert!(matches!(kabipay_payables::salary_correction::correct(&tx,&prepare,date,request(employee,first,"20.00","correction-1","return-1")).await,Err(kabipay_common::KabiPayError::Forbidden(_))),"replay must revalidate current permission");
    tx.rollback().await.unwrap();
}
