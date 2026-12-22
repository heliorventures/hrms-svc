//! Transactional accrual posting for clean balances. Legacy balances need review.
use chrono::{Datelike, NaiveDate, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::d0011_leave::{leave_balance, leave_policy, leave_type};
use rust_decimal::Decimal;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait,
    QueryFilter, QueryOrder, QuerySelect, Set, Statement, TransactionTrait,
};
use std::collections::HashMap;
use uuid::Uuid;

use super::leave_service::{lock_leave_balance, LeaveBalanceKey};
use super::probation_accrual::{releasable_months, MonthlyPeriod, ReleaseGate};

fn gate(
    classification: &str,
    provenance: &str,
    confirmation: Option<NaiveDate>,
    today: NaiveDate,
) -> KabiPayResult<ReleaseGate> {
    match (classification, provenance, confirmation) {
        ("NONE" | "LEGACY_EXEMPT", _, _) => Ok(ReleaseGate::NoProbation),
        ("REQUIRED", "HR_CONFIRMED", Some(date)) if date <= today => {
            Ok(ReleaseGate::Confirmed(date))
        }
        ("REQUIRED", _, _) => Ok(ReleaseGate::AwaitingConfirmation),
        _ => Err(KabiPayError::Validation(
            "probation classification requires HR review before leave provisioning".into(),
        )),
    }
}

fn correction_delta(source: &str, credited: Decimal, target: Decimal) -> Decimal {
    if source == "BASELINE" {
        Decimal::ZERO
    } else {
        target - credited
    }
}

fn reduction_is_safe(
    has_reduction: bool,
    used: Decimal,
    pending: Decimal,
    available_after: Decimal,
    entitled_after: Decimal,
) -> bool {
    !has_reduction
        || (used == Decimal::ZERO
            && pending == Decimal::ZERO
            && available_after >= Decimal::ZERO
            && entitled_after >= Decimal::ZERO)
}

fn carry_target(unused: Decimal, cap: Option<i32>) -> Decimal {
    let unused = super::day_quantity::floor_entitlement(unused);
    cap.map(|limit| unused.min(Decimal::from(limit.max(0))))
        .unwrap_or(unused)
}

fn carry_delta(target: Decimal, baseline: Decimal, previous_automated: Decimal) -> Decimal {
    (target - baseline).max(Decimal::ZERO) - previous_automated
}

fn eligible_periods(
    mode: &str,
    joining: NaiveDate,
    today: NaiveDate,
    year: i32,
    rate: Decimal,
    release: ReleaseGate,
) -> KabiPayResult<Vec<MonthlyPeriod>> {
    if matches!(release, ReleaseGate::AwaitingConfirmation) {
        return Ok(vec![]);
    }
    if mode == "ANNUAL" {
        if joining > today || joining.year() > year {
            return Ok(vec![]);
        }
        Ok(vec![MonthlyPeriod {
            start: NaiveDate::from_ymd_opt(year, 1, 1)
                .ok_or_else(|| KabiPayError::Validation("invalid year".into()))?,
            earned_days: rate,
        }])
    } else {
        Ok(releasable_months(joining, today, year, rate, release))
    }
}

/// Post one reviewed historical close. Inputs are immutable reviewed facts and
/// period evidence; later mutable source balances are never used as history.
async fn transfer_reviewed_carry(
    txn: &sea_orm::DatabaseTransaction, tenant: Uuid, employee: Uuid, joining: NaiveDate,
    leave_type: Uuid, year: i32, confirmation: NaiveDate, revision: i32,
) -> KabiPayResult<bool> {
    if joining.year() >= year { return Ok(false); }
    let source_year=year-1;
    let evidence=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT e.opening_carry,e.used,e.reserved,e.encashed,v.id AS policy_id,COALESCE(c.carry_enabled,v.carry_enabled) AS carry_enabled,CASE WHEN c.id IS NULL THEN v.max_carry_days ELSE c.max_carry_days END AS max_carry_days,COALESCE(c.expiry_mode,v.expiry_mode) AS expiry_mode FROM leave_accrual_year_close_evidence e JOIN leave_policy_effective_version v ON v.tenant_id=e.tenant_id AND v.id=e.policy_version_id AND v.leave_type_id=e.leave_type_id LEFT JOIN leave_policy_history_correction c ON c.tenant_id=e.tenant_id AND c.id=e.corrected_policy_id WHERE e.tenant_id=$1 AND e.employee_id=$2 AND e.leave_type_id=$3 AND e.earning_year=$4 ORDER BY e.revision DESC LIMIT 1",[tenant.into(),employee.into(),leave_type.into(),source_year.into()])).await?
        .ok_or_else(||KabiPayError::Validation(format!("employee {employee}: year-end obligations require review")))?;
    let snapshot: Uuid=evidence.try_get("","policy_id")?;
    let latest=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM leave_policy_effective_version WHERE tenant_id=$1 AND leave_type_id=$2 AND effective_from<=make_date($3,12,31) ORDER BY effective_from DESC LIMIT 1",[tenant.into(),leave_type.into(),source_year.into()])).await?;
    if latest.map(|r|r.try_get::<Uuid>("","id")).transpose()? != Some(snapshot) {
        return Err(KabiPayError::Validation("year-end policy evidence requires review".into()));
    }
    let opening: Decimal=evidence.try_get("","opening_carry")?;
    if source_year>joining.year() {
        let prior=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT carried FROM probation_release_reconciliation WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND earning_year=$4 AND confirmation_revision=$5 ORDER BY revision DESC LIMIT 1",[tenant.into(),employee.into(),leave_type.into(),(source_year-1).into(),revision.into()])).await?;
        if prior.map(|r|r.try_get::<Decimal>("","carried")).transpose()? != Some(opening) {
            return Err(KabiPayError::Validation("reviewed opening carry does not match the previous close".into()));
        }
    }
    let end=NaiveDate::from_ymd_opt(source_year,12,31).ok_or_else(||KabiPayError::Validation("invalid carry year".into()))?;
    let expected=super::policy_history::load_employee_periods(txn,tenant,employee,leave_type,joining,end,source_year).await?;
    let mut earned=Decimal::ZERO;
    for period in expected {
        let row=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT p.source,p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited,e.policy_version_id FROM leave_accrual_period p JOIN leave_accrual_period_policy_evidence e ON e.tenant_id=p.tenant_id AND e.employee_id=p.employee_id AND e.leave_type_id=p.leave_type_id AND e.period_start=p.period_start WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start=$4",[tenant.into(),employee.into(),leave_type.into(),period.start.into()])).await?.ok_or_else(||KabiPayError::Validation("historical periods require policy attribution".into()))?;
        let version: Uuid=row.try_get("","policy_version_id")?;
        let credited: Decimal=row.try_get("","credited")?;
        let source: String=row.try_get("","source")?;
        if version!=period.policy_version_id || (source=="POSTED" && credited!=period.earned) {
            return Err(KabiPayError::Validation("historical period credit requires review".into()));
        }
        earned+=credited;
    }
    let used: Decimal=evidence.try_get::<Decimal>("","used")?+evidence.try_get::<Decimal>("","encashed")?;
    let reserved: Decimal=evidence.try_get("","reserved")?;
    let expiry: String=evidence.try_get("","expiry_mode")?;
    let mode=match expiry.as_str() { "STANDARD"=>super::policy_history::ExpiryMode::Standard, "CONFIRMATION_DELAYED"=>super::policy_history::ExpiryMode::ConfirmationDelayed, _=>return Err(KabiPayError::Validation("invalid historical expiry mode".into())) };
    let close=super::policy_history::reconcile_year(earned,opening,used,reserved,Decimal::ZERO,evidence.try_get("","carry_enabled")?,evidence.try_get("","max_carry_days")?,mode,confirmation,source_year)?;
    let destination=lock_leave_balance(txn,LeaveBalanceKey{tenant_id:tenant,employee_id:employee,leave_type_id:leave_type,year}).await?.ok_or_else(||KabiPayError::Validation("destination balance requires review".into()))?;
    let baseline=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT baseline_prior_carry FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4",[tenant.into(),employee.into(),leave_type.into(),year.into()])).await?.ok_or_else(||KabiPayError::Validation("destination opening requires review".into()))?.try_get::<Decimal>("","baseline_prior_carry")?;
    let previous=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT automated_days FROM leave_carry_transfer WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND source_year=$4",[tenant.into(),employee.into(),leave_type.into(),source_year.into()])).await?.map(|r|r.try_get::<Decimal>("","automated_days")).transpose()?.unwrap_or(Decimal::ZERO);
    if baseline>close.carried { return Err(KabiPayError::Validation("reviewed opening exceeds historical carry".into())); }
    let automated=close.carried-baseline;
    let delta=automated-previous;
    if !reduction_is_safe(delta<Decimal::ZERO,destination.used_days,destination.pending_days+destination.encashed_days,destination.balance_days+delta,destination.carried_forward_days+delta) {
        return Err(KabiPayError::Validation("carried credit may be consumed and needs review".into()));
    }
    if delta!=Decimal::ZERO {
        let mut update:leave_balance::ActiveModel=destination.clone().into();
        update.carried_forward_days=Set(destination.carried_forward_days+delta);
        update.balance_days=Set(destination.balance_days+delta);
        update.updated_at=Set(Utc::now());
        update.update(txn).await?;
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_carry_transfer(tenant_id,employee_id,leave_type_id,source_year,automated_days) VALUES($1,$2,$3,$4,$5) ON CONFLICT(tenant_id,employee_id,leave_type_id,source_year) DO UPDATE SET automated_days=EXCLUDED.automated_days,updated_at=NOW()",[tenant.into(),employee.into(),leave_type.into(),source_year.into(),automated.into()])).await?;
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_carry_transfer_event(id,tenant_id,employee_id,leave_type_id,source_year,delta,target_days,baseline_days) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",[Uuid::new_v4().into(),tenant.into(),employee.into(),leave_type.into(),source_year.into(),delta.into(),close.carried.into(),baseline.into()])).await?;
    }
    let case=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT c.id FROM probation_case_revision c JOIN employee e ON e.tenant_id=c.tenant_id AND e.id=c.employee_id WHERE c.tenant_id=$1 AND c.employee_id=$2 AND c.state='CONFIRMED' AND c.confirmation_date=$3 AND e.probation_revision=$4 ORDER BY c.revision DESC LIMIT 1",[tenant.into(),employee.into(),confirmation.into(),revision.into()])).await?.ok_or_else(||KabiPayError::Validation("confirmation case needs review".into()))?.try_get::<Uuid>("","id")?;
    let existing=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT earned,expired,carried,released FROM probation_release_reconciliation WHERE tenant_id=$1 AND case_revision_id=$2 AND leave_type_id=$3 AND earning_year=$4 ORDER BY revision DESC LIMIT 1",[tenant.into(),case.into(),leave_type.into(),source_year.into()])).await?;
    if let Some(row)=existing {
        if row.try_get::<Decimal>("","earned")?!=earned || row.try_get::<Decimal>("","expired")?!=close.expired || row.try_get::<Decimal>("","carried")?!=close.carried || row.try_get::<Decimal>("","released")?!=automated { return Err(KabiPayError::Validation("historical close changed and requires forward correction".into())); }
    } else {
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO probation_release_reconciliation(id,tenant_id,employee_id,case_revision_id,leave_type_id,earning_year,confirmation_revision,revision,earned,expired,carried,released,expiry_mode,as_of) VALUES($1,$2,$3,$4,$5,$6,$7,1,$8,$9,$10,$11,$12,$13)",[Uuid::new_v4().into(),tenant.into(),employee.into(),case.into(),leave_type.into(),source_year.into(),revision.into(),earned.into(),close.expired.into(),close.carried.into(),automated.into(),expiry.into(),end.into()])).await?;
    }
    Ok(delta!=Decimal::ZERO)
}

