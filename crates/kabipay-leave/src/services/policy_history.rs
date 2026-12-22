//! Pure arithmetic for effective-dated leave snapshots and year close.
//! Database history and review must supply every effective version; this module never guesses.
use chrono::{Datelike, Months, NaiveDate};
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;

/// Human-attested year-end obligations. These facts are independent of today's
/// mutable balance and are versioned so a correction retains its provenance.
pub struct YearCloseReview<'a> {
    pub employee: Uuid,
    pub leave_type: Uuid,
    pub year: i32,
    pub policy_version: Uuid,
    pub opening_carry: Decimal,
    pub used: Decimal,
    pub reserved: Decimal,
    pub encashed: Decimal,
    pub reason: &'a str,
}

/// Explicitly reviewed replacement values for an existing frozen version.
/// These values do not automatically change any employee's posted periods;
/// each affected employee needs an independently reviewed correction chain.
pub struct PolicyCorrectionReview<'a> {
    pub original_version: Uuid,
    pub mode: &'a str,
    pub rate: Decimal,
    pub applicable_to: &'a str,
    pub carry_enabled: bool,
    pub max_carry_days: Option<Decimal>,
    pub expiry_mode: &'a str,
    pub reason: &'a str,
}

pub async fn review_policy_correction(
    db: &DatabaseConnection, tenant: Uuid, actor: Uuid, input: PolicyCorrectionReview<'_>,
) -> KabiPayResult<Uuid> {
    let reason = input.reason.trim();
    if reason.is_empty() || reason.chars().count() > 500
        || !matches!(input.mode, "MONTHLY" | "ANNUAL")
        || !matches!(input.expiry_mode, "STANDARD" | "CONFIRMATION_DELAYED")
        || input.applicable_to != "ALL" || input.rate <= Decimal::ZERO
        || input.max_carry_days.is_some_and(|v| v < Decimal::ZERO || (v.fract() != Decimal::ZERO && v.fract() != Decimal::new(5, 1)))
    {
        return Err(KabiPayError::Validation("reviewed policy values, half-day cap and reason are required".into()));
    }
    let tx = db.begin().await?;
    let authority=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,r#"SELECT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted AND p.resource='leave' AND p.action='manage' AND ps.scope_type='ALL' LIMIT 1 FOR SHARE OF u,ur,r,rp,p,ps"#,[tenant.into(),actor.into()])).await?;
    if authority.is_none() { return Err(KabiPayError::Forbidden("current leave administration authority is required".into())); }
    let original=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT leave_type_id,mode FROM leave_policy_effective_version WHERE tenant_id=$1 AND id=$2 FOR UPDATE",[tenant.into(),input.original_version.into()])).await?.ok_or_else(||KabiPayError::Validation("original policy version requires review".into()))?;
    // Annual/monthly conversions need separate enrollment reconciliation.
    if original.try_get::<String>("","mode")? != input.mode {
        return Err(KabiPayError::Validation("policy frequency change requires separate enrollment review".into()));
    }
    let leave_type:Uuid=original.try_get("","leave_type_id")?;
    let previous=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id,revision FROM leave_policy_history_correction WHERE tenant_id=$1 AND original_version_id=$2 ORDER BY revision DESC LIMIT 1",[tenant.into(),input.original_version.into()])).await?;
    let revision=previous.as_ref().map(|row|row.try_get::<i32>("","revision")).transpose()?.unwrap_or(0).checked_add(1).ok_or_else(||KabiPayError::Validation("policy correction revision exhausted".into()))?;
    let supersedes=previous.map(|row|row.try_get::<Uuid>("","id")).transpose()?;
    let id=Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_policy_history_correction(id,tenant_id,leave_type_id,original_version_id,revision,supersedes_id,mode,rate,applicable_to,carry_enabled,max_carry_days,expiry_mode,actor_user_id,reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",[id.into(),tenant.into(),leave_type.into(),input.original_version.into(),revision.into(),supersedes.into(),input.mode.into(),input.rate.into(),input.applicable_to.into(),input.carry_enabled.into(),input.max_carry_days.into(),input.expiry_mode.into(),actor.into(),reason.into()])).await?;
    tx.commit().await?;
    Ok(id)
}

/// Append one reviewed period and its adjustment inside the caller's locked
/// all-years transaction. The caller must update corresponding balances,
/// carry events and reconciliation revisions before it commits.
pub(crate) async fn append_period_correction(
    tx: &sea_orm::DatabaseTransaction, tenant: Uuid, actor: Uuid, batch: Uuid,
    employee: Uuid, leave_type: Uuid, period: NaiveDate, original_policy: Uuid,
    corrected_policy: Option<Uuid>, before: Decimal, after: Decimal,
    confirmation_revision: i32, reason: &str,
) -> KabiPayResult<()> {
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT p.source,p.days+COALESCE((SELECT sum(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited,v.policy_id,v.source_policy_updated_at FROM leave_accrual_period p JOIN leave_policy_effective_version v ON v.tenant_id=p.tenant_id AND v.id=$5 AND v.leave_type_id=p.leave_type_id WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start=$4 FOR UPDATE OF p",[tenant.into(),employee.into(),leave_type.into(),period.into(),original_policy.into()])).await?.ok_or_else(||KabiPayError::Validation("posted period or reviewed policy is missing".into()))?;
    if row.try_get::<String>("", "source")? != "POSTED" || row.try_get::<Decimal>("", "credited")? != before {
        return Err(KabiPayError::Conflict("period changed or is an imported baseline; refresh review".into()));
    }
    let previous=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,revision FROM leave_history_period_correction WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start=$4 ORDER BY revision DESC LIMIT 1",[tenant.into(),employee.into(),leave_type.into(),period.into()])).await?;
    let revision=previous.as_ref().map(|r|r.try_get::<i32>("","revision")).transpose()?.unwrap_or(0).checked_add(1).ok_or_else(||KabiPayError::Validation("period correction revision exhausted".into()))?;
    let supersedes=previous.map(|r|r.try_get::<Uuid>("","id")).transpose()?;
    let delta=after-before;
    let adjustment = if delta == Decimal::ZERO { None } else {
        let id=Uuid::new_v4();
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO leave_accrual_adjustment(id,tenant_id,employee_id,leave_type_id,period_start,delta,actor_user_id,probation_revision,policy_id,policy_updated_at,reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",[id.into(),tenant.into(),employee.into(),leave_type.into(),period.into(),delta.into(),actor.into(),confirmation_revision.into(),row.try_get::<Uuid>("","policy_id")?.into(),row.try_get::<chrono::DateTime<chrono::Utc>>("","source_policy_updated_at")?.into(),reason.into()])).await?;
        Some(id)
    };
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_history_period_correction(id,tenant_id,correction_id,employee_id,leave_type_id,period_start,revision,supersedes_id,policy_version_id,corrected_policy_id,adjustment_id,before_days,after_days) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",[Uuid::new_v4().into(),tenant.into(),batch.into(),employee.into(),leave_type.into(),period.into(),revision.into(),supersedes.into(),original_policy.into(),corrected_policy.into(),adjustment.into(),before.into(),after.into()])).await?;
    Ok(())
}

/// Attribute an already posted period only after an administrator reviewed its
/// frozen effective policy. Existing amounts are never silently overwritten.
pub async fn review_period_attribution(
    db: &DatabaseConnection, tenant: Uuid, actor: Uuid, employee: Uuid,
    leave_type: Uuid, period: NaiveDate, reason: &str,
) -> KabiPayResult<()> {
    let reason=reason.trim();
    if reason.is_empty() || reason.chars().count()>500 || period.day()!=1 {
        return Err(KabiPayError::Validation("a first-of-month period and review reason are required".into()));
    }
    let tx=db.begin().await?;
    let authority=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,r#"SELECT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted AND p.resource='leave' AND p.action='manage' AND ps.scope_type='ALL' LIMIT 1 FOR SHARE OF u,ur,r,rp,p,ps"#,[tenant.into(),actor.into()])).await?;
    if authority.is_none() { return Err(KabiPayError::Forbidden("current leave administration authority is required".into())); }
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT date_of_joining FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE",[tenant.into(),employee.into()])).await?.ok_or_else(||KabiPayError::Validation("employee requires review".into()))?;
    let joining:NaiveDate=row.try_get("","date_of_joining")?;
    let end=NaiveDate::from_ymd_opt(period.year(),12,31).ok_or_else(||KabiPayError::Validation("invalid period".into()))?;
    let periods=load_periods(&tx,tenant,leave_type,joining,end,period.year()).await?;
    let expected=periods.iter().find(|p|p.start==period).ok_or_else(||KabiPayError::Validation("period does not belong to reviewed policy".into()))?;
    let existing=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT p.source,p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited FROM leave_accrual_period p WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start=$4 FOR UPDATE",[tenant.into(),employee.into(),leave_type.into(),period.into()])).await?.ok_or_else(||KabiPayError::Validation("period does not exist".into()))?;
    let source:String=existing.try_get("","source")?;
    let credited:Decimal=existing.try_get("","credited")?;
    if source=="POSTED" && credited!=expected.earned { return Err(KabiPayError::Validation("period amount needs a reviewed forward correction".into())); }
    let recorded=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT policy_version_id FROM leave_accrual_period_policy_evidence WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND period_start=$4",[tenant.into(),employee.into(),leave_type.into(),period.into()])).await?;
    if let Some(row)=recorded {
        if row.try_get::<Uuid>("","policy_version_id")?!=expected.policy_version_id { return Err(KabiPayError::Conflict("period attribution needs a reviewed forward correction".into())); }
    } else {
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_accrual_period_policy_evidence(tenant_id,employee_id,leave_type_id,period_start,policy_version_id,reviewed_by,review_reason) VALUES($1,$2,$3,$4,$5,$6,$7)",[tenant.into(),employee.into(),leave_type.into(),period.into(),expected.policy_version_id.into(),actor.into(),reason.into()])).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn record_year_close_review(
    db: &DatabaseConnection, tenant: Uuid, actor: Uuid, today: NaiveDate,
    input: YearCloseReview<'_>,
) -> KabiPayResult<Uuid> {
    let reason = input.reason.trim();
    if !(1900..today.year()).contains(&input.year) || reason.is_empty() || reason.chars().count()>500 {
        return Err(KabiPayError::Validation("a closed year and review reason are required".into()));
    }
    for amount in [input.opening_carry, input.used, input.reserved, input.encashed] {
        if amount < Decimal::ZERO || (amount.fract()!=Decimal::ZERO && amount.fract()!=Decimal::new(5,1)) {
            return Err(KabiPayError::Validation("reviewed amounts must be nonnegative half days".into()));
        }
    }
    let tx=db.begin().await?;
    let authority=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,r#"SELECT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted AND p.resource='leave' AND p.action='manage' AND ps.scope_type='ALL' LIMIT 1 FOR SHARE OF u,ur,r,rp,p,ps"#,[tenant.into(),actor.into()])).await?;
    if authority.is_none() { return Err(KabiPayError::Forbidden("current leave administration authority is required".into())); }
    let employee=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE",[tenant.into(),input.employee.into()])).await?;
    if employee.is_none() { return Err(KabiPayError::Validation("employee requires review".into())); }
    let policy=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM leave_policy_effective_version WHERE tenant_id=$1 AND leave_type_id=$2 AND effective_from<=make_date($3,12,31) ORDER BY effective_from DESC LIMIT 1",[tenant.into(),input.leave_type.into(),input.year.into()])).await?;
    if policy.map(|r|r.try_get::<Uuid>("","id")).transpose()? != Some(input.policy_version) {
        return Err(KabiPayError::Validation("year-end effective policy must be reviewed first".into()));
    }
    if tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM probation_release_reconciliation WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND earning_year=$4 LIMIT 1",[tenant.into(),input.employee.into(),input.leave_type.into(),input.year.into()])).await?.is_some() {
        return Err(KabiPayError::Conflict("posted reconciliation requires a reviewed forward correction".into()));
    }
    let previous=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id,revision FROM leave_accrual_year_close_evidence WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND earning_year=$4 ORDER BY revision DESC LIMIT 1",[tenant.into(),input.employee.into(),input.leave_type.into(),input.year.into()])).await?;
    let revision=previous.as_ref().map(|r|r.try_get::<i32>("","revision")).transpose()?.unwrap_or(0).checked_add(1).ok_or_else(||KabiPayError::Validation("review revision exhausted".into()))?;
    let supersedes=previous.map(|r|r.try_get::<Uuid>("","id")).transpose()?;
    let id=Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_accrual_year_close_evidence(id,tenant_id,employee_id,leave_type_id,earning_year,policy_version_id,revision,supersedes_id,opening_carry,used,reserved,encashed,reviewed_by,review_reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",[id.into(),tenant.into(),input.employee.into(),input.leave_type.into(),input.year.into(),input.policy_version.into(),revision.into(),supersedes.into(),input.opening_carry.into(),input.used.into(),input.reserved.into(),input.encashed.into(),actor.into(),reason.into()])).await?;
    tx.commit().await?;
    Ok(id)
}

/// Explicitly records the policy values reviewed by an authorized Leave admin.
/// Existing unmapped period history is never automatically assigned a version.
pub async fn snapshot_current_policy(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    policy: Uuid,
    effective_from: NaiveDate,
    expiry_mode: &str,
    reason: &str,
) -> KabiPayResult<Uuid> {
    let reason = reason.trim();
    if reason.is_empty()
        || reason.chars().count() > 500
        || !matches!(expiry_mode, "STANDARD" | "CONFIRMATION_DELAYED")
    {
        return Err(KabiPayError::Validation(
            "policy snapshot requires a reason and valid expiry mode".into(),
        ));
    }
    let tx = db.begin().await?;
    let authority=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,r#"SELECT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted AND p.resource='leave' AND p.action='manage' AND ps.scope_type='ALL' LIMIT 1 FOR SHARE OF u,ur,r,rp,p,ps"#,[tenant.into(),actor.into()])).await?;
    if authority.is_none() {
        return Err(KabiPayError::Forbidden(
            "current leave administration authority is required".into(),
        ));
    }
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT p.leave_type_id,p.applicable_to,p.annual_entitlement,p.accrual_frequency,p.accrual_days,p.updated_at AS policy_updated_at,t.carry_forward,t.max_carry_forward_days,t.updated_at AS type_updated_at FROM leave_policy p JOIN leave_type t ON t.tenant_id=p.tenant_id AND t.id=p.leave_type_id AND NOT t.is_deleted WHERE p.tenant_id=$1 AND p.id=$2 FOR UPDATE OF p,t",[tenant.into(),policy.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound{entity:"leave policy",id:policy.to_string()})?;
    let leave_type: Uuid = row.try_get("", "leave_type_id")?;
    let previous=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT max(effective_from) AS date FROM leave_policy_effective_version WHERE tenant_id=$1 AND leave_type_id=$2",[tenant.into(),leave_type.into()])).await?.ok_or_else(|| KabiPayError::Internal("policy history unavailable".into()))?.try_get::<Option<NaiveDate>>("", "date")?;
    if previous.is_some_and(|date| effective_from <= date) {
        return Err(KabiPayError::Conflict(
            "effective policy versions must advance chronologically".into(),
        ));
    }
    if tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT 1 AS present FROM leave_accrual_period_policy_evidence WHERE tenant_id=$1 AND leave_type_id=$2 AND period_start >= date_trunc('month',$3::date)::date LIMIT 1",[tenant.into(),leave_type.into(),effective_from.into()])).await?.is_some() {
        return Err(KabiPayError::Conflict("posted periods require reviewed correction before changing policy history".into()));
    }
    let annual: Option<i32> = row.try_get("", "annual_entitlement")?;
    let (mode, rate) = if let Some(value) = annual {
        ("ANNUAL", Decimal::from(value))
    } else if row
        .try_get::<Option<String>>("", "accrual_frequency")?
        .is_some_and(|v| v.eq_ignore_ascii_case("MONTHLY"))
    {
        (
            "MONTHLY",
            row.try_get::<Option<Decimal>>("", "accrual_days")?
                .unwrap_or(Decimal::ZERO),
        )
    } else {
        return Err(KabiPayError::Validation(
            "policy needs annual or monthly accrual".into(),
        ));
    };
    if rate <= Decimal::ZERO {
        return Err(KabiPayError::Validation(
            "policy rate must be positive".into(),
        ));
    }
    let applicable = row
        .try_get::<Option<String>>("", "applicable_to")?
        .unwrap_or_else(|| "ALL".into());
    let cap = row
        .try_get::<Option<i32>>("", "max_carry_forward_days")?
        .map(Decimal::from);
    let id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_policy_effective_version(id,tenant_id,leave_type_id,policy_id,source_policy_updated_at,source_type_updated_at,effective_from,mode,rate,applicable_to,carry_enabled,max_carry_days,expiry_mode,reason,created_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",[id.into(),tenant.into(),leave_type.into(),policy.into(),row.try_get::<chrono::DateTime<chrono::Utc>>("", "policy_updated_at")?.into(),row.try_get::<chrono::DateTime<chrono::Utc>>("", "type_updated_at")?.into(),effective_from.into(),mode.into(),rate.into(),applicable.into(),row.try_get::<bool>("", "carry_forward")?.into(),cap.into(),expiry_mode.into(),reason.into(),actor.into()])).await?;
    tx.commit().await?;
    Ok(id)
}

#[derive(Clone, Debug)]
pub struct EffectiveMonthlyPolicy {
    pub id: Uuid,
    pub effective_from: NaiveDate,
    pub monthly_rate: Decimal,
}
#[derive(Debug, PartialEq, Eq)]
pub struct HistoricalPeriod {
    pub start: NaiveDate,
    pub policy_version_id: Uuid,
    pub earned: Decimal,
}

/// Load reviewed snapshots for a given earning year. No current-policy values
/// are substituted for gaps, unsupported applicability, or mixed frequencies.
pub async fn load_periods(
    tx: &sea_orm::DatabaseTransaction, tenant: Uuid, leave_type: Uuid,
    joining: NaiveDate, through: NaiveDate, year: i32,
) -> KabiPayResult<Vec<HistoricalPeriod>> {
    let current=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT EXISTS(SELECT 1 FROM leave_policy_effective_version v JOIN leave_policy p ON p.tenant_id=v.tenant_id AND p.id=v.policy_id JOIN leave_type t ON t.tenant_id=p.tenant_id AND t.id=p.leave_type_id AND NOT t.is_deleted WHERE v.tenant_id=$1 AND v.leave_type_id=$2 AND p.leave_type_id=v.leave_type_id AND v.source_policy_updated_at=p.updated_at AND v.source_type_updated_at=t.updated_at) AS covered",[tenant.into(),leave_type.into()])).await?.ok_or_else(||KabiPayError::Internal("policy history unavailable".into()))?;
    if !current.try_get::<bool>("","covered")? {
        return Err(KabiPayError::Validation("current leave policy changes need a reviewed effective version".into()));
    }
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,effective_from,mode,rate,applicable_to FROM leave_policy_effective_version WHERE tenant_id=$1 AND leave_type_id=$2 AND effective_from<=make_date($3,12,31) ORDER BY effective_from",[tenant.into(),leave_type.into(),year.into()])).await?;
    let mut monthly=Vec::new();
    let mut modes=Vec::new();
    for row in rows {
        let applicable: String=row.try_get("","applicable_to")?;
        if !applicable.trim().eq_ignore_ascii_case("ALL") && applicable.trim()!="*" {
            return Err(KabiPayError::Validation("historical policy applicability requires review".into()));
        }
        let mode: String=row.try_get("","mode")?;
        let date: NaiveDate=row.try_get("","effective_from")?;
        let id: Uuid=row.try_get("","id")?;
        let rate: Decimal=row.try_get("","rate")?;
        modes.push((date,mode.clone(),id,rate));
        if mode=="MONTHLY" { monthly.push(EffectiveMonthlyPolicy{id,effective_from:date,monthly_rate:rate}); }
    }
    let start=NaiveDate::from_ymd_opt(year,1,1).ok_or_else(||KabiPayError::Validation("invalid earning year".into()))?.max(joining);
    let selected=modes.iter().filter(|v|v.0<=start).max_by_key(|v|v.0)
        .ok_or_else(||KabiPayError::Validation("effective leave policy history needs review".into()))?;
    if modes.iter().any(|v|v.0>start && v.0<=through && v.1!=selected.1) {
        return Err(KabiPayError::Validation("historical accrual frequency change needs review".into()));
    }
    if selected.1=="MONTHLY" { return monthly_periods(joining,through,year,&monthly); }
    if selected.1=="ANNUAL" {
        return Ok(vec![HistoricalPeriod{start:NaiveDate::from_ymd_opt(year,1,1).unwrap(),policy_version_id:selected.2,earned:selected.3}]);
    }
    Err(KabiPayError::Validation("historical accrual frequency needs review".into()))
}

/// Calculate a reviewed employee-specific replacement without changing the
/// original effective history for other employees. Every selected correction
/// must be the latest revision of its original policy snapshot.
pub async fn load_corrected_periods(
    tx: &sea_orm::DatabaseTransaction, tenant: Uuid, leave_type: Uuid,
    joining: NaiveDate, through: NaiveDate, year: i32, selections: &[(Uuid, Uuid)],
) -> KabiPayResult<Vec<HistoricalPeriod>> {
    let original = load_periods(tx, tenant, leave_type, joining, through, year).await?;
    let mut corrections = std::collections::HashMap::new();
    for &(version, correction) in selections {
        if corrections.insert(version, correction).is_some() {
            return Err(KabiPayError::Validation("duplicate policy correction selection".into()));
        }
    }
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,effective_from,mode,rate FROM leave_policy_effective_version WHERE tenant_id=$1 AND leave_type_id=$2 AND effective_from<=make_date($3,12,31) ORDER BY effective_from",[tenant.into(),leave_type.into(),year.into()])).await?;
    let mut monthly = Vec::new();
    let mut annual = std::collections::HashMap::new();
    for row in rows {
        let version: Uuid = row.try_get("", "id")?;
        let mode: String = row.try_get("", "mode")?;
        let mut rate: Decimal = row.try_get("", "rate")?;
        if let Some(correction) = corrections.remove(&version) {
            let selected=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                "SELECT id,mode,rate,applicable_to FROM leave_policy_history_correction WHERE tenant_id=$1 AND leave_type_id=$2 AND original_version_id=$3 AND id=$4",[tenant.into(),leave_type.into(),version.into(),correction.into()])).await?.ok_or_else(||KabiPayError::Validation("reviewed policy correction is missing".into()))?;
            if selected.try_get::<Uuid>("", "id")? != correction || selected.try_get::<String>("", "mode")? != mode || selected.try_get::<String>("", "applicable_to")? != "ALL" {
                return Err(KabiPayError::Conflict("policy correction changed or is unsupported; refresh review".into()));
            }
            rate = selected.try_get("", "rate")?;
        }
        if mode == "MONTHLY" {
            monthly.push(EffectiveMonthlyPolicy { id: version, effective_from: row.try_get("", "effective_from")?, monthly_rate: rate });
        } else if mode == "ANNUAL" {
            annual.insert(version, rate);
        }
    }
    if !corrections.is_empty() { return Err(KabiPayError::Validation("policy correction does not belong to this history".into())); }
    if original.is_empty() { return Ok(original); }
    if let Some(rate) = annual.get(&original[0].policy_version_id) {
        return Ok(vec![HistoricalPeriod { start: original[0].start, policy_version_id: original[0].policy_version_id, earned: *rate }]);
    }
    monthly_periods(joining, through, year, &monthly)
}

/// Applied corrections stay bound to their reviewed revision. A newer global
/// review never changes another employee without that employee's own review.
pub async fn load_employee_periods(
    tx: &sea_orm::DatabaseTransaction, tenant: Uuid, employee: Uuid, leave_type: Uuid,
    joining: NaiveDate, through: NaiveDate, year: i32,
) -> KabiPayResult<Vec<HistoricalPeriod>> {
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT DISTINCT ON (p.original_version_id) p.original_version_id,p.corrected_policy_id FROM leave_history_correction_policy p JOIN leave_history_correction b ON b.tenant_id=p.tenant_id AND b.id=p.correction_id JOIN leave_policy_history_correction c ON c.tenant_id=p.tenant_id AND c.id=p.corrected_policy_id JOIN leave_policy_effective_version v ON v.tenant_id=p.tenant_id AND v.id=p.original_version_id WHERE b.tenant_id=$1 AND b.employee_id=$2 AND b.leave_type_id=$3 AND v.effective_from<=make_date($4,12,31) ORDER BY p.original_version_id,c.revision DESC",[tenant.into(),employee.into(),leave_type.into(),year.into()])).await?;
    let pairs=rows.into_iter().map(|row|Ok((row.try_get::<Uuid>("","original_version_id")?,row.try_get::<Uuid>("","corrected_policy_id")?))).collect::<KabiPayResult<Vec<_>>>()?;
    if pairs.is_empty() { load_periods(tx,tenant,leave_type,joining,through,year).await }
    else { load_corrected_periods(tx,tenant,leave_type,joining,through,year,&pairs).await }
}
/// A period uses the latest version effective at its first employed day. Rounding
/// is cumulative within the earning year, even when the monthly rate changes.
pub fn monthly_periods(
    joining: NaiveDate,
    through: NaiveDate,
    year: i32,
    versions: &[EffectiveMonthlyPolicy],
) -> KabiPayResult<Vec<HistoricalPeriod>> {
    let half = Decimal::new(5, 1);
    let mut exact = Decimal::ZERO;
    let mut posted = Decimal::ZERO;
    let mut periods = Vec::new();
    for month in 1..=12 {
        let start = NaiveDate::from_ymd_opt(year, month, 1)
            .ok_or_else(|| KabiPayError::Validation("invalid earning year".into()))?;
        if start > through {
            break;
        }
        let end = start
            .checked_add_months(Months::new(1))
            .and_then(|d| d.pred_opt())
            .ok_or_else(|| KabiPayError::Validation("invalid earning month".into()))?;
        if end < joining {
            continue;
        }
        let first = start.max(joining);
        let selected = versions
            .iter()
            .filter(|v| v.effective_from <= first)
            .max_by_key(|v| v.effective_from)
            .ok_or_else(|| {
                KabiPayError::Validation("effective leave policy history needs review".into())
            })?;
        if selected.monthly_rate <= Decimal::ZERO {
            return Err(KabiPayError::Validation(
                "invalid historical monthly rate".into(),
            ));
        }
        let total = end.day() as i64;
        let employed = (end - first).num_days() + 1;
        let (mut a, mut b) = (total, employed);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        exact += selected.monthly_rate / Decimal::from(total / a) * Decimal::from(employed / a);
        let rounded = exact.trunc()
            + if exact.fract() >= half {
                half
            } else {
                Decimal::ZERO
            };
        periods.push(HistoricalPeriod {
            start,
            policy_version_id: selected.id,
            earned: rounded - posted,
        });
        posted = rounded;
    }
    Ok(periods)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpiryMode {
    Standard,
    ConfirmationDelayed,
}
#[derive(Debug, PartialEq, Eq)]
pub struct YearClose {
    pub carried: Decimal,
    pub expired: Decimal,
}
#[derive(Debug, PartialEq, Eq)]
pub struct YearReconciliation {
    pub earned: Decimal,
    pub expired: Decimal,
    pub carried: Decimal,
    pub released: Decimal,
}

/// Reviewed replacement inputs for one closed year. Obligations are frozen
/// separately from accrual; they must never be inferred from today's balance.
#[derive(Clone, Copy, Debug)]
pub struct CorrectionYear {
    pub year: i32,
    pub earned: Decimal,
    pub used: Decimal,
    pub reserved: Decimal,
    pub encashed: Decimal,
    /// Previously reviewed opening in the following year, excluded from the
    /// newly released carry so imported credit is not duplicated.
    pub destination_baseline: Decimal,
    pub carry_enabled: bool,
    pub cap: Option<Decimal>,
    pub mode: ExpiryMode,
}

/// Locked current balance and live encashment reservations. Historical
/// corrections are only applied if the complete current balance still agrees.
#[derive(Clone, Copy, Debug)]
pub struct CorrectionBalance {
    pub entitled: Decimal,
    pub carried: Decimal,
    pub used: Decimal,
    pub pending: Decimal,
    pub encashed: Decimal,
    pub available: Decimal,
    pub held: Decimal,
}

impl CorrectionBalance {
    pub fn corrected(self, entitlement_delta: Decimal, carry_delta: Decimal) -> KabiPayResult<Decimal> {
        for amount in [self.entitled, self.carried, self.used, self.pending, self.encashed, self.available, self.held] {
            if amount < Decimal::ZERO || (amount.fract() != Decimal::ZERO && amount.fract() != Decimal::new(5, 1)) {
                return Err(KabiPayError::Validation("balance evidence requires nonnegative half days".into()));
            }
        }
        for delta in [entitlement_delta, carry_delta] {
            if (delta * Decimal::from(2)).fract() != Decimal::ZERO {
                return Err(KabiPayError::Validation("correction requires half-day deltas".into()));
            }
        }
        if self.entitled + self.carried - self.used - self.pending - self.encashed != self.available {
            return Err(KabiPayError::Conflict("balance changed or is inconsistent; refresh review".into()));
        }
        let after = self.available + entitlement_delta + carry_delta;
        if self.entitled + entitlement_delta < Decimal::ZERO || self.carried + carry_delta < Decimal::ZERO
            || after < self.held || ((entitlement_delta < Decimal::ZERO || carry_delta < Decimal::ZERO)
                && (self.used != Decimal::ZERO || self.pending != Decimal::ZERO || self.encashed != Decimal::ZERO)) {
            return Err(KabiPayError::Validation("correction could remove consumed, reserved or held credit".into()));
        }
        Ok(after)
    }
}

/// Recalculate a contiguous chain so each year receives the corrected carry
/// from its predecessor. The caller must persist all revisions and balance
/// movements in one transaction after locking the employee and balances.
pub fn replay_correction(
    opening_carry: Decimal,
    years: &[CorrectionYear],
    confirmation: NaiveDate,
) -> KabiPayResult<Vec<YearReconciliation>> {
    let mut carry = opening_carry;
    let mut previous = None;
    let mut result = Vec::with_capacity(years.len());
    for year in years {
        if previous.is_some_and(|value: i32| value.checked_add(1) != Some(year.year)) {
            return Err(KabiPayError::Validation("correction years must be consecutive and chronological".into()));
        }
        if year.encashed < Decimal::ZERO || (year.encashed.fract() != Decimal::ZERO && year.encashed.fract() != Decimal::new(5, 1)) {
            return Err(KabiPayError::Validation("encashed evidence requires nonnegative half days".into()));
        }
        if year.destination_baseline < Decimal::ZERO || (year.destination_baseline.fract() != Decimal::ZERO && year.destination_baseline.fract() != Decimal::new(5, 1)) {
            return Err(KabiPayError::Validation("destination baseline requires nonnegative half days".into()));
        }
        let mut row = reconcile_year(year.earned, carry, year.used, year.reserved + year.encashed,
            Decimal::ZERO, year.carry_enabled, year.cap, year.mode, confirmation, year.year)?;
        if year.destination_baseline > row.carried {
            return Err(KabiPayError::Validation("reviewed opening exceeds corrected carry".into()));
        }
        row.released = row.carried - year.destination_baseline;
        carry = row.carried;
        result.push(row);
        previous = Some(year.year);
    }
    Ok(result)
}

/// Inputs must come from frozen period, opening and obligation evidence.
/// Missing year-close obligations must be reviewed, never inferred as zero.
pub fn reconcile_year(
    earned: Decimal, prior_carry: Decimal, used: Decimal, reserved: Decimal, released: Decimal,
    carry_enabled: bool, cap: Option<Decimal>, mode: ExpiryMode, confirmation: NaiveDate, year: i32,
) -> KabiPayResult<YearReconciliation> {
    for amount in [earned,prior_carry,used,reserved,released] {
        if amount<Decimal::ZERO || (amount.fract()!=Decimal::ZERO && amount.fract()!=Decimal::new(5,1)) {
            return Err(KabiPayError::Validation("reconciliation evidence requires nonnegative half days".into()));
        }
    }
    if used+reserved>earned+prior_carry || released>earned {
        return Err(KabiPayError::Validation("year-close evidence is inconsistent and requires review".into()));
    }
    let close=close_year(earned+prior_carry-used-reserved,carry_enabled,cap,mode,confirmation,year)?;
    Ok(YearReconciliation {earned,expired:close.expired,carried:close.carried,released})
}
/// `available` must be the locked, reviewed year-end amount after use and
/// reservations. Capture it at close; never reconstruct it from later balances.
pub fn close_year(
    available: Decimal,
    carry_enabled: bool,
    cap: Option<Decimal>,
    mode: ExpiryMode,
    confirmation: NaiveDate,
    year: i32,
) -> KabiPayResult<YearClose> {
    let end = NaiveDate::from_ymd_opt(year, 12, 31)
        .ok_or_else(|| KabiPayError::Validation("invalid earning year".into()))?;
    if available < Decimal::ZERO
        || available.fract() != Decimal::ZERO && available.fract() != Decimal::new(5, 1)
        || cap.is_some_and(|v| {
            v < Decimal::ZERO || (v.fract() != Decimal::ZERO && v.fract() != Decimal::new(5, 1))
        })
    {
        return Err(KabiPayError::Validation(
            "year-close amounts require nonnegative half days".into(),
        ));
    }
    let carried = if mode == ExpiryMode::ConfirmationDelayed && confirmation > end {
        available
    } else if !carry_enabled {
        Decimal::ZERO
    } else {
        cap.map_or(available, |v| available.min(v))
    };
    Ok(YearClose {
        carried,
        expired: available - carried,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }
    #[test]
    fn correction_replays_closed_years_and_rejects_inconsistent_evidence() {
        let years = [
            CorrectionYear { year: 2024, earned: Decimal::new(30, 1), used: Decimal::ZERO,
                reserved: Decimal::ZERO, encashed: Decimal::ZERO, destination_baseline: Decimal::ZERO,
                carry_enabled: true, cap: Some(Decimal::ONE), mode: ExpiryMode::ConfirmationDelayed },
            CorrectionYear { year: 2025, earned: Decimal::new(20, 1), used: Decimal::ONE,
                reserved: Decimal::ZERO, encashed: Decimal::new(5, 1), destination_baseline: Decimal::new(5, 1),
                carry_enabled: true, cap: Some(Decimal::ONE), mode: ExpiryMode::Standard },
        ];
        let revised = replay_correction(Decimal::ZERO, &years, date(2026, 2, 1)).unwrap();
        assert_eq!(revised[0].carried, Decimal::new(30, 1));
        assert_eq!(revised[1].carried, Decimal::ONE);
        assert_eq!(revised[1].released, Decimal::new(5, 1));
        assert_eq!(revised[1].expired, Decimal::new(25, 1));
        assert!(replay_correction(Decimal::ZERO, &[CorrectionYear { used: Decimal::from(10), ..years[0] }], date(2026, 2, 1)).is_err());
        assert!(replay_correction(Decimal::ZERO, &[years[1], years[0]], date(2026, 2, 1)).is_err());
        assert!(replay_correction(Decimal::ZERO, &[CorrectionYear { destination_baseline: Decimal::from(4), ..years[0] }], date(2026, 2, 1)).is_err());
    }
    #[test]
    fn correction_balance_protects_consumed_encashed_and_held_days() {
        let balance = CorrectionBalance { entitled: Decimal::from(3), carried: Decimal::ONE,
            used: Decimal::ZERO, pending: Decimal::ZERO, encashed: Decimal::ZERO,
            available: Decimal::from(4), held: Decimal::new(5, 1) };
        assert_eq!(balance.corrected(Decimal::new(-5, 1), Decimal::ZERO).unwrap(), Decimal::new(35, 1));
        assert!(CorrectionBalance { encashed: Decimal::new(5, 1), available: Decimal::new(35, 1), ..balance }
            .corrected(Decimal::new(-5, 1), Decimal::ZERO).is_err());
        assert!(balance.corrected(Decimal::from(-3), Decimal::from(-1)).is_err());
        assert!(CorrectionBalance { available: Decimal::ONE, ..balance }.corrected(Decimal::ZERO, Decimal::ZERO).is_err());
    }
    #[test]
    fn monthly_history_uses_effective_version_and_requires_coverage() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let versions = [
            EffectiveMonthlyPolicy {
                id: a,
                effective_from: date(2025, 1, 1),
                monthly_rate: Decimal::new(15, 1),
            },
            EffectiveMonthlyPolicy {
                id: b,
                effective_from: date(2025, 12, 1),
                monthly_rate: Decimal::new(20, 1),
            },
        ];
        let p = monthly_periods(date(2025, 11, 15), date(2025, 12, 31), 2025, &versions).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].policy_version_id, a);
        assert_eq!(p[0].earned, Decimal::new(5, 1));
        assert_eq!(p[1].policy_version_id, b);
        assert_eq!(
            p.iter().map(|p| p.earned).sum::<Decimal>(),
            Decimal::new(25, 1)
        );
        assert!(
            monthly_periods(date(2025, 11, 15), date(2025, 12, 31), 2025, &versions[1..]).is_err()
        );
    }
    #[test]
    fn protection_defers_expiry_until_confirmation_and_standard_caps() {
        let available = Decimal::new(20, 1);
        let cap = Some(Decimal::ONE);
        assert_eq!(
            close_year(
                available,
                true,
                cap,
                ExpiryMode::Standard,
                date(2026, 2, 15),
                2025
            )
            .unwrap(),
            YearClose {
                carried: Decimal::ONE,
                expired: Decimal::ONE
            }
        );
        assert_eq!(
            close_year(
                available,
                true,
                cap,
                ExpiryMode::ConfirmationDelayed,
                date(2026, 2, 15),
                2025
            )
            .unwrap(),
            YearClose {
                carried: available,
                expired: Decimal::ZERO
            }
        );
        assert_eq!(
            close_year(
                available,
                true,
                cap,
                ExpiryMode::ConfirmationDelayed,
                date(2025, 10, 1),
                2025
            )
            .unwrap(),
            YearClose {
                carried: Decimal::ONE,
                expired: Decimal::ONE
            }
        );
    }

    #[test]
    fn multiple_closed_years_apply_each_years_policy_to_the_prior_survivor() {
        let confirmation = date(2028, 2, 1);
        let first = close_year(
            Decimal::new(30, 1),
            true,
            Some(Decimal::ONE),
            ExpiryMode::Standard,
            confirmation,
            2025,
        )
        .unwrap();
        let second = close_year(
            first.carried + Decimal::new(20, 1),
            true,
            Some(Decimal::new(15, 1)),
            ExpiryMode::Standard,
            confirmation,
            2026,
        )
        .unwrap();
        assert_eq!(
            first,
            YearClose {
                carried: Decimal::ONE,
                expired: Decimal::new(20, 1)
            }
        );
        assert_eq!(
            second,
            YearClose {
                carried: Decimal::new(15, 1),
                expired: Decimal::new(15, 1)
            }
        );
    }
    #[test]
    fn reconciliation_uses_explicit_frozen_obligations_and_rejects_inconsistent_evidence() {
        let result=reconcile_year(Decimal::new(20,1),Decimal::ZERO,Decimal::ZERO,Decimal::ZERO,Decimal::new(20,1),true,Some(Decimal::ONE),ExpiryMode::Standard,date(2026,2,15),2025).unwrap();
        assert_eq!(result,YearReconciliation{earned:Decimal::new(20,1),expired:Decimal::ONE,carried:Decimal::ONE,released:Decimal::new(20,1)});
        assert!(reconcile_year(Decimal::ONE,Decimal::ZERO,Decimal::new(20,1),Decimal::ZERO,Decimal::ONE,true,None,ExpiryMode::Standard,date(2026,2,15),2025).is_err());
    }
}
