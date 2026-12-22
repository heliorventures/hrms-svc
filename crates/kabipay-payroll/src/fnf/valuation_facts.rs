//! Read actual Employee/Payroll/Leave facts before proposing or revalidating a valuation.
use super::policy;
use chrono::NaiveDate;
use kabipay_common::{
    KabiPayError, KabiPayResult, entitlements::Entitlements, finance_contract::ExitSubject,
};
use kabipay_payables::{Owner, PayableAuthority};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub employee_id: Uuid,
    pub employee_code: String,
    pub employee_name: String,
    pub separation_id: Uuid,
    pub separation_version: String,
    pub last_working_date: NaiveDate,
    pub resignation_date: Option<NaiveDate>,
    pub date_of_joining: Option<NaiveDate>,
    pub notice_period_days: Option<i32>,
    pub employee_version: chrono::DateTime<chrono::Utc>,
    pub policy: Value,
    pub salary: Option<Value>,
    pub monthly_minor: Option<i64>,
    pub leave: Option<kabipay_leave::services::encashment::Quote>,
}

pub async fn lock_subject(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    subject: &ExitSubject,
) -> KabiPayResult<(
    String,
    String,
    Option<i32>,
    chrono::DateTime<chrono::Utc>,
    Option<NaiveDate>,
    Option<NaiveDate>,
)> {
    actor.revalidate(tx).await?;
    let employee=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT employee_code,first_name,last_name,notice_period_days,date_of_joining,updated_at FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE",
        [actor.tenant().into(),subject.employee_id.into()])).await?.ok_or_else(||KabiPayError::Validation("FNF employee contract is unavailable".into()))?;
    let separation=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT employee_id,status,last_working_date,resignation_date,updated_at FROM separation WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
        [actor.tenant().into(),subject.separation_id.into()])).await?.ok_or_else(||KabiPayError::Validation("approved Employee separation is unavailable".into()))?;
    let employee_id: Uuid = separation.try_get("", "employee_id")?;
    let status: String = separation.try_get("", "status")?;
    let last: NaiveDate = separation.try_get("", "last_working_date")?;
    let resignation: Option<NaiveDate> = separation.try_get("", "resignation_date")?;
    let updated: chrono::DateTime<chrono::Utc> = separation.try_get("", "updated_at")?;
    let version = kabipay_loans::command_hash(&(
        actor.tenant(),
        subject.separation_id,
        employee_id,
        &status,
        last,
        resignation,
        updated,
    ))
    .map_err(super::coordination::financial_error)?;
    if status != "APPROVED"
        || employee_id != subject.employee_id
        || last != subject.last_working_date
        || version != subject.fingerprint
    {
        return Err(KabiPayError::Conflict("Employee separation changed; refresh the authoritative approved exit before financial review".into()));
    }
    Ok((
        employee.try_get("", "employee_code")?,
        format!(
            "{} {}",
            employee.try_get::<String>("", "first_name")?,
            employee.try_get::<String>("", "last_name")?
        )
        .trim()
        .into(),
        employee.try_get("", "notice_period_days")?,
        employee.try_get("", "updated_at")?,
        resignation,
        employee.try_get("", "date_of_joining")?,
    ))
}

#[allow(clippy::too_many_arguments)]
pub async fn load(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    subject: &ExitSubject,
    basis_date: NaiveDate,
    salary_payslip: Option<Uuid>,
    leave_type: Option<Uuid>,
    exclude: Option<&Owner>,
) -> KabiPayResult<(Facts, policy::Version)> {
    context.require_tenant(actor.tenant())?;
    context.require("PAYROLL")?;
    let (code, name, notice, employee_version, resignation, date_of_joining) =
        lock_subject(tx, actor, subject).await?;
    // Subject Employee/separation row locks must precede existing financial locks.
    crate::services::loan_recovery::lock(tx, actor.tenant()).await?;
    crate::services::payroll_fingerprint::lock_inputs(tx, actor.tenant()).await?;
    kabipay_payables::lock(tx, actor.tenant()).await?;
    let policy = policy::effective(tx, actor.tenant(), basis_date).await?;
    let (salary, monthly) = if let Some(payslip) = salary_payslip {
        let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT s.statement,p.id,c.year,c.month FROM payslip p JOIN payroll_cycle c ON c.tenant_id=p.tenant_id AND c.id=p.payroll_cycle_id AND c.status IN ('PROCESSED','LOCKED') JOIN payslip_statement s ON s.tenant_id=p.tenant_id AND s.payslip_id=p.id WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.id=$3",
            [actor.tenant().into(),subject.employee_id.into(),payslip.into()])).await?.ok_or_else(||KabiPayError::Validation("rate basis must reference this employee's finalized Payroll statement".into()))?;
        let statement: Value = row.try_get("", "statement")?;
        let basis = crate::services::payroll_rules::amount(
            statement["lwp_basis_amount"].as_str(),
            "frozen approved monthly salary basis",
        )?;
        if statement["lwp_basis_amount"].as_str().is_none() {
            return Err(KabiPayError::Validation("issued statement has no frozen monthly salary basis; a reviewed historical valuation is required".into()));
        }
        let monthly = kabipay_payables::minor(basis)?;
        let year: i32 = row.try_get("", "year")?;
        let month: i32 = row.try_get("", "month")?;
        let (start, _) = kabipay_tax::domain::tax_year::month_bounds(
            year,
            u32::try_from(month)
                .map_err(|_| KabiPayError::Validation("invalid issued salary period".into()))?,
        )?;
        if start > basis_date {
            return Err(KabiPayError::Validation(
                "future salary cannot supply an actual FNF valuation rate".into(),
            ));
        }
        (
            Some(
                serde_json::json!({"payslip_id":payslip,"year":year,"month":month,"statement":statement}),
            ),
            Some(monthly),
        )
    } else {
        (None, None)
    };
    let leave = if let Some(kind) = leave_type {
        if !policy.definition.encashable_leave_types.contains(&kind) {
            return Err(KabiPayError::Validation(
                "leave type is not eligible under the effective encashment policy".into(),
            ));
        }
        Some(
            kabipay_leave::services::encashment::quote(
                tx,
                actor,
                context,
                subject.employee_id,
                kind,
                basis_date,
                exclude,
            )
            .await?,
        )
    } else {
        None
    };
    Ok((
        Facts {
            employee_id: subject.employee_id,
            employee_code: code,
            employee_name: name,
            separation_id: subject.separation_id,
            separation_version: subject.fingerprint.clone(),
            last_working_date: subject.last_working_date,
            resignation_date: resignation,
            date_of_joining,
            notice_period_days: notice,
            employee_version,
            policy: serde_json::to_value(&policy)?,
            salary,
            monthly_minor: monthly,
            leave,
        },
        policy,
    ))
}