async fn record_open_year_release(
    txn: &sea_orm::DatabaseTransaction, tenant: Uuid, employee: Uuid, leave_type: Uuid,
    year: i32, today: NaiveDate, confirmation: NaiveDate, revision: i32,
) -> KabiPayResult<()> {
    let case=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM probation_case_revision WHERE tenant_id=$1 AND employee_id=$2 AND state='CONFIRMED' AND confirmation_date=$3 ORDER BY revision DESC LIMIT 1",[tenant.into(),employee.into(),confirmation.into()])).await?.ok_or_else(||KabiPayError::Validation("confirmation case needs review".into()))?.try_get::<Uuid>("","id")?;
    let pending=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT 1 AS present FROM probation_outcome_event WHERE tenant_id=$1 AND employee_id=$2 AND case_revision_id=$3 AND confirmation_revision=$4 AND release_status='PENDING'",[tenant.into(),employee.into(),case.into(),revision.into()])).await?.is_some();
    if !pending { return Ok(()); }
    let row=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT COALESCE(SUM(p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0)),0) AS earned,COALESCE(SUM(CASE WHEN p.source='POSTED' THEN p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) ELSE 0 END),0) AS released FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start>=make_date($4,1,1) AND p.period_start<make_date($4+1,1,1)",[tenant.into(),employee.into(),leave_type.into(),year.into()])).await?.ok_or_else(||KabiPayError::Internal("missing release totals".into()))?;
    let earned:Decimal=row.try_get("","earned")?;
    let released:Decimal=row.try_get("","released")?;
    let policy=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT expiry_mode FROM leave_policy_effective_version WHERE tenant_id=$1 AND leave_type_id=$2 AND effective_from<=$3 ORDER BY effective_from DESC LIMIT 1",[tenant.into(),leave_type.into(),today.into()])).await?.ok_or_else(||KabiPayError::Validation("current policy history requires review".into()))?;
    let expiry:String=policy.try_get("","expiry_mode")?;
    let existing=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT earned,released FROM probation_release_reconciliation WHERE tenant_id=$1 AND case_revision_id=$2 AND leave_type_id=$3 AND earning_year=$4 ORDER BY revision DESC LIMIT 1",[tenant.into(),case.into(),leave_type.into(),year.into()])).await?;
    if let Some(row)=existing {
        if row.try_get::<Decimal>("","earned")?!=earned || row.try_get::<Decimal>("","released")?!=released { return Err(KabiPayError::Validation("open-year release changed and requires forward correction".into())); }
    } else {
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO probation_release_reconciliation(id,tenant_id,employee_id,case_revision_id,leave_type_id,earning_year,confirmation_revision,revision,earned,expired,carried,released,expiry_mode,as_of) VALUES($1,$2,$3,$4,$5,$6,$7,1,$8,0,0,$9,$10,$11)",[Uuid::new_v4().into(),tenant.into(),employee.into(),case.into(),leave_type.into(),year.into(),revision.into(),earned.into(),released.into(),expiry.into(),today.into()])).await?;
    }
    Ok(())
}

async fn transfer_prior_carry(
    txn: &sea_orm::DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    joining: NaiveDate,
    policy: &leave_policy::Model,
    year: i32,
    today: NaiveDate,
) -> KabiPayResult<bool> {
    if joining.year() >= year {
        return Ok(false);
    }
    let kind = leave_type::Entity::find_by_id(policy.leave_type_id)
        .filter(leave_type::Column::TenantId.eq(tenant))
        .filter(leave_type::Column::IsDeleted.eq(false))
        .one(txn)
        .await?
        .ok_or_else(|| KabiPayError::Validation("leave type requires review".into()))?;
    if !kind.carry_forward {
        return Ok(false);
    }
    if year != today.year() {
        return Err(KabiPayError::Validation(format!(
            "employee {employee}: intermediate-year carry requires reviewed historical policy and closing evidence"
        )));
    }
    let source_year = year - 1;
    let source_key = LeaveBalanceKey {
        tenant_id: tenant,
        employee_id: employee,
        leave_type_id: policy.leave_type_id,
        year: source_year,
    };
    let source = lock_leave_balance(txn, source_key).await?;
    let source_enrollment = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT policy_id,policy_updated_at,mode,rate,joining_date FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4", [tenant.into(),employee.into(),policy.leave_type_id.into(),source_year.into()])).await?;
    if source.is_none() && source_enrollment.is_none() {
        let end = NaiveDate::from_ymd_opt(source_year, 12, 31)
            .ok_or_else(|| KabiPayError::Validation("invalid carry source year".into()))?;
        let earns = if policy.annual_entitlement.is_some() {
            joining <= end
        } else {
            !releasable_months(
                joining,
                end,
                source_year,
                Decimal::ONE,
                ReleaseGate::NoProbation,
            )
            .is_empty()
        };
        if !earns {
            return Ok(false);
        }
    }
    let source = source.ok_or_else(|| {
        KabiPayError::Validation(format!(
            "employee {employee}: prior year balance needs review before carry"
        ))
    })?;
    let source_enrollment = source_enrollment.ok_or_else(|| {
        KabiPayError::Validation(format!(
            "employee {employee}: prior year policy needs review before carry"
        ))
    })?;
    let old_policy: Uuid = source_enrollment.try_get("", "policy_id")?;
    let old_updated: chrono::DateTime<Utc> = source_enrollment.try_get("", "policy_updated_at")?;
    let old_joining: NaiveDate = source_enrollment.try_get("", "joining_date")?;
    if old_policy != policy.id || old_updated != policy.updated_at || old_joining != joining {
        return Err(KabiPayError::Validation(format!(
            "employee {employee}: prior year policy or joining date needs review before carry"
        )));
    }
    let source_mode: String = source_enrollment.try_get("", "mode")?;
    let source_rate: Decimal = source_enrollment.try_get("", "rate")?;
    let end = NaiveDate::from_ymd_opt(source_year, 12, 31)
        .ok_or_else(|| KabiPayError::Validation("invalid carry source year".into()))?;
    let periods = eligible_periods(
        &source_mode,
        joining,
        end,
        source_year,
        source_rate,
        ReleaseGate::NoProbation,
    )?;
    for entitlement in periods {
        let period = entitlement.start;
        let row = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT p.source,p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start=$4", [tenant.into(),employee.into(),policy.leave_type_id.into(),period.into()])).await?.ok_or_else(|| KabiPayError::Validation(format!("employee {employee}: finish prior year accrual before carry")))?;
        let source: String = row.try_get("", "source")?;
        let credited: Decimal = row.try_get("", "credited")?;
        if source == "POSTED" && credited != entitlement.earned_days {
            return Err(KabiPayError::Validation(format!(
                "employee {employee}: prior year credits need review before carry"
            )));
        }
    }
    let destination_key = LeaveBalanceKey {
        tenant_id: tenant,
        employee_id: employee,
        leave_type_id: policy.leave_type_id,
        year,
    };
    let destination = lock_leave_balance(txn, destination_key)
        .await?
        .ok_or_else(|| KabiPayError::Validation("current-year balance is missing".into()))?;
    let enrollment = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT baseline_prior_carry FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4", [tenant.into(),employee.into(),policy.leave_type_id.into(),year.into()])).await?.ok_or_else(|| KabiPayError::Validation("current-year opening requires review".into()))?;
    let baseline: Decimal = enrollment.try_get("", "baseline_prior_carry")?;
    let previous = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT automated_days FROM leave_carry_transfer WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND source_year=$4", [tenant.into(),employee.into(),policy.leave_type_id.into(),source_year.into()])).await?.map(|row|row.try_get::<Decimal>("","automated_days")).transpose()?.unwrap_or(Decimal::ZERO);
    super::day_quantity::require_nonnegative_half_day(
        baseline,
        "Reviewed prior-year carry attribution",
    )?;
    super::day_quantity::require_nonnegative_half_day(
        previous,
        "Previously posted automated carry",
    )?;
    let target = carry_target(source.balance_days, kind.max_carry_forward_days);
    let automated = (target - baseline).max(Decimal::ZERO);
    let delta = carry_delta(target, baseline, previous);
    if delta == Decimal::ZERO {
        return Ok(false);
    }
    if !reduction_is_safe(
        delta < Decimal::ZERO,
        destination.used_days,
        destination.pending_days + destination.encashed_days,
        destination.balance_days + delta,
        destination.carried_forward_days + delta,
    ) {
        return Err(KabiPayError::Validation(format!(
            "employee {employee}: carried credit may be consumed and needs review"
        )));
    }
    let mut update: leave_balance::ActiveModel = destination.clone().into();
    update.carried_forward_days = Set(destination.carried_forward_days + delta);
    update.balance_days = Set(destination.balance_days + delta);
    update.updated_at = Set(Utc::now());
    update.update(txn).await?;
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_carry_transfer (tenant_id,employee_id,leave_type_id,source_year,automated_days) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (tenant_id,employee_id,leave_type_id,source_year) DO UPDATE SET automated_days=EXCLUDED.automated_days,updated_at=NOW()", [tenant.into(),employee.into(),policy.leave_type_id.into(),source_year.into(),automated.into()])).await?;
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_carry_transfer_event (id,tenant_id,employee_id,leave_type_id,source_year,delta,target_days,baseline_days) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)", [Uuid::new_v4().into(),tenant.into(),employee.into(),policy.leave_type_id.into(),source_year.into(),delta.into(),target.into(),baseline.into()])).await?;
    Ok(true)
}

