// Isolated synthetic fingerprint sources on the explicitly owned loopback fixture.
use kabipay_payables::fingerprint::{payroll, PayrollScope};
use sea_orm::{ConnectionTrait, Database, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;
const MANIFEST:&str="D:/work/heliorventures/.codex-tmp/controls-fixture-7c673aed04e640249d68b0202e0cd96a/manifest.json";

#[tokio::test]
#[ignore = "explicit owned local payroll fixture only"]
async fn unrelated_prior_salary_payment_does_not_stale_current_review() {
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
    let expected_data = std::path::PathBuf::from(manifest["data"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        expected_data,
        std::path::PathBuf::from(&root)
            .join("data")
            .canonicalize()
            .unwrap()
    );
    let actual_data = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_setting('data_directory') AS data".to_owned(),
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(actual_data.try_get::<String>("", "data").unwrap())
            .canonicalize()
            .unwrap(),
        expected_data
    );
    let schema = format!("fingerprint_review_{}", Uuid::new_v4().simple());
    let tenant = Uuid::new_v4();
    let employee = Uuid::new_v4();
    let other_employee = Uuid::new_v4();
    let old_salary = Uuid::new_v4();
    let allocation = Uuid::new_v4();
    let claim = Uuid::new_v4();
    let category = Uuid::new_v4();
    let prepayment = Uuid::new_v4();
    let claim_liability = Uuid::new_v4();
    let claim_allocation = Uuid::new_v4();
    let lwp_liability = Uuid::new_v4();
    let lwp_allocation = Uuid::new_v4();
    let members = [employee];
    let scope = PayrollScope {
        cycle_id: Uuid::new_v4(),
        employee_ids: &members,
        period_end: chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        payment_date: chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
    };
    db.execute_unprepared(&format!("CREATE SCHEMA {schema}"))
        .await
        .unwrap();
    let tx = db.begin().await.unwrap();
    tx.execute_unprepared(&format!("SET LOCAL search_path={schema}; CREATE TABLE employee_liability(id uuid,tenant_id uuid,employee_id uuid,source_kind text,source_id uuid,amount_minor bigint); CREATE TABLE employee_liability_allocation(id uuid,tenant_id uuid,liability_id uuid,employee_id uuid,state text); CREATE TABLE employee_liability_settlement(id uuid,tenant_id uuid,allocation_id uuid,amount_minor bigint); CREATE TABLE employee_liability_claim_tax(tenant_id uuid,allocation_id uuid,expense_id uuid,decision_revision integer,taxable_minor bigint,exempt_minor bigint); CREATE TABLE expense(id uuid,tenant_id uuid,employee_id uuid,expense_category_id uuid,expense_date date,is_deleted bool DEFAULT false,status text,approved_amount numeric NOT NULL DEFAULT 100,title text,updated_at timestamptz,payment_status text,paid_at timestamptz,payment_reference text); CREATE TABLE expense_tax_policy(tenant_id uuid,category_id uuid,revision integer,fiscal_year integer,effective_from date,effective_until date); CREATE TABLE expense_tax_decision(tenant_id uuid,expense_id uuid,revision integer,exempt_minor bigint); CREATE TABLE employee_salary_prepayment(id uuid,tenant_id uuid,employee_id uuid,year integer,month integer,amount_minor bigint); CREATE TABLE employee_salary_prepayment_application(tenant_id uuid,prepayment_id uuid,payslip_id uuid,applied_minor bigint); CREATE TABLE payroll_liability_policy(tenant_id uuid,revision integer,effective_from date); CREATE TABLE payroll_lwp_adjustment(id uuid,tenant_id uuid,employee_id uuid,net_signed_minor bigint); INSERT INTO employee_liability VALUES('{old_salary}','{tenant}','{other_employee}','PAYROLL','{old_salary}',10000); INSERT INTO employee_liability_allocation VALUES('{allocation}','{tenant}','{old_salary}','{other_employee}','PAYMENT_HELD'); INSERT INTO expense(id,tenant_id,employee_id,expense_category_id,expense_date,status,title,payment_status) VALUES('{claim}','{tenant}','{employee}','{category}','2026-12-01','APPROVED','Travel','PENDING_PAYMENT')")).await.unwrap();
    tx.execute_unprepared("CREATE TABLE employee_salary_prepayment_correction(id uuid,tenant_id uuid,prepayment_id uuid,amount_minor bigint)").await.unwrap();
    let before = payroll(&tx, tenant, &scope).await.unwrap();
    // Match payroll_claims::prepare's candidate predicate on this synthetic source.
    let candidate_sql = format!("SELECT count(*)::bigint AS n FROM expense e LEFT JOIN employee_liability l ON l.tenant_id=e.tenant_id AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=e.id WHERE e.tenant_id='{tenant}' AND e.employee_id='{employee}' AND NOT e.is_deleted AND e.status IN ('APPROVED','PARTIAL_APPROVED') AND e.approved_amount>0 AND e.expense_date<='2026-12-31' AND (e.payment_status<>'PAID' OR l.id IS NOT NULL)");
    let candidate_count = |row: sea_orm::QueryResult| row.try_get::<i64>("", "n").unwrap();
    let count = candidate_count(
        tx.query_one(Statement::from_string(
            DbBackend::Postgres,
            candidate_sql.clone(),
        ))
        .await
        .unwrap()
        .unwrap(),
    );
    assert_eq!(
        count, 1,
        "unregistered pending claim is a payroll candidate"
    );
    tx.execute_unprepared(&format!(
        "UPDATE expense SET payment_status='PAID' WHERE id='{claim}'"
    ))
    .await
    .unwrap();
    let count = candidate_count(
        tx.query_one(Statement::from_string(
            DbBackend::Postgres,
            candidate_sql.clone(),
        ))
        .await
        .unwrap()
        .unwrap(),
    );
    assert_eq!(
        count, 0,
        "paid claim without a registered liability is excluded"
    );
    let paid_unregistered = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        before, paid_unregistered,
        "a change in claim eligibility must stale payroll review"
    );
    tx.execute_unprepared(&format!(
        "UPDATE expense SET payment_status='PENDING_PAYMENT' WHERE id='{claim}'"
    ))
    .await
    .unwrap();
    assert_eq!(before, payroll(&tx, tenant, &scope).await.unwrap());

    tx.execute_unprepared(&format!("INSERT INTO expense(id,tenant_id,employee_id,expense_category_id,expense_date,status,approved_amount,title,payment_status) VALUES ('{}','{tenant}','{employee}','{category}','2026-12-01','APPROVED',0,'Zero approved amount','PENDING_PAYMENT'), ('{}','{tenant}','{employee}','{category}','2026-12-01','APPROVED',100,'Already paid without liability','PAID')",Uuid::new_v4(),Uuid::new_v4())).await.unwrap();
    let count = candidate_count(
        tx.query_one(Statement::from_string(DbBackend::Postgres, candidate_sql))
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(
        count, 1,
        "nonpositive and paid-unregistered claims are excluded"
    );
    assert_eq!(
        before,
        payroll(&tx, tenant, &scope).await.unwrap(),
        "excluded claims must not stale payroll review"
    );
    tx.execute_unprepared(&format!("INSERT INTO employee_liability_settlement VALUES('{}','{tenant}','{allocation}',10000); UPDATE employee_liability_allocation SET state='SETTLED' WHERE id='{allocation}'", Uuid::new_v4())).await.unwrap();
    let after = payroll(&tx, tenant, &scope).await.unwrap();
    assert_eq!(
        before, after,
        "an unrelated employee's prior salary payment must not stale this cycle"
    );
    tx.execute_unprepared(&format!("INSERT INTO expense(id,tenant_id,employee_id,expense_category_id,expense_date,status,title,payment_status) VALUES('{}','{tenant}','{other_employee}','{category}','2026-12-01','APPROVED','Other employee claim','PENDING_PAYMENT'); INSERT INTO employee_salary_prepayment VALUES('{}','{tenant}','{other_employee}',2026,12,1000); INSERT INTO employee_liability VALUES('{}','{tenant}','{employee}','FNF','{}',2000)",Uuid::new_v4(),Uuid::new_v4(),Uuid::new_v4(),Uuid::new_v4())).await.unwrap();
    let unrelated = payroll(&tx, tenant, &scope).await.unwrap();
    assert_eq!(
        after, unrelated,
        "other employees and generated FNF sources are outside this review"
    );
    tx.execute_unprepared(&format!(
        "UPDATE expense SET title='Changed' WHERE id='{claim}'"
    ))
    .await
    .unwrap();
    let changed = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        unrelated, changed,
        "relevant claim source changes must stale review"
    );
    tx.execute_unprepared(&format!(
        "INSERT INTO expense_tax_decision VALUES('{tenant}','{claim}',1,1000)"
    ))
    .await
    .unwrap();
    let tax = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(changed, tax, "relevant tax decisions must stale review");
    tx.execute_unprepared(&format!("INSERT INTO employee_liability VALUES('{claim_liability}','{tenant}','{employee}','EXPENSE_ACTUAL','{claim}',10000); INSERT INTO employee_liability_allocation VALUES('{claim_allocation}','{tenant}','{claim_liability}','{employee}','SETTLED')")).await.unwrap();
    let committed = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(tax, committed, "claim commitment must stale review");
    tx.execute_unprepared(&format!("INSERT INTO employee_liability_claim_tax VALUES('{tenant}','{claim_allocation}','{claim}',1,0,1000)")).await.unwrap();
    let lineage = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        committed, lineage,
        "committed tax lineage must stale review"
    );
    tx.execute_unprepared(&format!("INSERT INTO employee_liability_settlement VALUES('{}','{tenant}','{claim_allocation}',1000)",Uuid::new_v4())).await.unwrap();
    let claim_cash = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        lineage, claim_cash,
        "cash on a relevant claim must stale review"
    );
    tx.execute_unprepared(&format!("INSERT INTO employee_salary_prepayment VALUES('{prepayment}','{tenant}','{employee}',2026,12,1000)")).await.unwrap();
    let prepaid = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        claim_cash, prepaid,
        "relevant period prepayments must stale review"
    );
    tx.execute_unprepared(&format!("INSERT INTO employee_salary_prepayment_correction VALUES('{}','{tenant}','{prepayment}',1000)",Uuid::new_v4())).await.unwrap();
    let corrected = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(prepaid, corrected, "even a fully corrected prepayment must stale review");
    tx.execute_unprepared(&format!("INSERT INTO employee_salary_prepayment_application VALUES('{tenant}','{prepayment}','{}',1000)", Uuid::new_v4())).await.unwrap();
    let applied = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(corrected, applied, "prepayment application must stale review");
    tx.execute_unprepared(&format!(
        "INSERT INTO payroll_lwp_adjustment VALUES('{}','{tenant}','{employee}',500)",
        Uuid::new_v4()
    ))
    .await
    .unwrap();
    let lwp = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(applied, lwp, "relevant LWP adjustment must stale review");
    tx.execute_unprepared(&format!("INSERT INTO employee_liability VALUES('{lwp_liability}','{tenant}','{employee}','LWP_REFUND','{}',500); INSERT INTO employee_liability_allocation VALUES('{lwp_allocation}','{tenant}','{lwp_liability}','{employee}','SETTLED')",Uuid::new_v4())).await.unwrap();
    let lwp_committed = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        lwp, lwp_committed,
        "LWP refund commitment must stale review"
    );
    tx.execute_unprepared(&format!(
        "INSERT INTO expense_tax_policy VALUES('{tenant}','{category}',1,2026,'2026-04-01',NULL)"
    ))
    .await
    .unwrap();
    let policy = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        lwp_committed, policy,
        "an applicable claim policy must stale review"
    );
    tx.execute_unprepared(&format!("INSERT INTO expense_tax_policy VALUES('{tenant}','{category}',3,2026,'2026-10-01','2026-12-31')")).await.unwrap();
    let expired = payroll(&tx, tenant, &scope).await.unwrap();
    assert_eq!(
        policy, expired,
        "an expired policy cannot replace the applicable policy"
    );
    tx.execute_unprepared(&format!(
        "INSERT INTO expense_tax_policy VALUES('{tenant}','{category}',2,2027,'2027-04-01',NULL)"
    ))
    .await
    .unwrap();
    let future = payroll(&tx, tenant, &scope).await.unwrap();
    assert_eq!(
        expired, future,
        "future fiscal policies must not stale this review"
    );
    tx.execute_unprepared(&format!(
        "INSERT INTO payroll_liability_policy VALUES('{tenant}',1,'2026-01-01')"
    ))
    .await
    .unwrap();
    let liability_policy = payroll(&tx, tenant, &scope).await.unwrap();
    assert_ne!(
        future, liability_policy,
        "an applicable recovery policy must stale review"
    );
    tx.rollback().await.unwrap();
}
