//! Salary review observes committed source facts; temporary reservations are verified separately.
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use uuid::Uuid;

pub struct PayrollScope<'a> {
    pub cycle_id: Uuid,
    pub employee_ids: &'a [Uuid],
    pub period_end: chrono::NaiveDate,
    pub payment_date: chrono::NaiveDate,
}

/// Fence the sources that can affect this payroll; issued salary cash is an outcome.
pub async fn payroll<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    scope: &PayrollScope<'_>,
) -> KabiPayResult<String> {
    use chrono::Datelike;
    let employees = serde_json::to_value(scope.employee_ids)
        .map_err(|_| KabiPayError::Internal("payroll employee scope unavailable".into()))?;
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            include_str!("payroll_fingerprint.sql"),
            vec![
                tenant.into(),
                employees.into(),
                scope.period_end.into(),
                scope.payment_date.into(),
                scope.period_end.year().into(),
                (scope.period_end.month() as i32).into(),
            ],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Internal("payroll payable sources unavailable".into()))?;
    super::store::hash(
        &serde_json::json!({"version":"payroll-payables-v3", "cycle":scope.cycle_id,
        "period_end":scope.period_end,"payment_date":scope.payment_date,
        "sources":row.try_get::<serde_json::Value>("", "snapshot")?}),
    )
}

pub async fn fingerprint<C: ConnectionTrait>(db: &C, tenant: Uuid) -> KabiPayResult<String> {
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT jsonb_build_object('liabilities',COALESCE((SELECT jsonb_agg(to_jsonb(l) ORDER BY id) FROM employee_liability l WHERE tenant_id=$1),'[]'),'allocations',COALESCE((SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM employee_liability_allocation a WHERE tenant_id=$1 AND state IN ('TRANSFERRED','PAYMENT_HELD','SETTLED')),'[]'),'cash',COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM employee_liability_settlement s WHERE tenant_id=$1),'[]'),'claims',COALESCE((SELECT jsonb_agg(to_jsonb(e)-'updated_at'-'payment_status'-'paid_at'-'payment_reference' ORDER BY id) FROM expense e WHERE tenant_id=$1 AND status IN ('APPROVED','PARTIAL_APPROVED')),'[]'),'policy',COALESCE((SELECT jsonb_agg(to_jsonb(p) ORDER BY category_id,revision) FROM expense_tax_policy p WHERE tenant_id=$1),'[]'),'tax',COALESCE((SELECT jsonb_agg(to_jsonb(d) ORDER BY expense_id,revision) FROM expense_tax_decision d WHERE tenant_id=$1),'[]'),'prepayment',COALESCE((SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM employee_salary_prepayment p WHERE tenant_id=$1),'[]'),'liability_policy',COALESCE((SELECT jsonb_agg(to_jsonb(p) ORDER BY revision) FROM payroll_liability_policy p WHERE tenant_id=$1),'[]'),'adjustment',COALESCE((SELECT jsonb_agg(to_jsonb(a) ORDER BY id) FROM payroll_lwp_adjustment a WHERE tenant_id=$1),'[]')) AS snapshot",
        [tenant.into()])).await?.ok_or_else(||KabiPayError::Internal("payable source snapshot unavailable".into()))?;
    let corrections = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT COALESCE(jsonb_agg(to_jsonb(c) ORDER BY id),'[]') AS snapshot FROM employee_salary_prepayment_correction c WHERE tenant_id=$1",
        [tenant.into()])).await?.ok_or_else(||KabiPayError::Internal("prepayment correction snapshot unavailable".into()))?;
    super::store::hash(&(row.try_get::<serde_json::Value>("", "snapshot")?, corrections.try_get::<serde_json::Value>("", "snapshot")?))
}