#[derive(Debug)]
pub struct AccrualOutcome {
    pub employee_id: Uuid,
    pub balances_updated: u32,
    pub review: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AccrualCursor {
    pub year: i32,
    pub after: Option<Uuid>,
}

#[derive(Debug)]
pub struct HistoryBatch {
    pub year: Option<i32>,
    pub outcomes: Vec<AccrualOutcome>,
    pub next: Option<AccrualCursor>,
}

#[derive(Debug)]
pub struct ScheduledAccrualBatch {
    pub year: Option<i32>,
    pub scanned: usize,
    pub balances_updated: u32,
    pub review_count: usize,
    pub continuation: Option<Uuid>,
}

/// Commit a short-lived claim before processing. Employee transactions need no
/// other connection held, and a fenced update prevents expired workers from
/// advancing the cursor after their idempotent work finishes.
pub async fn run_scheduled_batch(
    db: &DatabaseConnection,
    tenant: Uuid,
    today: NaiveDate,
    continuation: Option<Uuid>,
    limit: u64,
) -> KabiPayResult<ScheduledAccrualBatch> {
    let txn = db.begin().await?;
    let acquired = txn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0)) AS acquired",
            [format!("leave-accrual-scheduler:{tenant}").into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Internal("missing scheduler lock result".into()))?
        .try_get::<bool>("", "acquired")?;
    if !acquired {
        return Err(KabiPayError::Conflict(
            "leave accrual scheduler is already running for this company".into(),
        ));
    }
    if continuation.is_none() {
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO leave_accrual_scheduler_cursor (tenant_id,token) VALUES ($1,$2) ON CONFLICT (tenant_id) DO UPDATE SET token=CASE WHEN leave_accrual_scheduler_cursor.completed THEN EXCLUDED.token ELSE leave_accrual_scheduler_cursor.token END,year=CASE WHEN leave_accrual_scheduler_cursor.completed THEN NULL ELSE leave_accrual_scheduler_cursor.year END,after_employee_id=CASE WHEN leave_accrual_scheduler_cursor.completed THEN NULL ELSE leave_accrual_scheduler_cursor.after_employee_id END,completed=FALSE,updated_at=NOW()", [tenant.into(),Uuid::new_v4().into()])).await?;
    }
    let row = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT token,year,after_employee_id,completed,claim_generation,COALESCE(claim_expires_at>NOW(),FALSE) AS claim_active FROM leave_accrual_scheduler_cursor WHERE tenant_id=$1 FOR UPDATE", [tenant.into()])).await?.ok_or_else(|| KabiPayError::Conflict("accrual scheduler continuation expired".into()))?;
    let token: Uuid = row.try_get("", "token")?;
    if continuation.is_some_and(|value| value != token) {
        return Err(KabiPayError::Conflict(
            "stale accrual scheduler continuation".into(),
        ));
    }
    if row.try_get::<bool>("", "completed")? {
        txn.commit().await?;
        return Ok(ScheduledAccrualBatch {
            year: None,
            scanned: 0,
            balances_updated: 0,
            review_count: 0,
            continuation: None,
        });
    }
    if row.try_get::<bool>("", "claim_active")? {
        return Err(KabiPayError::Conflict(
            "leave accrual scheduler is already running for this company".into(),
        ));
    }
    let year: Option<i32> = row.try_get("", "year")?;
    let after: Option<Uuid> = row.try_get("", "after_employee_id")?;
    let generation: i64 = row
        .try_get::<i64>("", "claim_generation")?
        .checked_add(1)
        .ok_or_else(|| {
            KabiPayError::Validation("accrual scheduler claim generation exhausted".into())
        })?;
    let claim = Uuid::new_v4();
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE leave_accrual_scheduler_cursor SET claim_token=$2,claim_generation=$3,claim_expires_at=NOW()+INTERVAL '15 minutes',updated_at=NOW() WHERE tenant_id=$1", [tenant.into(),claim.into(),generation.into()])).await?;
    txn.commit().await?;
    let cursor = year.map(|year| AccrualCursor { year, after });
    let batch = match run_history_batch(db, tenant, today, cursor, limit.min(10)).await {
        Ok(batch) => batch,
        Err(error) => {
            // If cleanup fails the lease still expires; a newer claim is never cleared.
            let _ = db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                "UPDATE leave_accrual_scheduler_cursor SET claim_token=NULL,claim_expires_at=NULL,updated_at=NOW() WHERE tenant_id=$1 AND token=$2 AND claim_token=$3 AND claim_generation=$4", [tenant.into(),token.into(),claim.into(),generation.into()])).await;
            return Err(error);
        }
    };
    let scanned = batch.outcomes.len();
    let balances_updated = batch
        .outcomes
        .iter()
        .map(|item| item.balances_updated)
        .sum();
    let review_count = batch
        .outcomes
        .iter()
        .filter(|item| item.review.is_some())
        .count();
    let next_year = batch.next.as_ref().map(|next| next.year);
    let next_after = batch.next.as_ref().and_then(|next| next.after);
    let completed = batch.next.is_none();
    let advanced = db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE leave_accrual_scheduler_cursor SET year=$5,after_employee_id=$6,completed=$7,claim_token=NULL,claim_expires_at=NULL,updated_at=NOW() WHERE tenant_id=$1 AND token=$2 AND claim_token=$3 AND claim_generation=$4 AND claim_expires_at>NOW()", [tenant.into(),token.into(),claim.into(),generation.into(),next_year.into(),next_after.into(),completed.into()])).await?;
    if advanced.rows_affected() != 1 {
        return Err(KabiPayError::Conflict(
            "accrual scheduler claim expired; retry the page".into(),
        ));
    }
    let next = if completed { None } else { Some(token) };
    Ok(ScheduledAccrualBatch {
        year: batch.year,
        scanned,
        balances_updated,
        review_count,
        continuation: next,
    })
}

/// Process at most one bounded year/page in ascending order. The dispatcher
/// must persist `next` and restart with None only after a completed cycle.
pub async fn run_history_batch(
    db: &DatabaseConnection,
    tenant: Uuid,
    today: NaiveDate,
    cursor: Option<AccrualCursor>,
    limit: u64,
) -> KabiPayResult<HistoryBatch> {
    let earliest = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT MIN(EXTRACT(YEAR FROM date_of_joining))::int AS year FROM employee WHERE tenant_id=$1 AND NOT is_deleted AND status IN ('ACTIVE','PROBATION','ON_LEAVE')", [tenant.into()])).await?.ok_or_else(|| KabiPayError::Internal("missing accrual year result".into()))?.try_get::<Option<i32>>("","year")?;
    let Some(first_year) = earliest
        .filter(|year| *year <= today.year())
        .map(|year| year.max(1900))
    else {
        return Ok(HistoryBatch {
            year: None,
            outcomes: vec![],
            next: None,
        });
    };
    let mut cursor = cursor.unwrap_or(AccrualCursor {
        year: first_year,
        after: None,
    });
    if cursor.year < first_year {
        cursor = AccrualCursor {
            year: first_year,
            after: None,
        };
    }
    if cursor.year > today.year() {
        return Err(KabiPayError::Validation(
            "accrual scheduler cursor year is outside the tenant range".into(),
        ));
    }
    let page_size = limit.clamp(1, 200);
    let outcomes = run_batch(db, tenant, cursor.year, today, cursor.after, page_size).await?;
    let next = if outcomes.len() == page_size as usize {
        outcomes.last().map(|last| AccrualCursor {
            year: cursor.year,
            after: Some(last.employee_id),
        })
    } else if cursor.year < today.year() {
        Some(AccrualCursor {
            year: cursor.year + 1,
            after: None,
        })
    } else {
        None
    };
    Ok(HistoryBatch {
        year: Some(cursor.year),
        outcomes,
        next,
    })
}

