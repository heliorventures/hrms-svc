//! Actual outer commands in the receipt-bound synthetic Liquibase schema.
use kabipay_common::{
    context::ClientClaims, entitlements::Entitlements, finance_contract::ExitSubject,
};
use kabipay_loans::*;
use kabipay_loans_domain::*;
use kabipay_payables::{Action, PayableAuthority};
use kabipay_payroll::{
    fnf,
    services::{payroll_approval, payroll_draft, payroll_finalize},
};
use rust_decimal::Decimal;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
    TransactionTrait, Value,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;

#[path = "support/financial_claims.rs"]
mod financial_claims;
#[path = "support/financial_claims_continuation.rs"]
mod financial_claims_continuation;
#[path = "support/payment_fixture.rs"]
mod payment_fixture;
#[path = "support/salary_refund_fnf_owned.rs"]
mod salary_refund_fnf_owned;
#[path = "support/lwp_review_fixture.rs"]
mod lwp_review_fixture;
#[path = "../../kabipay-loans/tests/support/fixture.rs"]
#[allow(dead_code)]
mod loan_fixture;

struct Fixture {
    loan: loan_fixture::Fixture,
    admin: DatabaseConnection,
    checker: Uuid,
    leave_type: Uuid,
}
impl Fixture {
    async fn load() -> Self {
        let path = PathBuf::from(
            std::env::var("KABIPAY_FINANCIAL_OWNED_FIXTURE")
                .expect("explicit owned financial fixture receipt required"),
        )
        .canonicalize()
        .unwrap();
        let record: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(record["kind"], "owned-financial-command-fixture-v1");
        let manifest_path = PathBuf::from(record["sourceManifest"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        let raw = std::fs::read_to_string(&manifest_path).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap();
        let root = PathBuf::from(manifest["root"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        assert_eq!(manifest["kind"], "owned-local-controls-fixture-v1");
        assert_eq!(manifest["host"], "127.0.0.1");
        assert_eq!(manifest["user"], "controls_fixture");
        assert_eq!(
            root.parent().unwrap(),
            PathBuf::from("D:/work/heliorventures/.codex-tmp")
                .canonicalize()
                .unwrap()
        );
        assert_eq!(manifest_path.parent().unwrap(), root);
        assert_eq!(path.parent().unwrap().parent().unwrap(), root);
        let database = record["database"].as_str().unwrap();
        assert_eq!(database, manifest["databases"]["payroll"].as_str().unwrap());
        assert_eq!(
            database,
            format!(
                "hrms_controls_payroll_{}",
                &manifest["fixtureId"].as_str().unwrap()[..12]
            )
        );
        let schema = record["schema"].as_str().unwrap();
        assert!(
            schema.starts_with("financial_chain_")
                && schema.len() < 64
                && schema
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        );
        let role = record["runtimeRole"]
            .as_str()
            .expect("least privilege native login is required");
        assert_eq!(
            role,
            format!(
                "financial_native_{}",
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
        assert_eq!(record["runtimeContractSha256"].as_str().unwrap().len(), 64);
        let grants =
            std::fs::read_to_string(path.parent().unwrap().join("financial-runtime-grants.sql"))
                .unwrap()
                .replace("\r\n", "\n");
        assert_eq!(
            format!("{:x}", Sha256::digest(grants.as_bytes())),
            record["runtimeContractSha256"].as_str().unwrap()
        );
        let port = manifest["port"]
            .as_u64()
            .filter(|p| *p > 1024 && *p < 65536)
            .unwrap();
        let connect = |user: &str| {
            let mut options = ConnectOptions::new(format!(
                "postgres://{user}@127.0.0.1:{port}/{database}?sslmode=disable"
            ));
            options
                .set_schema_search_path(format!("{schema},public"))
                .max_connections(3)
                .sqlx_logging(false);
            options
        };
        let admin = Database::connect(connect("controls_fixture"))
            .await
            .unwrap();
        let db = Database::connect(connect(role)).await.unwrap();
        let receipts:serde_json::Value=admin.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS receipts FROM {schema}.databasechangelog"))).await.unwrap().unwrap().try_get("","receipts").unwrap();
        assert_eq!(
            receipts.as_array().unwrap().len() as u64,
            record["tenantReceipts"].as_u64().unwrap()
        );
        assert_eq!(
            format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&receipts).unwrap())
            ),
            record["migrationReceiptSha256"].as_str().unwrap()
        );
        for (connection, user) in [(&admin, "controls_fixture"), (&db, role)] {
            let row=connection.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_schema() AS schema")).await.unwrap().unwrap();
            assert_eq!(row.try_get::<String>("", "db").unwrap(), database);
            assert_eq!(row.try_get::<String>("", "actor").unwrap(), user);
            assert_eq!(row.try_get::<String>("", "host").unwrap(), "127.0.0.1");
            assert_eq!(row.try_get::<i64>("", "port").unwrap(), port as i64);
            assert_eq!(row.try_get::<String>("", "schema").unwrap(), schema);
        }
        let id = |key: &str| Uuid::parse_str(record[key].as_str().unwrap()).unwrap();
        let tenant = id("tenant");
        let entitlements = Entitlements::load(&admin, tenant).await.unwrap();
        let today = entitlements.business_date();
        let loan = loan_fixture::Fixture {
            db,
            entitlements: Some(entitlements),
            tenant,
            employee: id("employee"),
            user: id("user"),
            other: id("employee"),
            other_user: id("user"),
            manager: id("manager"),
            workflow: id("workflow"),
            step: id("step"),
            policy: Uuid::nil(),
            today,
        };
        Self {
            loan,
            admin,
            checker: id("checker"),
            leave_type: id("leaveType"),
        }
    }
    fn claims(&self, user: Uuid) -> ClientClaims {
        let permissions = [
            "payroll:prepare",
            "payroll:submit",
            "payroll:approve",
            "payroll:generate",
            "payroll:review_configure",
            "payroll:fnf_prepare",
            "payroll:fnf_approve",
            "payroll:fnf_recovery",
            "payroll:fnf_configure",
        ];
        serde_json::from_value(json!({"sub":user,"tenant_id":self.loan.tenant,"iss":"kabipay-client","exp":0,"iat":0,"permissions":permissions,"permission_scopes":permissions.iter().map(|p|(*p,"ALL")).collect::<HashMap<_,_>>()})).unwrap()
    }
    async fn sql(&self, source: &str, values: Vec<Value>) {
        loan_fixture::sql(&self.admin, source, values).await;
    }
    async fn count(&self, table: &str) -> i64 {
        self.admin
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                format!("SELECT count(*) AS n FROM {table} WHERE tenant_id=$1"),
                [self.loan.tenant.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap()
    }
    async fn monthly_source(
        &self,
        name: &str,
        month: i32,
        input: serde_json::Value,
        actor: Uuid,
    ) -> Uuid {
        let tenant = self.loan.tenant;
        let employee = self.loan.employee;
        let cycles=self.admin.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT id,status,payment_date FROM payroll_cycle WHERE tenant_id=$1 AND name=$2 AND year=2026 AND month=$3",
            [tenant.into(),name.into(),month.into()])).await.unwrap();
        assert!(
            cycles.len() <= 1,
            "synthetic source name must identify one cycle"
        );
        let cycle = if let Some(row) = cycles.first() {
            assert_eq!(
                row.try_get::<String>("", "status").unwrap(),
                "DRAFT",
                "issued cycles require a fresh fixture"
            );
            assert_eq!(
                row.try_get::<Option<chrono::NaiveDate>>("", "payment_date")
                    .unwrap(),
                Some(self.loan.today)
            );
            row.try_get("", "id").unwrap()
        } else {
            let cycle = Uuid::new_v4();
            self.sql("INSERT INTO payroll_cycle(id,tenant_id,name,year,month,status,payment_date) VALUES($1,$2,$3,2026,$4,'DRAFT',$5)",vec![cycle.into(),tenant.into(),name.into(),month.into(),self.loan.today.into()]).await;
            cycle
        };
        self.sql("INSERT INTO payroll_period_input(id,tenant_id,employee_id,year,month,input,revision,ready,updated_by) VALUES($1,$2,$3,2026,$4,$5,1,true,$6) ON CONFLICT(tenant_id,employee_id,year,month) DO NOTHING",vec![Uuid::new_v4().into(),tenant.into(),employee.into(),month.into(),input.clone().into(),actor.into()]).await;
        let source_matches:bool=self.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT EXISTS(SELECT 1 FROM payroll_period_input WHERE tenant_id=$1 AND employee_id=$2 AND year=2026 AND month=$3 AND input=$4 AND revision=1 AND ready AND updated_by=$5) AS matches",
            [tenant.into(),employee.into(),month.into(),input.into(),actor.into()])).await.unwrap().unwrap().try_get("","matches").unwrap();
        assert!(
            source_matches,
            "retained source facts must match exactly; never rewrite review history"
        );
        cycle
    }
    async fn funded(&mut self) -> Uuid {
        let f = &mut self.loan;
        let mut rules = loan_fixture::fixture_policy_rules(f.workflow, 100000);
        rules.exposure.per_loan = 20000.into();
        rules.exposure.per_employee = 20000.into();
        f.policy = f
            .apply(
                f.manager,
                "ALL",
                1,
                "financial-policy",
                LoanCommand::PublishPolicy {
                    key: "financial-owned".into(),
                    currency: f.currency(),
                    effective_from: f.today,
                    effective_to: None,
                    rules,
                },
            )
            .await
            .unwrap()
            .record_id;
        let request = f
            .apply(
                f.user,
                "SELF",
                1,
                "financial-request",
                LoanCommand::SubmitRequest {
                    request_id: None,
                    employee_id: None,
                    policy_id: f.policy,
                    amount: 20000.into(),
                    purpose: "Owned actual Loan funding".into(),
                    notes: None,
                    preferences: json!({}),
                },
            )
            .await
            .unwrap();
        let mut decision = f.approval(request.record_id, InterestMethod::InterestFree);
        if let LoanCommand::DecideRequest {
            first_due_date,
            terms: Some(terms),
            ..
        } = &mut decision
        {
            *first_due_date = Some(f.today);
            terms.approved_principal = 20000.into();
            terms.monthly_amount = 1000.into();
        }
        let loan = f
            .apply(
                f.manager,
                "ALL",
                request.version,
                "financial-approval",
                decision,
            )
            .await
            .unwrap()
            .loan_id
            .unwrap();
        f.apply(
            f.manager,
            "ALL",
            1,
            "financial-funding",
            LoanCommand::RecordDisbursement {
                loan_id: loan,
                payment: f.payment(20000),
            },
        )
        .await
        .unwrap();
        loan
    }
}

