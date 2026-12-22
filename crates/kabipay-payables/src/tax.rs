//! Effective reviewed policy and source-bound taxable/exempt decisions.
use crate::{Action, PayableAuthority, expense, store};
use chrono::{Datelike, NaiveDate};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyInput {
    pub category_id: Uuid,
    pub fiscal_year: i32,
    pub effective_from: NaiveDate,
    pub effective_until: Option<NaiveDate>,
    pub jurisdiction: String,
    pub currency: String,
    pub exempt_limit_minor: i64,
    pub receipt_required: bool,
    pub policy_reference: String,
    pub legal_reference: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub revision: i32,
    #[serde(flatten)]
    pub input: PolicyInput,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecisionInput {
    pub expense_id: Uuid,
    pub policy_revision: i32,
    pub fiscal_year: i32,
    pub basis_date: NaiveDate,
    pub payment_route: String,
    pub taxable_minor: i64,
    pub exempt_minor: i64,
    pub evidence: serde_json::Value,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    pub expense_id: Uuid,
    pub revision: i32,
    pub employee_id: Uuid,
    pub category_id: Uuid,
    pub source_version: String,
    pub policy_revision: i32,
    pub fiscal_year: i32,
    pub basis_date: NaiveDate,
    pub payment_route: String,
    pub approved_minor: i64,
    pub taxable_minor: i64,
    pub exempt_minor: i64,
    pub evidence: serde_json::Value,
    pub reason: String,
    pub reviewed_by: Uuid,
}
pub async fn effective(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    category: Uuid,
    date: NaiveDate,
    fiscal_year: i32,
) -> KabiPayResult<Option<Policy>> {
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
  "SELECT to_jsonb(p) AS snapshot FROM expense_tax_policy p WHERE tenant_id=$1 AND category_id=$2 AND fiscal_year=$3 AND effective_from<=$4 AND (effective_until IS NULL OR effective_until>=$4) ORDER BY revision DESC LIMIT 1",
  [tenant.into(),category.into(),fiscal_year.into(),date.into()])).await?;
    row.map(|r| {
        serde_json::from_value(r.try_get::<serde_json::Value>("", "snapshot")?)
            .map_err(|_| KabiPayError::Internal("stored expense tax policy is invalid".into()))
    })
    .transpose()
}
/// Prior issued/cash shares stay frozen when the still-outstanding remainder is reviewed again.
pub async fn committed_split(db:&impl ConnectionTrait,tenant:Uuid,liability:Uuid)->KabiPayResult<(i64,i64)> {
 let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT COALESCE(SUM(CASE WHEN a.state='TRANSFERRED' THEN t.taxable_minor ELSE t.taxable_minor::numeric*(a.settled_minor-a.reversed_minor)/a.amount_minor END),0)::bigint AS taxable,COALESCE(SUM(CASE WHEN a.state='TRANSFERRED' THEN t.exempt_minor ELSE t.exempt_minor::numeric*(a.settled_minor-a.reversed_minor)/a.amount_minor END),0)::bigint AS exempt,COUNT(*) FILTER(WHERE t.allocation_id IS NULL AND (a.state='TRANSFERRED' OR a.settled_minor>a.reversed_minor))::bigint AS unresolved FROM employee_liability_allocation a LEFT JOIN employee_liability_claim_tax t ON t.tenant_id=a.tenant_id AND t.allocation_id=a.id WHERE a.tenant_id=$1 AND a.liability_id=$2",[tenant.into(),liability.into()])).await?.ok_or(KabiPayError::Unauthorised)?;
 if row.try_get::<i64>("","unresolved")?>0{return Err(KabiPayError::Conflict("prior claim cash/transfer tax lineage needs reviewed reconciliation".into()));}
 Ok((row.try_get("","taxable")?,row.try_get("","exempt")?))
}
pub async fn publish(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    input: &PolicyInput,
    expected: i32,
) -> KabiPayResult<Policy> {
    authority.require(&[Action::ExpenseTaxConfigure])?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    for reason in [
        &input.reason,
        &input.policy_reference,
        &input.legal_reference,
    ] {
        store::reason(reason)?;
    }
    if input.jurisdiction != "IN"
        || input.currency != "INR"
        || !(1900..=2200).contains(&input.fiscal_year)
        || input.exempt_limit_minor < 0
        || input.exempt_limit_minor > 100000000000000
        || input
            .effective_until
            .is_some_and(|until| until < input.effective_from)
    {
        return Err(KabiPayError::Validation(
            "expense tax policy requires reviewed Indian INR/year/effective-date/limit settings"
                .into(),
        ));
    }
    if tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM expense_category WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted",
            [authority.tenant().into(), input.category_id.into()],
        ))
        .await?
        .is_none()
    {
        return Err(KabiPayError::Forbidden(
            "expense category is outside this tenant".into(),
        ));
    }
    let current=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT COALESCE(MAX(revision),0) AS revision FROM expense_tax_policy WHERE tenant_id=$1 AND category_id=$2",[authority.tenant().into(),input.category_id.into()])).await?.ok_or(KabiPayError::Unauthorised)?.try_get::<i32>("","revision")?;
    if current != expected {
        return Err(KabiPayError::Conflict(
            "expense tax policy changed; reload before publishing".into(),
        ));
    }
    let revision = current
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("tax policy revision limit reached".into()))?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
  "INSERT INTO expense_tax_policy(tenant_id,category_id,revision,fiscal_year,effective_from,effective_until,jurisdiction,currency,exempt_limit_minor,receipt_required,policy_reference,legal_reference,reason,published_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
  [authority.tenant().into(),input.category_id.into(),revision.into(),input.fiscal_year.into(),input.effective_from.into(),input.effective_until.into(),input.jurisdiction.clone().into(),input.currency.clone().into(),input.exempt_limit_minor.into(),input.receipt_required.into(),input.policy_reference.trim().into(),input.legal_reference.trim().into(),input.reason.trim().into(),authority.require_local_user()?.into()])).await?;
    Ok(Policy {
        revision,
        input: input.clone(),
    })
}
pub async fn latest(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    expense: Uuid,
) -> KabiPayResult<Option<Decision>> {
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(d) AS snapshot FROM expense_tax_decision d WHERE tenant_id=$1 AND expense_id=$2 ORDER BY revision DESC LIMIT 1",[tenant.into(),expense.into()])).await?;
    row.map(|r| {
        serde_json::from_value(r.try_get::<serde_json::Value>("", "snapshot")?)
            .map_err(|_| KabiPayError::Internal("stored expense tax decision is invalid".into()))
    })
    .transpose()
}
pub async fn decide(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    input: &DecisionInput,
    expected: i32,
) -> KabiPayResult<Decision> {
    authority.require(&[Action::ExpenseTaxReview])?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    store::reason(&input.reason)?;
    if !matches!(input.payment_route.as_str(), "PAYROLL" | "DIRECT" | "FNF")
        || input.fiscal_year != input.basis_date.year() - i32::from(input.basis_date.month() < 4)
    {
        return Err(KabiPayError::Validation(
            "choose an explicit settlement route and matching tax year/date".into(),
        ));
    }
    let source = expense::register_approved(tx, authority, input.expense_id).await?;
    let category = source.evidence["category_id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or(KabiPayError::Unauthorised)?;
    let policy = effective(
        tx,
        authority.tenant(),
        category,
        input.basis_date,
        input.fiscal_year,
    )
    .await?
    .ok_or_else(|| {
        KabiPayError::Validation(
            "publish an effective reviewed tax policy for this category and payment year".into(),
        )
    })?;
    if policy.revision != input.policy_revision {
        return Err(KabiPayError::Conflict(
            "effective tax policy changed; review the current version".into(),
        ));
    }
    let current = latest(tx, authority.tenant(), input.expense_id)
        .await?
        .map_or(0, |d| d.revision);
    if expected != current {
        return Err(KabiPayError::Conflict(
            "expense tax decision changed; reload".into(),
        ));
    }
    let cap=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
  "WITH latest AS (SELECT DISTINCT ON (expense_id) expense_id,employee_id,category_id,fiscal_year,exempt_minor FROM expense_tax_decision WHERE tenant_id=$1 AND expense_id<>$5 ORDER BY expense_id,revision DESC), committed AS (SELECT l.source_id AS expense_id,d.employee_id,d.category_id,d.fiscal_year,COALESCE(SUM(CASE WHEN a.state='TRANSFERRED' THEN t.exempt_minor ELSE t.exempt_minor::numeric*(a.settled_minor-a.reversed_minor)/a.amount_minor END),0)::bigint AS exempt,COUNT(*) FILTER (WHERE t.allocation_id IS NULL OR d.expense_id IS NULL OR t.expense_id<>l.source_id OR d.employee_id<>l.employee_id)::bigint AS unresolved FROM employee_liability l JOIN employee_liability_allocation a ON a.tenant_id=l.tenant_id AND a.liability_id=l.id LEFT JOIN employee_liability_claim_tax t ON t.tenant_id=a.tenant_id AND t.allocation_id=a.id LEFT JOIN expense_tax_decision d ON d.tenant_id=t.tenant_id AND d.expense_id=t.expense_id AND d.revision=t.decision_revision WHERE l.tenant_id=$1 AND l.employee_id=$2 AND l.source_kind='EXPENSE_ACTUAL' AND (a.state='TRANSFERRED' OR a.settled_minor>a.reversed_minor) GROUP BY l.source_id,d.employee_id,d.category_id,d.fiscal_year) SELECT (COALESCE((SELECT SUM(exempt) FROM committed WHERE expense_id<>$5 AND employee_id=$2 AND category_id=$3 AND fiscal_year=$4),0)+COALESCE((SELECT SUM(GREATEST(latest.exempt_minor-COALESCE((SELECT SUM(exempt) FROM committed WHERE committed.expense_id=latest.expense_id),0),0)) FROM latest WHERE employee_id=$2 AND category_id=$3 AND fiscal_year=$4),0))::bigint AS used,COALESCE((SELECT SUM(exempt) FROM committed WHERE expense_id=$5 AND (fiscal_year<>$4 OR category_id<>$3 OR employee_id<>$2)),0)::bigint AS prior_year_credit,COALESCE((SELECT SUM(unresolved) FROM committed),0)::bigint AS unresolved",
  [authority.tenant().into(),source.employee_id.into(),category.into(),input.fiscal_year.into(),input.expense_id.into()])).await?.ok_or(KabiPayError::Unauthorised)?;
    if cap.try_get::<i64>("", "unresolved")? > 0 {
        return Err(KabiPayError::Conflict("prior claim cash/transfer tax lineage needs reviewed reconciliation".into()));
    }
    let used = cap.try_get::<i64>("", "used")?;
    let prior_year_credit = cap.try_get::<i64>("", "prior_year_credit")?;
    let remaining = policy
        .input
        .exempt_limit_minor
        .checked_sub(used)
        .filter(|v| *v >= 0)
        .unwrap_or(0)
        .checked_add(prior_year_credit)
        .ok_or_else(|| KabiPayError::Validation("claim tax cap exceeds supported range".into()))?;
    let evidenced = input.evidence["assessment_reference"]
        .as_str()
        .is_some_and(|s| s.trim().chars().count() >= 5)
        && input.evidence.to_string().len() <= 32000
        && (!policy.input.receipt_required
            || input.exempt_minor == 0
            || source.evidence["receipt_id"].as_str().is_some());
    crate::tax_math::validate_split(source.amount_minor,input.taxable_minor,input.exempt_minor,remaining,evidenced).map_err(|_|KabiPayError::Validation("taxable plus exempt must equal approved actual expense, with evidence and remaining policy exemption limit".into()))?;
    let (issued_taxable,issued_exempt)=committed_split(tx,authority.tenant(),source.id).await?;
    if issued_taxable>input.taxable_minor || issued_exempt>input.exempt_minor || (issued_taxable.checked_add(issued_exempt)==Some(source.amount_minor) && current>0) {return Err(KabiPayError::Conflict("issued or paid claim tax shares stay frozen; review only its outstanding remainder or record a compensating adjustment".into()));}
    let revision = current
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Validation("tax decision revision limit reached".into()))?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
  "INSERT INTO expense_tax_decision(tenant_id,expense_id,revision,employee_id,category_id,source_version,policy_revision,fiscal_year,basis_date,payment_route,approved_minor,taxable_minor,exempt_minor,evidence,reason,reviewed_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",
  [authority.tenant().into(),input.expense_id.into(),revision.into(),source.employee_id.into(),category.into(),source.source_version.clone().into(),input.policy_revision.into(),input.fiscal_year.into(),input.basis_date.into(),input.payment_route.clone().into(),source.amount_minor.into(),input.taxable_minor.into(),input.exempt_minor.into(),input.evidence.clone().into(),input.reason.trim().into(),authority.require_local_user()?.into()])).await?;
    latest(tx, authority.tenant(), input.expense_id)
        .await?
        .ok_or(KabiPayError::Unauthorised)
}
pub async fn reviewed(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    expense: Uuid,
    date: NaiveDate,
    fiscal_year: i32,
    route: &str,
) -> KabiPayResult<Decision> {
    let source = expense::approved_snapshot(db, tenant, expense).await?;
    let decision = latest(db, tenant, expense).await?.ok_or_else(|| {
        KabiPayError::Validation(
            "approved claim has unresolved tax classification and settlement route".into(),
        )
    })?;
    let policy = effective(db, tenant, decision.category_id, date, fiscal_year)
        .await?
        .ok_or_else(|| {
            KabiPayError::Validation(
                "no effective claim tax policy for the payroll value date/year".into(),
            )
        })?;
    if decision.source_version != store::hash(&source)?
        || decision.policy_revision != policy.revision
        || decision.fiscal_year != fiscal_year
        || decision.payment_route != route
    {
        return Err(KabiPayError::Conflict("claim source, tax year, route or effective policy changed; review classification again".into()));
    }
    Ok(decision)
}