/// A read-only snapshot for an HR review. Expected difference is theoretical:
/// an unmanaged balance may already include any part of the entitlement.
pub async fn preview(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    leave_type: Uuid,
    year: i32,
    today: NaiveDate,
) -> KabiPayResult<serde_json::Value> {
    if !(1900..=today.year()).contains(&year) {
        return Err(KabiPayError::Validation(
            "review year must be between 1900 and the current tenant year".into(),
        ));
    }
    let emp = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT date_of_joining,probation_classification,confirmation_provenance,confirmation_date,probation_revision FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted", [tenant.into(),employee.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity: "employee", id: employee.to_string() })?;
    let joining: NaiveDate = emp.try_get("", "date_of_joining")?;
    let classification: String = emp.try_get("", "probation_classification")?;
    let provenance: String = emp.try_get("", "confirmation_provenance")?;
    let confirmation: Option<NaiveDate> = emp.try_get("", "confirmation_date")?;
    let revision: i32 = emp.try_get("", "probation_revision")?;
    let policies = leave_policy::Entity::find()
        .filter(leave_policy::Column::TenantId.eq(tenant))
        .filter(leave_policy::Column::LeaveTypeId.eq(leave_type))
        .all(db)
        .await?;
    if policies.len() != 1 {
        return Err(KabiPayError::Validation(
            "exactly one leave policy is required for review".into(),
        ));
    }
    let policy = &policies[0];
    if policy.applicable_to.as_deref().is_some_and(|v| {
        !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("ALL") && v.trim() != "*"
    }) {
        return Err(KabiPayError::Validation(
            "policy applicability requires review".into(),
        ));
    }
    let (mode, rate) = if let Some(annual) = policy.annual_entitlement {
        ("ANNUAL", Decimal::from(annual))
    } else if policy
        .accrual_frequency
        .as_deref()
        .is_some_and(|f| f.trim().eq_ignore_ascii_case("MONTHLY"))
    {
        ("MONTHLY", policy.accrual_days.unwrap_or(Decimal::ZERO))
    } else {
        return Err(KabiPayError::Validation(
            "policy has no supported accrual".into(),
        ));
    };
    let end = if year < today.year() {
        NaiveDate::from_ymd_opt(year, 12, 31)
    } else if year == today.year() {
        Some(today)
    } else {
        None
    }
    .ok_or_else(|| KabiPayError::Validation("future or invalid year".into()))?;
    let theoretical: Decimal =
        eligible_periods(mode, joining, end, year, rate, ReleaseGate::NoProbation)?
            .into_iter()
            .map(|period| period.earned_days)
            .sum();
    let balance = leave_balance::Entity::find()
        .filter(leave_balance::Column::TenantId.eq(tenant))
        .filter(leave_balance::Column::EmployeeId.eq(employee))
        .filter(leave_balance::Column::LeaveTypeId.eq(leave_type))
        .filter(leave_balance::Column::Year.eq(year))
        .one(db)
        .await?;
    let tracked = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT COALESCE((SELECT SUM(days) FROM leave_accrual_period WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start >= make_date($4,1,1) AND period_start < make_date($4+1,1,1)),0)+COALESCE((SELECT SUM(delta) FROM leave_accrual_adjustment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start >= make_date($4,1,1) AND period_start < make_date($4+1,1,1)),0) AS days", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?
        .ok_or_else(|| KabiPayError::Internal("missing accrual total".into()))?.try_get::<Decimal>("", "days")?;
    let history = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT 1 AS present WHERE EXISTS (SELECT 1 FROM leave_import_history WHERE tenant_id=$1 AND employee_id=$2 AND year=$4) OR EXISTS (SELECT 1 FROM leave_accrual_log WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3)", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?.is_some();
    let review = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT status,reason,probation_revision,observed_fingerprint,observed_at FROM leave_accrual_review WHERE tenant_id=$1 AND employee_id=$2 AND year=$3", [tenant.into(),employee.into(),year.into()])).await?;
    let review = review.map(|row| -> KabiPayResult<_> { Ok(serde_json::json!({ "status":row.try_get::<String>("","status")?, "reason":row.try_get::<Option<String>>("","reason")?, "probationRevision":row.try_get::<Option<i32>>("","probation_revision")?, "fingerprint":row.try_get::<Option<String>>("","observed_fingerprint")?, "observedAt":row.try_get::<chrono::DateTime<Utc>>("","observed_at")? })) }).transpose()?;
    let enrollment = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT mode,baseline_actor FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?;
    let opening_review_required = classification == "LEGACY_EXEMPT"
        && enrollment
            .as_ref()
            .map(|row| row.try_get::<Option<Uuid>>("", "baseline_actor"))
            .transpose()?
            .flatten()
            .is_none();
    let enrolled_mode = enrollment
        .map(|row| row.try_get::<String>("", "mode"))
        .transpose()?;
    let gate = gate(&classification, &provenance, confirmation, today)
        .ok()
        .filter(|_| !confirmation.is_some_and(|d| d < joining) && !opening_review_required);
    let eligible: HashMap<NaiveDate, Decimal> = match gate {
        Some(release) => eligible_periods(mode, joining, today, year, rate, release)?
            .into_iter()
            .map(|period| (period.start, period.earned_days))
            .collect(),
        None => HashMap::new(),
    };
    let period_rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT p.period_start,p.source,p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start >= make_date($4,1,1) AND p.period_start < make_date($4+1,1,1) ORDER BY p.period_start", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?;
    let mut corrections = Vec::new();
    for row in period_rows {
        let period: NaiveDate = row.try_get("", "period_start")?;
        let source: String = row.try_get("", "source")?;
        let credited: Decimal = row.try_get("", "credited")?;
        let target = credited
            + correction_delta(
                &source,
                credited,
                eligible.get(&period).copied().unwrap_or(Decimal::ZERO),
            );
        corrections.push(serde_json::json!({"period":period,"source":source,"credited":credited.to_string(),"target":target.to_string(),"delta":(target-credited).to_string()}));
    }
    let kind = leave_type::Entity::find_by_id(leave_type)
        .filter(leave_type::Column::TenantId.eq(tenant))
        .filter(leave_type::Column::IsDeleted.eq(false))
        .one(db)
        .await?
        .ok_or_else(|| KabiPayError::NotFound {
            entity: "leave_type",
            id: leave_type.to_string(),
        })?;
    if !kind.is_paid || kind.code.eq_ignore_ascii_case("COMP_OFF") {
        return Err(KabiPayError::Validation(
            "opening review applies only to accrued paid leave".into(),
        ));
    }
    let prior = leave_balance::Entity::find()
        .filter(leave_balance::Column::TenantId.eq(tenant))
        .filter(leave_balance::Column::EmployeeId.eq(employee))
        .filter(leave_balance::Column::LeaveTypeId.eq(leave_type))
        .filter(leave_balance::Column::Year.eq(year - 1))
        .one(db)
        .await?;
    let carry = serde_json::json!({"enabled":kind.carry_forward,"cap":kind.max_carry_forward_days,"priorAvailable":prior.as_ref().map(|row|row.balance_days.to_string()),"potential":prior.as_ref().map(|row|if kind.carry_forward {carry_target(row.balance_days,kind.max_carry_forward_days).to_string()} else {Decimal::ZERO.to_string()})});
    let quantity_transition =
        super::day_transition_store::preview(db, tenant, balance.as_ref()).await?;
    Ok(
        serde_json::json!({ "employeeId":employee, "leaveTypeId":leave_type, "year":year, "joiningDate":joining, "classification":classification, "provenance":provenance, "confirmationDate":confirmation, "probationRevision":revision, "policyId":policy.id, "policyUpdatedAt":policy.updated_at, "mode":mode, "rate":rate.to_string(), "theoreticalEarned":theoretical.to_string(), "trackedPeriods":tracked.to_string(), "theoreticalDifference":(theoretical-tracked).to_string(), "priorHistory":history, "review":review, "carry":carry, "quantityTransition":quantity_transition, "enrolledMode":enrolled_mode, "openingReviewRequired":opening_review_required, "correctionEligible":gate.is_some(), "corrections":corrections, "balance": balance.map(|b| serde_json::json!({"entitled":b.entitled_days.to_string(),"used":b.used_days.to_string(),"pending":b.pending_days.to_string(),"carried":b.carried_forward_days.to_string(),"available":b.balance_days.to_string()})) }),
    )
}