#[tokio::test]
#[ignore = "requires explicit owned financial fixture"]
async fn actual_outer_payroll_and_authoritative_fnf_commit_or_rollback_once() {
    let mut f = Fixture::load().await;
    assert_eq!(
        f.count("payslip").await,
        0,
        "issued statements require a fresh actual fullchain fixture"
    );
    let loan = f.funded().await;
    let tenant = f.loan.tenant;
    let employee = f.loan.employee;
    let context = f.loan.entitlements.clone().unwrap();
    let maker = f.claims(f.loan.manager);
    let checker = f.claims(f.checker);
    f.sql("INSERT INTO salary_component(id,tenant_id,name,code,type,is_active,is_taxable,is_fixed) SELECT gen_random_uuid(),$1,name,code,'EARNING',true,true,false FROM (VALUES('Statutory Bonus','STATUTORY_BONUS'),('Performance Bonus','PERFORMANCE_BONUS'),('Incentives','INCENTIVE')) c(name,code) ON CONFLICT(tenant_id,code) DO NOTHING",vec![tenant.into()]).await;
    let input = json!({"year":2026,"month":12,"gross_rule":"SOURCE_OVERRIDE","fixed_gross":"10000","earned_gross_override":"10000","lwp_days":"0","lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION","variable_allowance_ot":"0","incentive":"0","advance_already_paid":"0","additional_deductions":[],"statutory_overrides":{"PF":"0","ESI":"0","PT":"0","TDS":"0"},"expected_earned_components":{"BASIC":"10000"},"expected_employer_contributions":{},"expected_statement":{},"historical_lwp_included":false,"ready":true});
    let cycle = f
        .monthly_source("Actual financial commands", 12, input, maker.sub)
        .await;
    let draft =
        payroll_draft::calculate_payroll_cycle(&f.loan.db, tenant, &maker, &context, cycle, None)
            .await
            .unwrap();
    assert!(draft.can_finalize, "{draft:?}");
    let register = kabipay_payroll::services::payroll_register::project(&draft).unwrap();
    assert_eq!(register.total_count, 1);
    assert_eq!(register.period, "2026-12");
    let register_row = &register.rows[0];
    assert_eq!(register_row.employee_id, employee);
    for (column, expected) in [
        ("gross", 10000),
        ("loan_recovery", 1000),
        ("net_earned", 9000),
        ("cash_payable", 9000),
        ("earning:STATUTORY_BONUS", 0),
        ("earning:PERFORMANCE_BONUS", 0),
        ("earning:INCENTIVE", 0),
    ] {
        assert_eq!(
            register_row.values[column].parse::<Decimal>().unwrap(),
            Decimal::from(expected),
            "stored register column {column}"
        );
    }
    assert!(
        payroll_finalize::finalize_payroll_cycle(
            &f.loan.db,
            tenant,
            &maker,
            &context,
            cycle,
            draft.revision,
            &draft.fingerprint,
            Default::default()
        )
        .await
        .is_err()
    );
    payroll_approval::change(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        cycle,
        draft.revision,
        &draft.fingerprint,
        "SUBMIT",
        "Actual maker reviewed complete salary",
        Default::default(),
    )
    .await
    .unwrap();
    assert!(
        payroll_approval::change(
            &f.loan.db,
            tenant,
            &maker,
            &context,
            cycle,
            draft.revision,
            &draft.fingerprint,
            "APPROVE",
            "Maker cannot approve own payroll",
            Default::default()
        )
        .await
        .is_err()
    );
    payroll_approval::change(
        &f.loan.db,
        tenant,
        &checker,
        &context,
        cycle,
        draft.revision,
        &draft.fingerprint,
        "APPROVE",
        "Independent exact payroll review",
        Default::default(),
    )
    .await
    .unwrap();
    f.sql("CREATE FUNCTION fail_financial_owned() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned statement persistence failure'; END $$",vec![]).await;
    f.sql("CREATE TRIGGER fail_financial_owned BEFORE INSERT ON payslip_loan_snapshot FOR EACH ROW EXECUTE FUNCTION fail_financial_owned()",vec![]).await;
    let posting_before = f.count("loan_posting").await;
    let mail_before = f.count("important_email_intent").await;
    let failed = payroll_finalize::finalize_payroll_cycle(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        cycle,
        draft.revision,
        &draft.fingerprint,
        Default::default(),
    )
    .await;
    f.sql(
        "DROP TRIGGER fail_financial_owned ON payslip_loan_snapshot",
        vec![],
    )
    .await;
    assert!(failed.is_err(), "injected persistence failure must fail");
    assert_eq!(f.count("payslip").await, 0);
    assert_eq!(f.count("loan_posting").await, posting_before);
    assert_eq!(f.count("important_email_intent").await, mail_before);
    let result = payroll_finalize::finalize_payroll_cycle(
        &f.loan.db,
        tenant,
        &maker,
        &context,
        cycle,
        draft.revision,
        &draft.fingerprint,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.payslips, 1);
    assert_eq!(
        f.loan
            .account(loan)
            .await
            .principal
            .parse::<Decimal>()
            .unwrap(),
        Decimal::from(19000)
    );
    assert!(f.count("important_email_intent").await > mail_before);
    let slip: Uuid = f
        .admin
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM payslip WHERE tenant_id=$1 AND employee_id=$2",
            [tenant.into(), employee.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "id")
        .unwrap();
    let issued = f.loan.db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT gross_salary,total_deductions,net_salary FROM payslip WHERE tenant_id=$1 AND id=$2",
        [tenant.into(),slip.into()],
    )).await.unwrap().unwrap();
    for (stored, column) in [
        ("gross_salary", "gross"),
        ("total_deductions", "deductions"),
        ("net_salary", "net_earned"),
    ] {
        assert_eq!(
            issued.try_get::<Decimal>("", stored).unwrap(),
            register_row.values[column].parse::<Decimal>().unwrap()
        );
    }
    let issued_components = f.loan.db.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT c.code,p.amount FROM payslip_component p JOIN salary_component c ON c.tenant_id=p.tenant_id AND c.id=p.salary_component_id WHERE p.tenant_id=$1 AND p.payslip_id=$2 ORDER BY c.code",
        [tenant.into(),slip.into()],
    )).await.unwrap();
    assert_eq!(issued_components.len(), 4);
    for component in issued_components {
        let code: String = component.try_get("", "code").unwrap();
        assert_eq!(
            component.try_get::<Decimal>("", "amount").unwrap(),
            register_row.values[&format!("earning:{code}")]
                .parse::<Decimal>()
                .unwrap()
        );
    }
    let correction = late_lwp_carry(&f, &maker, &checker, &context).await;
    authoritative_fnf(&f, loan, slip, correction, &maker, &checker, &context).await;
}

