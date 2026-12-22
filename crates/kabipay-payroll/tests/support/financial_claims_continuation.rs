//! Continue only the read assertions after a retained successful native issuance.
use super::*;
use kabipay_db_entities::tenant::{
    d0012_payroll::{payslip, payslip_component},
    d0090_payroll_period_configuration::payslip_statement,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

#[tokio::test]
#[ignore = "requires the exact immutable issued-claims continuation receipt"]
async fn issued_claims_presentation_continues_read_only() {
    let f = Fixture::load().await;
    let source = PathBuf::from(std::env::var("KABIPAY_FINANCIAL_OWNED_FIXTURE").unwrap())
        .canonicalize()
        .unwrap();
    let path = PathBuf::from(std::env::var("KABIPAY_FINANCIAL_CLAIMS_CONTINUATION").unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(path.parent(), source.parent());
    assert_eq!(
        path.file_name().unwrap(),
        "claims-presentation-continuation.json"
    );
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        record["kind"],
        "owned-issued-claims-presentation-continuation-v1"
    );
    assert_eq!(record["readOnly"], true);
    assert_eq!(
        PathBuf::from(record["sourceServiceReceipt"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        source
    );
    assert_eq!(
        record["sourceServiceReceiptSha256"],
        format!("{:x}", Sha256::digest(std::fs::read(&source).unwrap()))
    );
    let current: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    let prior_path = PathBuf::from(record["issuedServiceReceipt"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(prior_path.parent(), source.parent());
    let prior_bytes = std::fs::read(&prior_path).unwrap();
    assert_eq!(
        record["issuedServiceReceiptSha256"],
        format!("{:x}", Sha256::digest(&prior_bytes))
    );
    let prior: serde_json::Value = serde_json::from_slice(&prior_bytes).unwrap();
    for key in [
        "kind",
        "sourceManifest",
        "domain",
        "database",
        "schema",
        "tenant",
        "tenantReceipts",
        "directory",
        "user",
        "manager",
        "checker",
        "employee",
        "workflow",
        "step",
        "leaveType",
        "role",
        "runtimeRole",
        "migrationReceiptSha256",
    ] {
        assert_eq!(
            prior[key], current[key],
            "issued fixture identity changed: {key}"
        );
    }
    for key in [
        "database",
        "schema",
        "tenant",
        "employee",
        "migrationReceiptSha256",
    ] {
        assert_eq!(record[key], current[key]);
    }
    let log_path = PathBuf::from(record["issuedRunLog"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        record["issuedRunLogSha256"],
        format!("{:x}", Sha256::digest(std::fs::read(log_path).unwrap()))
    );
    let id = |key: &str| Uuid::parse_str(record["issued"][key].as_str().unwrap()).unwrap();
    let tenant = f.loan.tenant;
    let employee = f.loan.employee;
    let tx = f.loan.db.begin().await.unwrap();
    tx.execute(Statement::from_string(
        DbBackend::Postgres,
        "SET TRANSACTION READ ONLY",
    ))
    .await
    .unwrap();
    let read_only: String = tx
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SHOW transaction_read_only",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "transaction_read_only")
        .unwrap();
    assert_eq!(read_only, "on");
    let slip = payslip::Entity::find_by_id(id("payslipId"))
        .filter(payslip::Column::TenantId.eq(tenant))
        .filter(payslip::Column::EmployeeId.eq(employee))
        .one(&tx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(slip.payroll_cycle_id, id("cycleId"));
    assert_eq!(slip.gross_salary, Decimal::from(10000));
    assert_eq!(slip.net_salary, Decimal::from(10000));
    assert_eq!(slip.total_deductions, Decimal::ZERO);
    assert_eq!(slip.tds_amount, Some(Decimal::ZERO));
    let statement = payslip_statement::Entity::find_by_id(slip.id)
        .filter(payslip_statement::Column::TenantId.eq(tenant))
        .one(&tx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(statement.statement, record["issued"]["statement"]);
    assert_eq!(statement.period_input_id, Some(id("periodInputId")));
    assert_eq!(
        statement.period_input_revision.map(i64::from),
        record["issued"]["periodInputRevision"].as_i64()
    );
    let lines = payslip_component::Entity::find()
        .filter(payslip_component::Column::TenantId.eq(tenant))
        .filter(payslip_component::Column::PayslipId.eq(slip.id))
        .all(&tx)
        .await
        .unwrap();
    let presentation =
        kabipay_payroll::services::payslip_presentation::load(&tx, tenant, &slip, &lines)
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
    let payables = &statement.statement["payables"];
    let claims: Vec<kabipay_payroll::services::payroll_liability_model::ReviewedClaim> =
        serde_json::from_value(payables["claims"].clone()).unwrap();
    assert_eq!(claims.len(), 2);
    assert_eq!(payables["reimbursement_minor"], 65000);
    assert_eq!(payables["taxable_reimbursement_minor"], 0);
    assert_eq!(payables["already_paid_minor"], 300000);
    assert_eq!(payables["prepayments"].as_array().unwrap().len(), 1);
    assert_eq!(
        presentation.statement.as_ref().unwrap().0["payables"]["claims"],
        payables["claims"]
    );
    let payable = kabipay_payables::find_generated(
        &tx,
        tenant,
        employee,
        kabipay_payables::GeneratedKind::Payroll,
        slip.id,
    )
    .await
    .unwrap();
    assert_eq!(payable.amount_minor, 1065000);
    assert_eq!(
        kabipay_payables::remaining(&tx, tenant, employee, payable.id)
            .await
            .unwrap(),
        765000
    );
    for claim in claims {
        assert_eq!(
            kabipay_payables::remaining(&tx, tenant, employee, claim.reservation.liability_id)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            kabipay_payables::available(&tx, tenant, employee, claim.reservation.liability_id)
                .await
                .unwrap(),
            0
        );
        let transfer = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT state,target_liability_id,amount_minor FROM employee_liability_allocation WHERE tenant_id=$1 AND id=$2 AND liability_id=$3",
            [tenant.into(), claim.reservation.id.into(), claim.reservation.liability_id.into()])).await.unwrap().unwrap();
        assert_eq!(
            transfer.try_get::<String>("", "state").unwrap(),
            "TRANSFERRED"
        );
        assert_eq!(
            transfer.try_get::<Uuid>("", "target_liability_id").unwrap(),
            payable.id
        );
        assert_eq!(
            transfer.try_get::<i64>("", "amount_minor").unwrap(),
            claim.reservation.amount_minor
        );
    }
    for (table, expected) in [
        ("payslip", 1_i64),
        ("employee_salary_prepayment_application", 1),
        ("employee_liability_payment", 1),
        ("loan_posting", 0),
    ] {
        let count: i64 = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                format!("SELECT count(*) AS n FROM {table} WHERE tenant_id=$1"),
                [tenant.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap();
        assert_eq!(count, expected, "issued history changed: {table}");
    }
    tx.rollback().await.unwrap();
}