/// Records HR's reviewed opening state without changing any balance component.
/// Periods through the reviewed cutoff are marked as already represented.
pub async fn enroll_reviewed_baseline(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    employee: Uuid,
    leave_type: Uuid,
    year: i32,
    today: NaiveDate,
    through: Option<NaiveDate>,
    prior_carry: Decimal,
    reason: &str,
    reviewed: &serde_json::Value,
) -> KabiPayResult<()> {
    if !(1900..=today.year()).contains(&year)
        || prior_carry < Decimal::ZERO
        || reason.trim().is_empty()
        || reason.chars().count() > 500
    {
        return Err(KabiPayError::Validation(
            "valid year, prior carry and review reason are required".into(),
        ));
    }
    if through.is_some_and(|date| date.year() != year || date > today) {
        return Err(KabiPayError::Validation(
            "baseline cutoff must be in the selected year and not in the future".into(),
        ));
    }
    let txn = db.begin().await?;
    let emp = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT date_of_joining,probation_revision FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE", [tenant.into(),employee.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity: "employee", id: employee.to_string() })?;
    let joining: NaiveDate = emp.try_get("", "date_of_joining")?;
    let revision: i32 = emp.try_get("", "probation_revision")?;
    if reviewed["employeeId"].as_str() != Some(employee.to_string().as_str())
        || reviewed["leaveTypeId"].as_str() != Some(leave_type.to_string().as_str())
        || reviewed["year"].as_i64() != Some(i64::from(year))
        || reviewed["probationRevision"].as_i64() != Some(i64::from(revision))
    {
        return Err(KabiPayError::Conflict(
            "employee review changed; refresh the preview".into(),
        ));
    }
    let policies = leave_policy::Entity::find()
        .filter(leave_policy::Column::TenantId.eq(tenant))
        .filter(leave_policy::Column::LeaveTypeId.eq(leave_type))
        .lock_exclusive()
        .all(&txn)
        .await?;
    if policies.len() != 1 {
        return Err(KabiPayError::Validation(
            "exactly one policy is required for baseline review".into(),
        ));
    }
    let policy = &policies[0];
    let policy_time = reviewed["policyUpdatedAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|v| v.with_timezone(&Utc));
    let kind = leave_type::Entity::find_by_id(leave_type)
        .filter(leave_type::Column::TenantId.eq(tenant))
        .filter(leave_type::Column::IsDeleted.eq(false))
        .lock_exclusive()
        .one(&txn)
        .await?
        .ok_or_else(|| KabiPayError::Validation("leave type requires review".into()))?;
    if !kind.is_paid || kind.code.eq_ignore_ascii_case("COMP_OFF") {
        return Err(KabiPayError::Validation(
            "review applies only to accrued paid leave".into(),
        ));
    }
    if reviewed["policyId"].as_str() != Some(policy.id.to_string().as_str())
        || policy_time != Some(policy.updated_at)
        || reviewed["joiningDate"].as_str() != Some(joining.to_string().as_str())
    {
        return Err(KabiPayError::Conflict(
            "policy or joining date changed; refresh the preview".into(),
        ));
    }
    if policy.applicable_to.as_deref().is_some_and(|v| {
        !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("ALL") && v.trim() != "*"
    }) {
        return Err(KabiPayError::Validation(
            "policy applicability requires review".into(),
        ));
    }
    let (mode, rate) = if let Some(annual) = policy.annual_entitlement {
        ("ANNUAL", Decimal::from(annual))
    } else if policy
        .accrual_frequency
        .as_deref()
        .is_some_and(|f| f.trim().eq_ignore_ascii_case("MONTHLY"))
    {
        ("MONTHLY", policy.accrual_days.unwrap_or(Decimal::ZERO))
    } else {
        return Err(KabiPayError::Validation(
            "unsupported accrual policy".into(),
        ));
    };
    if rate <= Decimal::ZERO {
        return Err(KabiPayError::Validation(
            "policy rate must be positive".into(),
        ));
    }
    let key = LeaveBalanceKey {
        tenant_id: tenant,
        employee_id: employee,
        leave_type_id: leave_type,
        year,
    };
    let balance = lock_leave_balance(&txn, key).await?;
    let expected = &reviewed["balance"];
    if let Some(balance) = &balance {
        if prior_carry > balance.carried_forward_days {
            return Err(KabiPayError::Validation(
                "prior-year carry cannot exceed the existing carried amount".into(),
            ));
        }
        for (name, actual) in [
            ("entitled", balance.entitled_days),
            ("used", balance.used_days),
            ("pending", balance.pending_days),
            ("carried", balance.carried_forward_days),
            ("available", balance.balance_days),
        ] {
            let parsed = expected[name]
                .as_str()
                .and_then(|s| s.parse::<Decimal>().ok());
            if parsed != Some(actual) {
                return Err(KabiPayError::Conflict(
                    "leave balance changed; refresh the preview".into(),
                ));
            }
        }
    } else {
        if !expected.is_null() || through.is_some() || prior_carry != Decimal::ZERO {
            return Err(KabiPayError::Conflict("missing balance requires an empty baseline cutoff, zero prior carry and refreshed preview".into()));
        }
        let history = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT 1 AS present WHERE EXISTS (SELECT 1 FROM leave_import_history WHERE tenant_id=$1 AND employee_id=$2 AND year=$4) OR EXISTS (SELECT 1 FROM leave_accrual_log WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3)", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?;
        if history.is_some() {
            return Err(KabiPayError::Validation("prior import or accrual history requires reconciliation before enrolling a missing balance".into()));
        }
    }
    let inserted = txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_accrual_enrollment (tenant_id,employee_id,leave_type_id,year,joining_date,policy_id,policy_updated_at,mode,rate,baseline_through,baseline_actor,baseline_reason,baseline_entitled,baseline_used,baseline_pending,baseline_carried,baseline_balance,baseline_prior_carry) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18) ON CONFLICT DO NOTHING",
        [tenant.into(),employee.into(),leave_type.into(),year.into(),joining.into(),policy.id.into(),policy.updated_at.into(),mode.into(),rate.into(),through.into(),actor.into(),reason.trim().into(),balance.as_ref().map(|b| b.entitled_days).into(),balance.as_ref().map(|b| b.used_days).into(),balance.as_ref().map(|b| b.pending_days).into(),balance.as_ref().map(|b| b.carried_forward_days).into(),balance.as_ref().map(|b| b.balance_days).into(),prior_carry.into()])).await?;
    if inserted.rows_affected() != 1 {
        return Err(KabiPayError::Conflict(
            "accrual baseline already exists; refresh the preview".into(),
        ));
    }
    if balance.is_none() {
        let now = Utc::now();
        leave_balance::ActiveModel {
            id: Set(Uuid::new_v4()),
            tenant_id: Set(tenant),
            employee_id: Set(employee),
            leave_type_id: Set(leave_type),
            year: Set(year),
            entitled_days: Set(Decimal::ZERO),
            used_days: Set(Decimal::ZERO),
            pending_days: Set(Decimal::ZERO),
            encashed_days: Set(Decimal::ZERO),
            carried_forward_days: Set(Decimal::ZERO),
            balance_days: Set(Decimal::ZERO),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(&txn)
        .await?;
    }
    if let Some(end) = through {
        let periods = eligible_periods(mode, joining, end, year, rate, ReleaseGate::NoProbation)?;
        for entitlement in periods {
            let period = entitlement.start;
            let earned = entitlement.earned_days;
            txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                "INSERT INTO leave_accrual_period (tenant_id,employee_id,leave_type_id,period_start,days,source,confirmation_revision) VALUES ($1,$2,$3,$4,$5,'BASELINE',$6)", [tenant.into(),employee.into(),leave_type.into(),period.into(),earned.into(),revision.into()])).await?;
        }
    }
    txn.commit().await?;
    Ok(())
}

/// Reconcile already posted periods after an HR review; imported baseline
/// periods remain untouched. Reductions with allocations require separate review.
pub async fn reconcile_reviewed(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    employee: Uuid,
    leave_type: Uuid,
    year: i32,
    today: NaiveDate,
    reason: &str,
    reviewed: &serde_json::Value,
) -> KabiPayResult<Decimal> {
    if !(1900..=today.year()).contains(&year)
        || reason.trim().is_empty()
        || reason.chars().count() > 500
    {
        return Err(KabiPayError::Validation(
            "valid year and review reason are required".into(),
        ));
    }
    let txn = db.begin().await?;
    let emp = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT date_of_joining,probation_revision,probation_classification,confirmation_provenance,confirmation_date FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE", [tenant.into(),employee.into()])).await?.ok_or_else(|| KabiPayError::NotFound { entity:"employee", id:employee.to_string() })?;
    let joining: NaiveDate = emp.try_get("", "date_of_joining")?;
    let revision: i32 = emp.try_get("", "probation_revision")?;
    let classification: String = emp.try_get("", "probation_classification")?;
    let provenance: String = emp.try_get("", "confirmation_provenance")?;
    let confirmation: Option<NaiveDate> = emp.try_get("", "confirmation_date")?;
    if reviewed["employeeId"].as_str() != Some(employee.to_string().as_str())
        || reviewed["leaveTypeId"].as_str() != Some(leave_type.to_string().as_str())
        || reviewed["year"].as_i64() != Some(i64::from(year))
        || reviewed["probationRevision"].as_i64() != Some(i64::from(revision))
        || reviewed["joiningDate"].as_str() != Some(joining.to_string().as_str())
    {
        return Err(KabiPayError::Conflict(
            "employee review changed; refresh the preview".into(),
        ));
    }
    let release = gate(&classification, &provenance, confirmation, today)?;
    if confirmation.is_some_and(|d| d < joining) {
        return Err(KabiPayError::Validation(
            "confirmation predates joining".into(),
        ));
    }
    let policies = leave_policy::Entity::find()
        .filter(leave_policy::Column::TenantId.eq(tenant))
        .filter(leave_policy::Column::LeaveTypeId.eq(leave_type))
        .lock_exclusive()
        .all(&txn)
        .await?;
    if policies.len() != 1 {
        return Err(KabiPayError::Validation(
            "exactly one policy is required for reconciliation".into(),
        ));
    }
    let policy = &policies[0];
    let policy_time = reviewed["policyUpdatedAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|v| v.with_timezone(&Utc));
    let kind = leave_type::Entity::find_by_id(leave_type)
        .filter(leave_type::Column::TenantId.eq(tenant))
        .filter(leave_type::Column::IsDeleted.eq(false))
        .lock_exclusive()
        .one(&txn)
        .await?
        .ok_or_else(|| KabiPayError::Validation("leave type requires review".into()))?;
    if !kind.is_paid || kind.code.eq_ignore_ascii_case("COMP_OFF") {
        return Err(KabiPayError::Validation(
            "review applies only to accrued paid leave".into(),
        ));
    }
    if reviewed["policyId"].as_str() != Some(policy.id.to_string().as_str())
        || policy_time != Some(policy.updated_at)
    {
        return Err(KabiPayError::Conflict(
            "policy changed; refresh the preview".into(),
        ));
    }
    if policy.applicable_to.as_deref().is_some_and(|v| {
        !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("ALL") && v.trim() != "*"
    }) {
        return Err(KabiPayError::Validation(
            "policy applicability requires review".into(),
        ));
    }
    let (mode, rate) = if let Some(annual) = policy.annual_entitlement {
        ("ANNUAL", Decimal::from(annual))
    } else if policy
        .accrual_frequency
        .as_deref()
        .is_some_and(|f| f.trim().eq_ignore_ascii_case("MONTHLY"))
    {
        ("MONTHLY", policy.accrual_days.unwrap_or(Decimal::ZERO))
    } else {
        return Err(KabiPayError::Validation(
            "unsupported accrual policy".into(),
        ));
    };
    if rate <= Decimal::ZERO {
        return Err(KabiPayError::Validation(
            "policy rate must be positive".into(),
        ));
    }
    let key = LeaveBalanceKey {
        tenant_id: tenant,
        employee_id: employee,
        leave_type_id: leave_type,
        year,
    };
    let balance = lock_leave_balance(&txn, key).await?.ok_or_else(|| {
        KabiPayError::Validation("balance is missing; review the opening first".into())
    })?;
    let expected = &reviewed["balance"];
    for (name, actual) in [
        ("entitled", balance.entitled_days),
        ("used", balance.used_days),
        ("pending", balance.pending_days),
        ("carried", balance.carried_forward_days),
        ("available", balance.balance_days),
    ] {
        if expected[name]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            != Some(actual)
        {
            return Err(KabiPayError::Conflict(
                "balance changed; refresh the preview".into(),
            ));
        }
    }
    let enrollment = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT mode,joining_date,policy_id,policy_updated_at,rate FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4 FOR UPDATE", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?.ok_or_else(|| KabiPayError::Validation("opening baseline must be reviewed first".into()))?;
    let old_mode: String = enrollment.try_get("", "mode")?;
    if reviewed["enrolledMode"].as_str() != Some(old_mode.as_str())
        || reviewed["correctionEligible"].as_bool() != Some(true)
    {
        return Err(KabiPayError::Conflict(
            "accrual review changed; refresh the preview".into(),
        ));
    }
    let eligible: HashMap<NaiveDate, Decimal> =
        eligible_periods(mode, joining, today, year, rate, release)?
            .into_iter()
            .map(|period| (period.start, period.earned_days))
            .collect();
    let rows = txn.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT p.period_start,p.source,p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start >= make_date($4,1,1) AND p.period_start < make_date($4+1,1,1) ORDER BY p.period_start", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?;
    // This older correction command uses the mutable current policy. Once a
    // period has frozen historical attribution it cannot safely revise that
    // period or its published downstream carry/reconciliation.
    if txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT 1 AS present FROM leave_accrual_period_policy_evidence WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start >= make_date($4,1,1) AND period_start < make_date($4+1,1,1) LIMIT 1", [tenant.into(),employee.into(),leave_type.into(),year.into()])).await?.is_some() {
        return Err(KabiPayError::Validation("frozen historical periods require a linked reviewed correction".into()));
    }
    let mut changes = Vec::new();
    let mut current_preview = Vec::new();
    let mut has_baseline = false;
    for row in rows {
        let period: NaiveDate = row.try_get("", "period_start")?;
        let source: String = row.try_get("", "source")?;
        let credited: Decimal = row.try_get("", "credited")?;
        let is_baseline = source == "BASELINE";
        has_baseline |= is_baseline;
        let target = credited
            + correction_delta(
                &source,
                credited,
                eligible.get(&period).copied().unwrap_or(Decimal::ZERO),
            );
        current_preview.push(serde_json::json!({"period":period,"source":source,"credited":credited.to_string(),"target":target.to_string(),"delta":(target-credited).to_string()}));
        if is_baseline {
            continue;
        }
        if target != credited {
            changes.push((period, target - credited));
        }
    }
    if reviewed["corrections"] != serde_json::Value::Array(current_preview) {
        return Err(KabiPayError::Conflict(
            "accrual periods changed; refresh the preview".into(),
        ));
    }
    if old_mode != mode && has_baseline {
        return Err(KabiPayError::Validation("annual/monthly policy mode change with imported baseline requires separate reconciliation".into()));
    }
    let total: Decimal = changes.iter().map(|(_, delta)| *delta).sum();
    if !reduction_is_safe(
        changes.iter().any(|(_, delta)| *delta < Decimal::ZERO),
        balance.used_days,
        balance.pending_days + balance.encashed_days,
        balance.balance_days + total,
        balance.entitled_days + total,
    ) {
        return Err(KabiPayError::Validation(
            "posted credit may be consumed or reserved; resolve allocations before reversal".into(),
        ));
    }
    for (period, delta) in changes {
        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO leave_accrual_adjustment (id,tenant_id,employee_id,leave_type_id,period_start,delta,actor_user_id,probation_revision,policy_id,policy_updated_at,reason) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)", [Uuid::new_v4().into(),tenant.into(),employee.into(),leave_type.into(),period.into(),delta.into(),actor.into(),revision.into(),policy.id.into(),policy.updated_at.into(),reason.trim().into()])).await?;
    }
    let balance_before = serde_json::json!({"entitled":balance.entitled_days.to_string(),"carried":balance.carried_forward_days.to_string(),"used":balance.used_days.to_string(),"pending":balance.pending_days.to_string(),"available":balance.balance_days.to_string()});
    let balance_after = serde_json::json!({"entitled":(balance.entitled_days+total).to_string(),"carried":balance.carried_forward_days.to_string(),"used":balance.used_days.to_string(),"pending":balance.pending_days.to_string(),"available":(balance.balance_days+total).to_string()});
    let before = serde_json::json!({"balanceId":balance.id,"balance":balance_before,"joiningDate":enrollment.try_get::<NaiveDate>("","joining_date")?,"policyId":enrollment.try_get::<Uuid>("","policy_id")?,"policyUpdatedAt":enrollment.try_get::<chrono::DateTime<Utc>>("","policy_updated_at")?,"rate":enrollment.try_get::<Decimal>("","rate")?.to_string(),"mode":old_mode});
    let after = serde_json::json!({"balanceId":balance.id,"balance":balance_after,"joiningDate":joining,"policyId":policy.id,"policyUpdatedAt":policy.updated_at,"rate":rate.to_string(),"mode":mode,"probationRevision":revision});
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_accrual_reconciliation (id,tenant_id,employee_id,leave_type_id,year,actor_user_id,reason,before_snapshot,after_snapshot,total_delta) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)", [Uuid::new_v4().into(),tenant.into(),employee.into(),leave_type.into(),year.into(),actor.into(),reason.trim().into(),before.into(),after.into(),total.into()])).await?;
    if total != Decimal::ZERO {
        let mut update: leave_balance::ActiveModel = balance.clone().into();
        update.entitled_days = Set(balance.entitled_days + total);
        update.balance_days = Set(balance.balance_days + total);
        update.updated_at = Set(Utc::now());
        update.update(&txn).await?;
    }
    txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE leave_accrual_enrollment SET joining_date=$5,policy_id=$6,policy_updated_at=$7,rate=$8,mode=$9 WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4", [tenant.into(),employee.into(),leave_type.into(),year.into(),joining.into(),policy.id.into(),policy.updated_at.into(),rate.into(),mode.into()])).await?;
    txn.commit().await?;
    Ok(total)
}