async fn late_lwp_carry(
    f: &Fixture,
    maker: &ClientClaims,
    checker: &ClientClaims,
    context: &Entitlements,
) -> Uuid {
    use kabipay_payroll::services::payroll_lwp_correction as lwp;
    let tenant = f.loan.tenant;
    let employee = f.loan.employee;
    let kind = Uuid::new_v4();
    let request = Uuid::new_v4();
    f.sql("INSERT INTO leave_type(id,tenant_id,name,code,is_paid,half_day_allowed) VALUES($1,$2,'Synthetic approved unpaid leave','FIN_LWP',false,true)",vec![kind.into(),tenant.into()]).await;
    let initial_request = Uuid::new_v4();
    let initial_date: chrono::NaiveDate = "2026-11-16".parse().unwrap();
    f.sql("INSERT INTO leave_request(id,tenant_id,employee_id,leave_type_id,from_date,to_date,days_requested,status,approved_by) VALUES($1,$2,$3,$4,$5,$5,0.5,'APPROVED',$6)",vec![initial_request.into(),tenant.into(),employee.into(),kind.into(),initial_date.into(),f.checker.into()]).await;
    f.sql("INSERT INTO leave_working_date_snapshot(leave_request_id,tenant_id,employee_id,from_date,to_date,requested_days,date_units,calendar_provenance) VALUES($1,$2,$3,$4,$4,0.5,$5,$6)",vec![initial_request.into(),tenant.into(),employee.into(),initial_date.into(),json!([{"date":initial_date,"units":"0.5"}]).into(),json!({"source":"owned approved original half working day"}).into()]).await;
    let initial = kabipay_payroll::services::imported_lwp::review(
        &f.loan.db, tenant, employee, 2026, 11, false,
    )
    .await
    .unwrap();
    let input = json!({"year":2026,"month":11,"gross_rule":"FIXED_MINUS_LWP","fixed_gross":"1000","lwp_days":"0.5","approved_lwp_review_hash":initial["hash"],"lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION","variable_allowance_ot":"0","incentive":"0","advance_already_paid":"0","additional_deductions":[],"statutory_overrides":{"PF":"0","ESI":"0","PT":"0","TDS":"0"},"expected_earned_components":{"BASIC":"983.33"},"expected_employer_contributions":{},"expected_statement":{"earned_gross":"983.33"},"historical_lwp_included":false,"ready":true});
    let original_cycle = f
        .monthly_source("Actual financial commands", 11, input, maker.sub)
        .await;
    let original = payroll_draft::calculate_payroll_cycle(
        &f.loan.db,
        tenant,
        maker,
        context,
        original_cycle,
        None,
    )
    .await
    .unwrap();
    assert!(original.can_finalize, "{original:?}");
    let calculation = &original
        .employees
        .iter()
        .find(|row| row.employee_id == employee)
        .unwrap()
        .prepared
        .as_ref()
        .unwrap()
        .calculation;
    assert_eq!(calculation.lwp_amount, Decimal::new(1667, 2));
    assert_eq!(
        calculation.lwp_days.parse::<Decimal>().unwrap(),
        Decimal::new(5, 1)
    );
    assert_eq!(calculation.gross, Decimal::new(98333, 2));
    assert_eq!(calculation.net_earned, Decimal::new(98333, 2));
    assert_eq!(
        calculation.loan_recovery,
        Decimal::ZERO,
        "November precedes the actual Loan's first due month"
    );
    for (actor, action) in [(maker, "SUBMIT"), (checker, "APPROVE")] {
        payroll_approval::change(
            &f.loan.db,
            tenant,
            actor,
            context,
            original_cycle,
            original.revision,
            &original.fingerprint,
            action,
            "Reviewed original approved half-day unpaid leave deduction",
            Default::default(),
        )
        .await
        .unwrap();
    }
    payroll_finalize::finalize_payroll_cycle(
        &f.loan.db,
        tenant,
        maker,
        context,
        original_cycle,
        original.revision,
        &original.fingerprint,
        Default::default(),
    )
    .await
    .unwrap();
    let row = f.loan.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT p.id,s.statement FROM payslip p JOIN payslip_statement s ON s.tenant_id=p.tenant_id AND s.payslip_id=p.id WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.payroll_cycle_id=$3",
        [tenant.into(),employee.into(),original_cycle.into()])).await.unwrap().unwrap();
    let slip: Uuid = row.try_get("", "id").unwrap();
    let frozen: serde_json::Value = row.try_get("", "statement").unwrap();
    assert_eq!(
        frozen["dated_lwp"]["days"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::new(5, 1)
    );
    assert_eq!(
        frozen["lwp_amount"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::new(1667, 2)
    );
    let from: chrono::NaiveDate = "2026-11-02".parse().unwrap();
    let to: chrono::NaiveDate = "2026-11-13".parse().unwrap();
    let units = [2, 3, 4, 5, 6, 9, 10, 11, 12, 13]
        .map(|day| json!({"date":format!("2026-11-{day:02}"),"units":"1"}));
    f.sql("INSERT INTO leave_request(id,tenant_id,employee_id,leave_type_id,from_date,to_date,days_requested,status,approved_by) VALUES($1,$2,$3,$4,$5,$6,10,'APPROVED',$7)",vec![request.into(),tenant.into(),employee.into(),kind.into(),from.into(),to.into(),f.checker.into()]).await;
    f.sql("INSERT INTO leave_working_date_snapshot(leave_request_id,tenant_id,employee_id,from_date,to_date,requested_days,date_units,calendar_provenance) VALUES($1,$2,$3,$4,$5,10,$6,$7)",vec![request.into(),tenant.into(),employee.into(),from.into(),to.into(),json!(units).into(),json!({"source":"owned later approved ten actual working dates"}).into()]).await;
    let tx = f.loan.db.begin().await.unwrap();
    let authority = PayableAuthority::local(maker, tenant, Action::PayrollConfigure).unwrap();
    lwp::save_policy(
        &tx,
        &authority,
        lwp::Policy {
            revision: 1,
            effective_from: f.loan.today,
            protected_salary_minor: 5000,
            recovery_basis_points: 10000,
            recovery_order: "LWP_THEN_LOANS".into(),
            cutoff_days: 90,
            policy_reference: "Explicit reviewed net recovery policy".into(),
            legal_reference: "Synthetic statutory correction assessment".into(),
            reason: "Protect actual salary and carry unrecovered balance".into(),
        },
        0,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let preview = lwp::preview(&tx, tenant, slip, f.loan.today).await.unwrap();
    let authority = PayableAuthority::local(maker, tenant, Action::PayrollPrepare).unwrap();
    let proposal=lwp::propose(&tx,&authority,slip,f.loan.today,preview["source_version"].as_str().unwrap(),json!({"gross_signed_minor":-33333,"employee_statutory_signed_minor":0,"tds_signed_minor":0,"net_signed_minor":-33333,"settlement_basis":"REVIEWED_NET_ONLY","assessment_reference":"Independent documented source and net-only correction review"}),"Late actual approved LWP after original salary issuance").await.unwrap();
    tx.commit().await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let authority = PayableAuthority::local(checker, tenant, Action::PayrollReview).unwrap();
    let adjustment = lwp::approve(&tx, &authority, proposal, f.loan.today)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let after = lwp::preview(&tx, tenant, slip, f.loan.today).await.unwrap();
    assert_eq!(
        after["evidence"]["gross_signed_minor"], 0,
        "the same approved dated Leave difference cannot be assessed twice"
    );
    tx.rollback().await.unwrap();
    // A later cash issuance of overdue October salary can collect this debt,
    // while its small amount protects salary and leaves a reviewed receivable.
    let input = json!({"year":2026,"month":10,"gross_rule":"SOURCE_OVERRIDE","fixed_gross":"100","earned_gross_override":"100","lwp_days":"0","lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION","variable_allowance_ot":"0","incentive":"0","advance_already_paid":"0","additional_deductions":[],"statutory_overrides":{"PF":"0","ESI":"0","PT":"0","TDS":"0"},"expected_earned_components":{"BASIC":"100"},"expected_employer_contributions":{},"expected_statement":{},"historical_lwp_included":false,"ready":true});
    let cycle = f
        .monthly_source("Actual financial commands", 10, input, maker.sub)
        .await;
    let draft =
        payroll_draft::calculate_payroll_cycle(&f.loan.db, tenant, maker, context, cycle, None)
            .await
            .unwrap();
    assert!(draft.can_finalize, "{draft:?}");
    let prepared = draft
        .employees
        .iter()
        .find(|row| row.employee_id == employee)
        .unwrap()
        .prepared
        .as_ref()
        .unwrap();
    assert_eq!(prepared.payables.as_ref().unwrap().lwp_recovery_minor, 5000);
    payroll_approval::change(
        &f.loan.db,
        tenant,
        maker,
        context,
        cycle,
        draft.revision,
        &draft.fingerprint,
        "SUBMIT",
        "Actual signed LWP and protected salary review",
        Default::default(),
    )
    .await
    .unwrap();
    payroll_approval::change(
        &f.loan.db,
        tenant,
        checker,
        context,
        cycle,
        draft.revision,
        &draft.fingerprint,
        "APPROVE",
        "Independent signed correction and carry assessment",
        Default::default(),
    )
    .await
    .unwrap();
    payroll_finalize::finalize_payroll_cycle(
        &f.loan.db,
        tenant,
        maker,
        context,
        cycle,
        draft.revision,
        &draft.fingerprint,
        Default::default(),
    )
    .await
    .unwrap();
    let source:Uuid=f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM employee_liability WHERE tenant_id=$1 AND source_kind='LWP_RECOVERY' AND source_id=$2",[tenant.into(),adjustment.into()])).await.unwrap().unwrap().try_get("","id").unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    assert_eq!(
        kabipay_payables::remaining(&tx, tenant, employee, source)
            .await
            .unwrap(),
        28333,
        "protected pay leaves an explicit residual correction receivable"
    );
    tx.rollback().await.unwrap();
    assert_eq!(f.count("payroll_lwp_adjustment").await, 1);
    source
}

async fn authoritative_fnf(
    f: &Fixture,
    loan: Uuid,
    slip: Uuid,
    correction: Uuid,
    maker: &ClientClaims,
    checker: &ClientClaims,
    context: &Entitlements,
) {
    let tenant = f.loan.tenant;
    let employee = f.loan.employee;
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
    let fingerprint = command_hash(&(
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
        fingerprint,
    };
    let tx = f.loan.db.begin().await.unwrap();
    let actor = PayableAuthority::local(maker, tenant, Action::FnfConfigure).unwrap();
    fnf::policy::publish(
        &tx,
        &actor,
        &fnf::policy::Publish {
            expected_revision: 0,
            effective_from: f.loan.today,
            definition: fnf::policy::Definition {
                salary_basis: "FROZEN_LWP_BASIS".into(),
                divisor_days: 30,
                rounding: "HALF_UP".into(),
                encashable_leave_types: vec![f.leave_type],
                encashment_cap_half_days: 20,
                notice_start: "RESIGNATION_DATE".into(),
                recovery_order: "OTHER_THEN_LOANS".into(),
                allow_other_setoff: true,
                allow_loan_setoff: true,
            },
            policy_reference: "Synthetic company policy approved".into(),
            legal_reference: "Synthetic legal and tax review evidence".into(),
            reason: "Actual fixture financial policy review".into(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut ids = Vec::new();
    for kind in [
        fnf::valuation_model::Kind::LeaveEncashment,
        fnf::valuation_model::Kind::Gratuity,
        fnf::valuation_model::Kind::Bonus,
        fnf::valuation_model::Kind::NoticeRecovery,
    ] {
        let leave = kind == fnf::valuation_model::Kind::LeaveEncashment;
        let notice = kind == fnf::valuation_model::Kind::NoticeRecovery;
        let request = fnf::valuation_model::Request {
            separation_id: separation,
            kind,
            basis_date: f.loan.today,
            source_key: "PERFORMANCE_BONUS".into(),
            salary_payslip_id: (leave || notice).then_some(slip),
            leave_type_id: leave.then_some(f.leave_type),
            half_days: if leave { 12 } else { 0 },
            waived_notice_days: 0,
            waiver_reference: String::new(),
            gross_minor: if leave || notice { None } else { Some(0) },
            taxable_minor: if leave { 200000 } else { 0 },
            exempt_minor: 0,
            withholding_minor: 0,
            other_setoff: !notice,
            loan_setoff: !notice,
            assessment_reference: "Reviewed actual source and zero withholding".into(),
            source_evidence: json!({"document_reference":"synthetic evidence of actual obligation","eligibility_decision":"Reviewed source eligibility including explicit zero","formula_reference":"Reviewed company valuation formula and source facts"}),
            reason: "Actual independent financial valuation".into(),
        };
        let tx = f.loan.db.begin().await.unwrap();
        let actor = PayableAuthority::local(maker, tenant, Action::FnfPrepare).unwrap();
        let value = fnf::valuation_command::propose(&tx, &actor, context, &subject, &request, 0)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let tx = f.loan.db.begin().await.unwrap();
        let actor = PayableAuthority::local(checker, tenant, Action::FnfApprove).unwrap();
        fnf::valuation_command::decide(
            &tx,
            &actor,
            context,
            &subject,
            value.id,
            &value.source_version,
            true,
            "Independent exact valuation assessment",
            json!({"reference":"independent source and tax review"}),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        ids.push(value.id);
    }
    let salary:Uuid=f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM employee_liability WHERE tenant_id=$1 AND source_kind='PAYROLL' AND source_id=$2",[tenant.into(),slip.into()])).await.unwrap().unwrap().try_get("","id").unwrap();
    let additional=f.admin.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM employee_liability WHERE tenant_id=$1 AND employee_id=$2 AND source_kind='PAYROLL' AND id<>$3 AND status='APPROVED'",[tenant.into(),employee.into(),salary.into()])).await.unwrap();
    assert_eq!(
        additional.len(),
        2,
        "all three real issued salaries must be included in final settlement"
    );
    let additional_salaries = additional
        .iter()
        .map(|row| row.try_get::<Uuid>("", "id").unwrap())
        .collect::<Vec<_>>();
    let liability_ids = [vec![salary, correction], additional_salaries.clone()].concat();
    let input = fnf::model::FinancialInput {
        separation_id: separation,
        value_date: f.loan.today,
        currency: f.loan.currency(),
        exit_review_id: None,
        financial_approval_reference: "Owned authoritative source approval".into(),
        sources: vec![],
        legacy_review: None,
        authoritative: Some(fnf::statement_model::Request {
            version: 2,
            valuation_ids: ids,
            liability_ids,
            claim_assessments: vec![],
            reason: "Actual authoritative sources selection".into(),
        }),
        loan_decision: ExitFinancialDecision {
            reason: "Set off eligible benefit and retain residual debt".into(),
            loans: vec![ExitLoanDecision {
                loan_id: loan,
                final_payroll_cycle_id: None,
                proposed_payroll_recovery: Decimal::ZERO,
                proposed_fnf_recovery: Decimal::from(11750),
                continuing: Some(ContinuingRepayment {
                    first_payment_date: f.loan.today,
                    monthly_amount: 1000.into(),
                    follow_up_user_id: f.loan.manager,
                    agreement_reference: "Actual residual debt agreement".into(),
                }),
            }],
        },
    };
    let review = fnf::draft::save(
        &f.loan.db, tenant, maker, context, &subject, &input, None, None,
    )
    .await
    .unwrap();
    assert_eq!(review.snapshot.employee_payout, Decimal::ZERO);
    assert_eq!(
        review.snapshot.residual_loan_receivable,
        Decimal::from(7250)
    );
    let tx = f.loan.db.begin().await.unwrap();
    assert_eq!(
        kabipay_payables::remaining(&tx, tenant, employee, salary)
            .await
            .unwrap(),
        900000
    );
    assert_eq!(
        kabipay_payables::available(&tx, tenant, employee, salary)
            .await
            .unwrap(),
        0,
        "unpaid salary held for FNF is unavailable to competing payment routes"
    );
    tx.rollback().await.unwrap();
    fnf::statement_review::transition(
        &f.loan.db,
        tenant,
        maker,
        context,
        &subject,
        review.fnf_id,
        review.revision,
        &review.fingerprint,
        "SUBMIT",
        "Maker reviewed authoritative figures",
    )
    .await
    .unwrap();
    assert!(
        fnf::statement_review::transition(
            &f.loan.db,
            tenant,
            maker,
            context,
            &subject,
            review.fnf_id,
            review.revision,
            &review.fingerprint,
            "APPROVE",
            "Maker cannot approve own statement"
        )
        .await
        .is_err()
    );
    fnf::statement_review::transition(
        &f.loan.db,
        tenant,
        checker,
        context,
        &subject,
        review.fnf_id,
        review.revision,
        &review.fingerprint,
        "APPROVE",
        "Independent reviewed final statement",
    )
    .await
    .unwrap();
    f.sql("CREATE TRIGGER fail_financial_owned BEFORE INSERT ON fnf_statement FOR EACH ROW EXECUTE FUNCTION fail_financial_owned()",vec![]).await;
    let posting_before = f.count("loan_posting").await;
    let result = fnf::finalize::finalize(
        &f.loan.db,
        tenant,
        maker,
        context,
        &subject,
        review.revision,
        &review.fingerprint,
    )
    .await;
    f.sql("DROP TRIGGER fail_financial_owned ON fnf_statement", vec![])
        .await;
    assert!(result.is_err());
    assert_eq!(f.count("loan_posting").await, posting_before);
    assert_eq!(f.count("leave_encashment_debit").await, 0);
    assert_eq!(f.count("fnf_statement").await, 0);
    let result = fnf::finalize::finalize(
        &f.loan.db,
        tenant,
        maker,
        context,
        &subject,
        review.revision,
        &review.fingerprint,
    )
    .await
    .unwrap();
    assert!(result.finalized);
    assert_eq!(
        f.loan
            .account(loan)
            .await
            .principal
            .parse::<Decimal>()
            .unwrap(),
        Decimal::from(7250)
    );
    assert_eq!(f.count("leave_encashment_debit").await, 1);
    assert_eq!(f.count("fnf_statement").await, 1);
    fnf::finalize::finalize(
        &f.loan.db,
        tenant,
        maker,
        context,
        &subject,
        review.revision,
        &review.fingerprint,
    )
    .await
    .unwrap();
    assert_eq!(f.count("fnf_statement").await, 1);
    let row=f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT encashed_days,balance_days FROM leave_balance WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3",[tenant.into(),employee.into(),f.leave_type.into()])).await.unwrap().unwrap();
    assert_eq!(
        row.try_get::<Decimal>("", "encashed_days").unwrap(),
        6.into()
    );
    assert_eq!(
        row.try_get::<Decimal>("", "balance_days").unwrap(),
        4.into()
    );
    let statement: serde_json::Value = f
        .loan
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT projection FROM fnf_statement WHERE tenant_id=$1 AND fnf_id=$2",
            [tenant.into(), review.fnf_id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "projection")
        .unwrap();
    assert_eq!(statement["controls"]["cash_minor"], 0);
    assert_eq!(statement["controls"]["gross_minor"], 1203333);
    assert_eq!(statement["controls"]["other_collected_minor"], 28333);
    assert_eq!(statement["controls"]["loan_outstanding_minor"], 725000);
    assert_eq!(statement["paymentStatus"], "NO_CASH_DUE");
    assert_eq!(statement["loanReconciliation"][0]["opening"], "19000.00");
    assert_eq!(
        statement["loanReconciliation"][0]["principalRecovered"],
        "11750.00"
    );
    assert_eq!(
        statement["loanReconciliation"][0]["interestRecovered"],
        "0.00"
    );
    assert_eq!(statement["loanReconciliation"][0]["closing"], "7250.00");
    assert!(
        !statement["loanReconciliation"][0]["postingIds"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let tx = f.loan.db.begin().await.unwrap();
    assert_eq!(
        kabipay_payables::remaining(&tx, tenant, employee, salary)
            .await
            .unwrap(),
        0,
        "issued FNF consumes pending salary exactly once"
    );
    tx.rollback().await.unwrap();
    for salary in additional_salaries {
        let tx = f.loan.db.begin().await.unwrap();
        assert_eq!(
            kabipay_payables::remaining(&tx, tenant, employee, salary)
                .await
                .unwrap(),
            0,
            "the closed-period original and later small salary each transfer exactly once"
        );
        tx.rollback().await.unwrap();
    }
    let tx = f.loan.db.begin().await.unwrap();
    assert_eq!(
        kabipay_payables::remaining(&tx, tenant, employee, correction)
            .await
            .unwrap(),
        0,
        "FNF collects the carried signed LWP source without charging the original difference twice"
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        f.count("employee_liability_payment").await,
        0,
        "a generated statement and source transfer cannot invent bank cash"
    );
    let tx = f.loan.db.begin().await.unwrap();
    let generated = kabipay_payables::find_generated(
        &tx,
        tenant,
        employee,
        kabipay_payables::GeneratedKind::Fnf,
        review.fnf_id,
    )
    .await
    .unwrap();
    let outstanding = kabipay_payables::remaining(&tx, tenant, employee, generated.id)
        .await
        .unwrap();
    assert_eq!(generated.amount_minor, 0);
    assert_eq!(outstanding, 0);
    tx.commit().await.unwrap();
    let receipt = PathBuf::from(std::env::var("KABIPAY_FINANCIAL_OWNED_FIXTURE").unwrap())
        .canonicalize()
        .unwrap();
    let receipt_bytes = std::fs::read(&receipt).unwrap();
    let record: serde_json::Value = serde_json::from_slice(&receipt_bytes).unwrap();
    let artifact = receipt
        .parent()
        .unwrap()
        .join(format!("issued-fnf-{}.json", review.fnf_id));
    let exported = json!({
        "kind":"owned-issued-fnf-artifact-v1",
        "sourceServiceReceipt":receipt,
        "sourceServiceReceiptSha256":format!("{:x}",Sha256::digest(&receipt_bytes)),
        "migrationReceiptSha256":record["migrationReceiptSha256"],
        "schema":record["schema"],
        "tenant":tenant,
        "statement":statement,
        "cash":{"liabilityId":generated.id,"issuedMinor":generated.amount_minor,"outstandingMinor":outstanding,"status":"NO_CASH_DUE"}
    });
    use std::io::Write;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&artifact)
        .unwrap();
    output
        .write_all(&serde_json::to_vec_pretty(&exported).unwrap())
        .unwrap();
    println!("sealed FNF statement artifact: {}", artifact.display());
}