/// Bounded scheduler contract: callers page by the last returned employee ID.
/// Each employee commits independently; a review item cannot starve others.
pub async fn run_batch(
    db: &DatabaseConnection,
    tenant: Uuid,
    year: i32,
    today: NaiveDate,
    after: Option<Uuid>,
    limit: u64,
) -> KabiPayResult<Vec<AccrualOutcome>> {
    if !(1900..=today.year()).contains(&year) {
        return Err(KabiPayError::Validation(
            "accrual year must be between 1900 and the current tenant year".into(),
        ));
    }
    let rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id FROM employee WHERE tenant_id=$1 AND NOT is_deleted AND status IN ('ACTIVE','PROBATION','ON_LEAVE') AND ($2::uuid IS NULL OR id > $2) AND date_of_joining < make_date($4+1,1,1) ORDER BY id LIMIT $3", [tenant.into(),after.into(),(limit.clamp(1,200) as i64).into(),year.into()])).await?;
    let mut outcomes = Vec::with_capacity(rows.len());
    for row in rows {
        let employee: Uuid = row.try_get("", "id")?;
        outcomes.push(provision_employee_year(db, tenant, employee, year, today, false).await?);
    }
    Ok(outcomes)
}

async fn provision_employee_year(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    year: i32,
    today: NaiveDate,
    capture_release: bool,
) -> KabiPayResult<AccrualOutcome> {
    let outcome = match provision_one(db, tenant, employee, year, today, capture_release).await {
        Ok(count) => AccrualOutcome {
            employee_id: employee,
            balances_updated: count,
            review: None,
        },
        Err(KabiPayError::Validation(message)) => AccrualOutcome {
            employee_id: employee,
            balances_updated: 0,
            review: Some(message),
        },
        Err(error) => {
            tracing::error!(tenant_id = %tenant, employee_id = %employee, error = %error, "leave accrual employee failed");
            AccrualOutcome {
                employee_id: employee,
                balances_updated: 0,
                review: Some(
                    "Processing failed; retry and inspect server logs if it persists".into(),
                ),
            }
        }
    };
    let status = if outcome.review.is_some() {
        "REVIEW"
    } else {
        "RESOLVED"
    };
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO leave_accrual_review (tenant_id,employee_id,year,status,reason,probation_revision,observed_fingerprint,observed_at) VALUES ($1,$2,$3,$4,$5,(SELECT probation_revision FROM employee WHERE tenant_id=$1 AND id=$2),md5(concat_ws('|',(SELECT concat_ws(':',probation_revision,probation_classification,confirmation_provenance,confirmation_date,date_of_joining,status) FROM employee WHERE tenant_id=$1 AND id=$2),(SELECT string_agg(id::text||':'||updated_at::text,',' ORDER BY id) FROM leave_policy WHERE tenant_id=$1),(SELECT string_agg(id::text||':'||updated_at::text,',' ORDER BY id) FROM leave_balance WHERE tenant_id=$1 AND employee_id=$2 AND year=$3))),NOW()) ON CONFLICT (tenant_id,employee_id,year) DO UPDATE SET status=EXCLUDED.status,reason=EXCLUDED.reason,probation_revision=EXCLUDED.probation_revision,observed_fingerprint=EXCLUDED.observed_fingerprint,observed_at=EXCLUDED.observed_at", [tenant.into(),employee.into(),year.into(),status.into(),outcome.review.clone().into()])).await?;
    Ok(outcome)
}

#[derive(Debug)]
pub struct EmployeeYearAccrual {
    pub year: i32,
    pub outcome: AccrualOutcome,
}

#[derive(Debug)]
pub struct EmployeeHistoryBatch {
    pub outcomes: Vec<EmployeeYearAccrual>,
    pub next_year: Option<i32>,
}

/// Durable confirmation consumers use the same posting and HR-review boundary
/// as the scheduler. Years run chronologically; a review blocks later carry.
/// Retry is safe because each period and carry transfer retains its identity.
pub async fn provision_employee_history(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    today: NaiveDate,
    from_year: Option<i32>,
    limit: u32,
) -> KabiPayResult<EmployeeHistoryBatch> {
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT date_of_joining FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted AND status IN ('ACTIVE','PROBATION','ON_LEAVE')", [tenant.into(),employee.into()])).await?
        .ok_or_else(||KabiPayError::Validation("Employee is not eligible for confirmation leave release".into()))?;
    let joining: NaiveDate = row.try_get("", "date_of_joining")?;
    let start = from_year.unwrap_or(joining.year());
    if joining > today || start < 1900 || start < joining.year() || start > today.year() {
        return Err(KabiPayError::Validation(
            "Invalid confirmation accrual year continuation".into(),
        ));
    }
    let end = start
        .saturating_add(limit.clamp(1, 3) as i32 - 1)
        .min(today.year());
    let mut outcomes = Vec::new();
    for year in start..=end {
        let outcome = provision_employee_year(db, tenant, employee, year, today, true).await?;
        let review = outcome.review.is_some();
        outcomes.push(EmployeeYearAccrual { year, outcome });
        if review {
            return Ok(EmployeeHistoryBatch {
                outcomes,
                next_year: Some(year),
            });
        }
    }
    Ok(EmployeeHistoryBatch {
        outcomes,
        next_year: (end < today.year()).then_some(end + 1),
    })
}

/// Each transaction locks the employee and its balances. An unreviewed legacy
/// row or changed policy aborts this employee only; no opening balance is guessed.
async fn provision_one(
    db: &DatabaseConnection,
    tenant: Uuid,
    target: Uuid,
    year: i32,
    today: NaiveDate,
    capture_release: bool,
) -> KabiPayResult<u32> {
    if year > today.year() {
        return Err(KabiPayError::Validation(
            "future years cannot be accrued".into(),
        ));
    }
    let txn = db.begin().await?;
    let employees = txn.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,date_of_joining,probation_classification,confirmation_provenance,confirmation_date,probation_revision FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted AND status IN ('ACTIVE','PROBATION','ON_LEAVE') FOR UPDATE", [tenant.into(),target.into()])).await?;
    let policies = leave_policy::Entity::find()
        .filter(leave_policy::Column::TenantId.eq(tenant))
        .order_by_asc(leave_policy::Column::LeaveTypeId)
        .order_by_asc(leave_policy::Column::Id)
        .lock_exclusive()
        .all(&txn)
        .await?;
    let mut touched = 0;
    for emp in employees {
        let employee: Uuid = emp.try_get("", "id")?;
        let joining: NaiveDate = emp.try_get("", "date_of_joining")?;
        if joining > today || joining.year() > year {
            continue;
        }
        let classification: String = emp.try_get("", "probation_classification")?;
        let provenance: String = emp.try_get("", "confirmation_provenance")?;
        let confirmation: Option<NaiveDate> = emp.try_get("", "confirmation_date")?;
        if confirmation.is_some_and(|date| date < joining) {
            return Err(KabiPayError::Validation(format!(
                "employee {employee}: confirmation predates joining and requires HR review"
            )));
        }
        let revision: i32 = emp.try_get("", "probation_revision")?;
        let release = gate(&classification, &provenance, confirmation, today)?;
        if !capture_release && matches!(release,ReleaseGate::Confirmed(_)) {
            let completed=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT 1 AS present FROM probation_outcome_event WHERE tenant_id=$1 AND employee_id=$2 AND confirmation_revision=$3 AND outcome='CONFIRMED' AND release_status='COMPLETED'",[tenant.into(),employee.into(),revision.into()])).await?.is_some();
            if !completed { return Err(KabiPayError::Validation("confirmation leave release must complete before scheduled accrual".into())); }
        }
        if classification=="REQUIRED" && matches!(release,ReleaseGate::Confirmed(_)) {
            let missing=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT 1 AS present FROM leave_policy_effective_version v WHERE v.tenant_id=$1 AND v.effective_from<=$2 AND NOT EXISTS (SELECT 1 FROM leave_policy p JOIN leave_type t ON t.tenant_id=p.tenant_id AND t.id=p.leave_type_id AND NOT t.is_deleted AND t.is_paid AND upper(t.code)<>'COMP_OFF' WHERE p.tenant_id=v.tenant_id AND p.id=v.policy_id AND p.leave_type_id=v.leave_type_id) LIMIT 1",[tenant.into(),today.into()])).await?;
            if missing.is_some() { return Err(KabiPayError::Validation("historical leave policy or type is unavailable and requires review".into())); }
        }
        if matches!(release, ReleaseGate::AwaitingConfirmation) {
            let old_credit = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                "SELECT 1 AS present FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.source='POSTED' AND p.period_start >= make_date($3,1,1) AND p.period_start < make_date($3+1,1,1) AND p.days + COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0)>0 LIMIT 1", [tenant.into(),employee.into(),year.into()])).await?;
            if old_credit.is_some() {
                return Err(KabiPayError::Validation(format!(
                    "employee {employee}: posted accrual needs review after confirmation reversal"
                )));
            }
        }
        let mut previous = None;
        for policy in &policies {
            if previous == Some(policy.leave_type_id) {
                return Err(KabiPayError::Validation(
                    "multiple leave policies for one type require review before provisioning"
                        .into(),
                ));
            }
            previous = Some(policy.leave_type_id);
            let confirmed_history=classification == "REQUIRED" && matches!(release, ReleaseGate::Confirmed(_));
            if !confirmed_history && policy.applicable_to.as_deref().is_some_and(|v| {
                !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("ALL") && v.trim() != "*"
            }) {
                continue;
            }
            let kind = leave_type::Entity::find_by_id(policy.leave_type_id)
                .filter(leave_type::Column::TenantId.eq(tenant))
                .filter(leave_type::Column::IsDeleted.eq(false))
                .lock_exclusive()
                .one(&txn)
                .await?;
            if !kind.is_some_and(|kind| kind.is_paid && !kind.code.eq_ignore_ascii_case("COMP_OFF"))
            {
                continue;
            }
            let (mode, rate) = if let Some(annual) = policy.annual_entitlement {
                ("ANNUAL", Decimal::from(annual))
            } else if policy
                .accrual_frequency
                .as_deref()
                .is_some_and(|f| f.trim().eq_ignore_ascii_case("MONTHLY"))
            {
                ("MONTHLY", policy.accrual_days.unwrap_or(Decimal::ZERO))
            } else if confirmed_history {
                return Err(KabiPayError::Validation("current policy frequency requires review before historical release".into()));
            } else {
                continue;
            };
            if rate <= Decimal::ZERO {
                if confirmed_history { return Err(KabiPayError::Validation("current policy rate requires review before historical release".into())); }
                continue;
            }
            let history = if confirmed_history {
                Some(super::policy_history::load_employee_periods(&txn, tenant, employee, policy.leave_type_id, joining, today, year).await?)
            } else { None };
            let periods = if let Some(ref historic) = history {
                historic.iter().map(|p| MonthlyPeriod { start:p.start, earned_days:p.earned }).collect()
            } else {
                eligible_periods(mode, joining, today, year, rate, release)?
            };
            let key = LeaveBalanceKey {
                tenant_id: tenant,
                employee_id: employee,
                leave_type_id: policy.leave_type_id,
                year,
            };
            let balance = lock_leave_balance(&txn, key).await?;
            let enrollment = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                "SELECT policy_id,policy_updated_at,mode,rate,joining_date,baseline_actor FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4", [tenant.into(),employee.into(),policy.leave_type_id.into(),year.into()])).await?;
            if classification == "LEGACY_EXEMPT"
                && enrollment
                    .as_ref()
                    .map(|row| row.try_get::<Option<Uuid>>("", "baseline_actor"))
                    .transpose()?
                    .flatten()
                    .is_none()
            {
                return Err(KabiPayError::Validation(format!(
                    "employee {employee}: legacy exemption requires a reviewed opening baseline for each leave type and year"
                )));
            }
            let new_enrollment = enrollment.is_none();
            if let Some(existing) = enrollment {
                if history.is_some() && existing.try_get::<Option<Uuid>>("", "baseline_actor")?.is_none() {
                    let baseline=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT 1 AS present FROM leave_accrual_period WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start>=make_date($4,1,1) AND period_start<make_date($4+1,1,1) AND source='BASELINE' LIMIT 1",[tenant.into(),employee.into(),policy.leave_type_id.into(),year.into()])).await?;
                    if baseline.is_some() { return Err(KabiPayError::Validation("historical opening baseline requires review".into())); }
                }
                let old_policy: Uuid = existing.try_get("", "policy_id")?;
                let old_updated: chrono::DateTime<Utc> =
                    existing.try_get("", "policy_updated_at")?;
                let old_mode: String = existing.try_get("", "mode")?;
                let old_rate: Decimal = existing.try_get("", "rate")?;
                let old_joining: NaiveDate = existing.try_get("", "joining_date")?;
                if history.is_none() && (old_policy != policy.id
                    || old_updated != policy.updated_at
                    || old_mode != mode
                    || old_rate != rate)
                    || old_joining != joining
                {
                    return Err(KabiPayError::Validation(format!(
                        "employee {employee}: accrual policy or ledger requires review"
                    )));
                }
                if balance.is_none() {
                    let prior = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                        "SELECT 1 AS present FROM leave_accrual_period WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start >= make_date($4,1,1) AND period_start < make_date($4+1,1,1) LIMIT 1", [tenant.into(),employee.into(),policy.leave_type_id.into(),year.into()])).await?;
                    if prior.is_some() {
                        return Err(KabiPayError::Validation(format!(
                            "employee {employee}: accrual ledger balance is missing"
                        )));
                    }
                }
            } else {
                if year != today.year() || (history.is_none() && policy.updated_at.date_naive() > joining) {
                    return Err(KabiPayError::Validation(format!(
                        "employee {employee}: policy history requires a reviewed opening baseline"
                    )));
                }
                if balance.is_some() {
                    return Err(KabiPayError::Validation(format!("employee {employee}: existing leave balance requires opening-balance review")));
                }
                let history = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                    "SELECT 1 AS present WHERE EXISTS (SELECT 1 FROM leave_import_history WHERE tenant_id=$1 AND employee_id=$2 AND year=$4) OR EXISTS (SELECT 1 FROM leave_accrual_log WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3)", [tenant.into(),employee.into(),policy.leave_type_id.into(),year.into()])).await?;
                if history.is_some() {
                    return Err(KabiPayError::Validation(format!(
                        "employee {employee}: imported or prior accrual history requires review"
                    )));
                }
                txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                    "INSERT INTO leave_accrual_enrollment (tenant_id,employee_id,leave_type_id,year,joining_date,policy_id,policy_updated_at,mode,rate) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)", [tenant.into(),employee.into(),policy.leave_type_id.into(),year.into(),joining.into(),policy.id.into(),policy.updated_at.into(),mode.into(),rate.into()])).await?;
            }
            let mut delta = Decimal::ZERO;
            for entitlement in periods {
                let period = entitlement.start;
                let earned = entitlement.earned_days;
                let inserted = txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                    "INSERT INTO leave_accrual_period (tenant_id,employee_id,leave_type_id,period_start,days,confirmation_revision) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING", [tenant.into(),employee.into(),policy.leave_type_id.into(),period.into(),earned.into(),revision.into()])).await?;
                if let Some(ref historic)=history {
                    let version=historic.iter().find(|item|item.start==period).ok_or_else(||KabiPayError::Internal("missing historical period".into()))?.policy_version_id;
                    if inserted.rows_affected()==1 {
                        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_accrual_period_policy_evidence(tenant_id,employee_id,leave_type_id,period_start,policy_version_id) VALUES($1,$2,$3,$4,$5)",[tenant.into(),employee.into(),policy.leave_type_id.into(),period.into(),version.into()])).await?;
                    } else {
                        let recorded=txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT policy_version_id FROM leave_accrual_period_policy_evidence WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start=$4",[tenant.into(),employee.into(),policy.leave_type_id.into(),period.into()])).await?;
                        if recorded.map(|r|r.try_get::<Uuid>("","policy_version_id")).transpose()? != Some(version) {
                            return Err(KabiPayError::Validation(format!("employee {employee}: existing period needs reviewed policy attribution")));
                        }
                    }
                }
                if inserted.rows_affected() == 1 {
                    delta += earned;
                } else {
                    let existing = txn.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                        "SELECT p.source,p.confirmation_revision,p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start=$4", [tenant.into(),employee.into(),policy.leave_type_id.into(),period.into()])).await?.ok_or_else(|| KabiPayError::Internal("missing accrual period".into()))?;
                    let source: String = existing.try_get("", "source")?;
                    if history.is_some() && source=="POSTED" && existing.try_get::<i32>("", "confirmation_revision")? != revision {
                        return Err(KabiPayError::Validation("existing posted accrual belongs to a different confirmation and requires review".into()));
                    }
                    let credited: Decimal = existing.try_get("", "credited")?;
                    if source == "POSTED" && credited < earned {
                        let difference = earned - credited;
                        txn.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                            "INSERT INTO leave_accrual_adjustment (id,tenant_id,employee_id,leave_type_id,period_start,delta,actor_user_id,probation_revision,policy_id,policy_updated_at,reason) VALUES ($1,$2,$3,$4,$5,$6,NULL,$7,$8,$9,'automatic release after confirmation')", [Uuid::new_v4().into(),tenant.into(),employee.into(),policy.leave_type_id.into(),period.into(),difference.into(),revision.into(),policy.id.into(),policy.updated_at.into()])).await?;
                        delta += difference;
                    } else if source == "POSTED" && credited > earned {
                        return Err(KabiPayError::Validation(format!(
                            "employee {employee}: credited period requires review"
                        )));
                    }
                }
            }
            if delta == Decimal::ZERO {
                if balance.is_none() {
                    if !new_enrollment {
                        return Err(KabiPayError::Validation(format!(
                            "employee {employee}: accrual ledger requires review"
                        )));
                    }
                    let now = Utc::now();
                    leave_balance::ActiveModel {
                        id: Set(Uuid::new_v4()),
                        tenant_id: Set(tenant),
                        employee_id: Set(employee),
                        leave_type_id: Set(policy.leave_type_id),
                        year: Set(year),
                        entitled_days: Set(Decimal::ZERO),
                        used_days: Set(Decimal::ZERO),
                        pending_days: Set(Decimal::ZERO),
                        encashed_days: Set(Decimal::ZERO),
                        carried_forward_days: Set(Decimal::ZERO),
                        balance_days: Set(Decimal::ZERO),
                        created_at: Set(now),
                        updated_at: Set(now),
                    }
                    .insert(&txn)
                    .await?;
                }
            } else if let Some(row) = balance {
                let mut update: leave_balance::ActiveModel = row.clone().into();
                update.entitled_days = Set(row.entitled_days + delta);
                update.balance_days = Set(row.balance_days + delta);
                update.updated_at = Set(Utc::now());
                update.update(&txn).await?;
            } else {
                let now = Utc::now();
                leave_balance::ActiveModel {
                    id: Set(Uuid::new_v4()),
                    tenant_id: Set(tenant),
                    employee_id: Set(employee),
                    leave_type_id: Set(policy.leave_type_id),
                    year: Set(year),
                    entitled_days: Set(delta),
                    used_days: Set(Decimal::ZERO),
                    pending_days: Set(Decimal::ZERO),
                    encashed_days: Set(Decimal::ZERO),
                    carried_forward_days: Set(Decimal::ZERO),
                    balance_days: Set(delta),
                    created_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(&txn)
                .await?;
            }
            let carried = if matches!(release, ReleaseGate::AwaitingConfirmation) {
                false
            } else if capture_release && matches!(release,ReleaseGate::Confirmed(_)) {
                let ReleaseGate::Confirmed(date)=release else { unreachable!() };
                transfer_reviewed_carry(&txn, tenant, employee, joining, policy.leave_type_id, year, date, revision).await?
            } else {
                transfer_prior_carry(&txn, tenant, employee, joining, policy, year, today).await?
            };
            if capture_release && year==today.year() {
                if let ReleaseGate::Confirmed(date)=release {
                    record_open_year_release(&txn,tenant,employee,policy.leave_type_id,year,today,date,revision).await?;
                }
            }
            if delta != Decimal::ZERO || carried || new_enrollment {
                touched += 1;
            }
        }
    }
    txn.commit().await?;
    Ok(touched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_day_carry_does_not_create_fractional_spendable_credit() {
        assert_eq!(carry_target(Decimal::new(18, 1), None), Decimal::new(15, 1));
        assert_eq!(carry_target(Decimal::new(2, 1), Some(5)), Decimal::ZERO);
    }
    #[test]
    fn requires_explicit_confirmation_and_review_for_unknown() {
        let today = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        assert!(matches!(
            gate("REQUIRED", "UNKNOWN", Some(today), today).unwrap(),
            ReleaseGate::AwaitingConfirmation
        ));
        assert!(matches!(
            gate("REQUIRED", "HR_CONFIRMED", Some(today), today).unwrap(),
            ReleaseGate::Confirmed(_)
        ));
        assert!(matches!(
            gate("NONE", "UNKNOWN", None, today).unwrap(),
            ReleaseGate::NoProbation
        ));
        assert!(gate("UNKNOWN", "UNKNOWN", None, today).is_err());
        assert!(matches!(
            gate("LEGACY_EXEMPT", "UNKNOWN", None, today).unwrap(),
            ReleaseGate::NoProbation
        ));
        assert!(
            !super::super::leave_service::probation_availability_blocked(
                "UNKNOWN",
                "ACTIVE",
                "UNKNOWN",
                None,
                NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                today
            )
        );
    }
    #[test]
    fn corrections_preserve_imported_openings_and_block_consumed_reversal() {
        let one_and_half = Decimal::new(15, 1);
        assert_eq!(
            correction_delta("BASELINE", one_and_half, Decimal::ZERO),
            Decimal::ZERO
        );
        assert_eq!(
            correction_delta("POSTED", one_and_half, Decimal::ZERO),
            -one_and_half
        );
        assert_eq!(
            correction_delta("POSTED", Decimal::ZERO, one_and_half),
            one_and_half
        );
        assert!(reduction_is_safe(
            true,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO
        ));
        assert!(!reduction_is_safe(
            true,
            Decimal::ONE,
            Decimal::ZERO,
            Decimal::ONE,
            Decimal::ONE
        ));
        assert!(!reduction_is_safe(
            true,
            Decimal::ZERO,
            Decimal::ONE,
            Decimal::ONE,
            Decimal::ONE
        ));
        assert!(!reduction_is_safe(
            true,
            Decimal::ZERO,
            Decimal::ZERO,
            -Decimal::ONE,
            Decimal::ZERO
        ));
    }
    #[test]
    fn december_january_confirmation_carries_only_unused_capped_credit_once() {
        let joining = NaiveDate::from_ymd_opt(2025, 12, 1).unwrap();
        let confirmed = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let rate = Decimal::new(15, 1);
        let previous = releasable_months(
            joining,
            confirmed,
            2025,
            rate,
            ReleaseGate::Confirmed(confirmed),
        );
        let current = releasable_months(
            joining,
            confirmed,
            2026,
            rate,
            ReleaseGate::Confirmed(confirmed),
        );
        assert_eq!(previous.len(), 1);
        assert_eq!(current.len(), 1);
        let target = carry_target(previous[0].earned_days, Some(1));
        let baseline = Decimal::new(4, 1);
        let first_automated = (target - baseline).max(Decimal::ZERO);
        assert_eq!(first_automated, Decimal::new(6, 1));
        assert_eq!(
            carry_delta(target, baseline, first_automated),
            Decimal::ZERO
        );
        assert_eq!(
            carry_delta(Decimal::ZERO, baseline, first_automated),
            -first_automated
        );
        assert_eq!(carry_target(Decimal::new(-5, 1), Some(1)), Decimal::ZERO);
    }
    #[test]
    fn annual_and_monthly_policies_both_wait_for_confirmation() {
        let joining = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let august = NaiveDate::from_ymd_opt(2026, 8, 31).unwrap();
        let september = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        let rate = Decimal::new(15, 1);
        assert!(eligible_periods(
            "ANNUAL",
            joining,
            august,
            2026,
            rate,
            ReleaseGate::AwaitingConfirmation
        )
        .unwrap()
        .is_empty());
        assert!(eligible_periods(
            "MONTHLY",
            joining,
            august,
            2026,
            rate,
            ReleaseGate::AwaitingConfirmation
        )
        .unwrap()
        .is_empty());
        assert_eq!(
            eligible_periods(
                "ANNUAL",
                joining,
                september,
                2026,
                rate,
                ReleaseGate::Confirmed(september)
            )
            .unwrap()
            .len(),
            1
        );
        assert_eq!(
            eligible_periods(
                "MONTHLY",
                joining,
                september,
                2026,
                rate,
                ReleaseGate::Confirmed(september)
            )
            .unwrap()
            .len(),
            4
        );
    }
}
