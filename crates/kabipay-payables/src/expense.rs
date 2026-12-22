//! Authoritative actual-claim source factory; travel estimates are never accepted.
use crate::{
    Action, Liability, Owner, OwnerKind, PayableAuthority, PaymentAmount, Selection, store,
};
use chrono::{Datelike, NaiveDate};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

pub(crate) async fn ensure_direct_tax(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    expense: Uuid,
    value_date: NaiveDate,
) -> KabiPayResult<()> {
    let decision=crate::tax::reviewed(db,tenant,expense,value_date,value_date.year()-i32::from(value_date.month()<4),"DIRECT").await?;
    if decision.taxable_minor != 0
    {
        return Err(KabiPayError::Validation("taxable reimbursement requires reviewed payroll withholding; direct unwithheld payment is unavailable".into()));
    }
    Ok(())
}

pub async fn approved_snapshot(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    expense: Uuid,
) -> KabiPayResult<serde_json::Value> {
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT jsonb_build_object('expense_id',id,'employee_id',employee_id,'category_id',expense_category_id,'claimed_amount',amount::text,'approved_amount',approved_amount::text,'currency',currency,'expense_date',expense_date,'title',title,'approved_by',approved_by,'receipt_id',receipt_file_storage_id,'travel_request_id',travel_request_id,'status',status) AS snapshot,payment_status FROM expense WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted AND status IN ('APPROVED','PARTIAL_APPROVED') AND approved_amount>0 AND approved_by IS NOT NULL",
        [tenant.into(),expense.into()])).await?.ok_or_else(||KabiPayError::Validation("only a financially approved actual expense claim is a payable; trip estimates and pending claims are unavailable".into()))?;
    if row.try_get::<String>("", "payment_status")? == "PAID" {
        let known=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM employee_liability WHERE tenant_id=$1 AND source_kind='EXPENSE_ACTUAL' AND source_id=$2",[tenant.into(),expense.into()])).await?;
        if known.is_none() {
            return Err(KabiPayError::Validation("historically paid expense requires reviewed reconciliation; it cannot become another payable".into()));
        }
    }
    Ok(row.try_get("", "snapshot")?)
}
pub async fn register_approved(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    expense: Uuid,
) -> KabiPayResult<Liability> {
    authority.require(&[
        Action::ExpenseTaxReview,
        Action::ExpensePay,
        Action::PayrollPrepare,
        Action::FnfPrepare,
    ])?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    let source = approved_snapshot(tx, authority.tenant(), expense).await?;
    let employee = source["employee_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(KabiPayError::Unauthorised)?;
    let currency = source["currency"]
        .as_str()
        .ok_or(KabiPayError::Unauthorised)?;
    let face = store::minor(
        rust_decimal::Decimal::from_str_exact(
            source["approved_amount"]
                .as_str()
                .ok_or(KabiPayError::Unauthorised)?,
        )
        .map_err(|_| {
            KabiPayError::Validation("approved actual expense amount is invalid".into())
        })?,
    )?;
    let version = store::hash(&source)?;
    store::insert_source(
        tx,
        authority.tenant(),
        employee,
        "EXPENSE_ACTUAL",
        expense,
        &version,
        "PAYABLE",
        face,
        currency,
        source.clone(),
        authority,
    )
    .await
}

pub async fn settle_actual(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    expense: Uuid,
    paid_minor: i64,
    reference: &str,
    value_date: NaiveDate,
    proof: serde_json::Value,
    key: &str,
) -> KabiPayResult<Vec<Uuid>> {
    authority.require(&[Action::ExpensePay])?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    let source = register_approved(tx, authority, expense).await?;
    let decision = crate::tax::reviewed(
        tx,
        authority.tenant(),
        expense,
        value_date,
        value_date.year() - i32::from(value_date.month() < 4),
        "DIRECT",
    )
    .await?;
    if decision.taxable_minor != 0 {
        return Err(KabiPayError::Validation("taxable actual expense requires payroll withholding; direct unwithheld payment is unavailable".into()));
    }
    if proof["evidence_reference"]
        .as_str()
        .is_none_or(|s| s.trim().chars().count() < 5)
    {
        return Err(KabiPayError::Validation(
            "record actual cash payment evidence and value date".into(),
        ));
    }
    let reference = crate::settlement::normalize_reference(reference)?;
    let digest = store::hash(&(authority.tenant(), expense, &reference))?;
    let id = Uuid::parse_str(&digest[..32])
        .map_err(|_| KabiPayError::Internal("payment command identity failed".into()))?;
    let owner = Owner {
        kind: OwnerKind::ExpenseDirect,
        id,
        revision: 1,
    };
    let selection = Selection {
        liability_id: source.id,
        employee_id: source.employee_id,
        source_version: source.source_version,
        amount_minor: paid_minor,
    };
    let allocations = crate::reserve(
        tx,
        authority,
        &owner,
        &[selection],
        &format!("{key}:reserve"),
    )
    .await?;
    for allocation in &allocations {tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability_claim_tax(tenant_id,allocation_id,expense_id,decision_revision,taxable_minor,exempt_minor,snapshot) VALUES($1,$2,$3,$4,0,$5,$6) ON CONFLICT(tenant_id,allocation_id) DO NOTHING",[authority.tenant().into(),allocation.id.into(),expense.into(),decision.revision.into(),allocation.amount_minor.into(),serde_json::to_value(&decision).map_err(|_|KabiPayError::Internal("claim cash tax evidence serialization failed".into()))?.into()])).await?;}
    let items = allocations
        .iter()
        .map(|r| PaymentAmount {
            allocation_id: r.id,
            amount_minor: r.amount_minor,
        })
        .collect::<Vec<_>>();
    crate::settle_payment(tx,authority,&owner,&items,"EXPENSE-DIRECT",&reference,serde_json::json!({"value_date":value_date,"expense_id":expense,"tax_decision_revision":decision.revision,"source_evidence":proof}),key).await
}

pub async fn summary(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    expense: Uuid,
) -> KabiPayResult<serde_json::Value> {
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
  "SELECT l.id,l.employee_id,l.amount_minor,COALESCE(SUM(a.amount_minor) FILTER(WHERE a.state='TRANSFERRED'),0)::bigint AS transferred_minor,COALESCE(SUM(a.settled_minor-a.reversed_minor),0)::bigint AS direct_paid_minor FROM employee_liability l LEFT JOIN employee_liability_allocation a ON a.tenant_id=l.tenant_id AND a.liability_id=l.id WHERE l.tenant_id=$1 AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=$2 GROUP BY l.id,l.employee_id,l.amount_minor",
  [tenant.into(),expense.into()])).await?;
    let decision = crate::tax::latest(db, tenant, expense).await?;
    let Some(row) = row else {
        return Ok(serde_json::json!({"registered":false,"classification":decision}));
    };
    let id = row.try_get::<Uuid>("", "id")?;
    let employee = row.try_get::<Uuid>("", "employee_id")?;
    let transferred = row.try_get::<i64>("", "transferred_minor")?;
    let links=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
  "SELECT target.source_kind,a.amount_minor FROM employee_liability_allocation a JOIN employee_liability target ON target.tenant_id=a.tenant_id AND target.id=a.target_liability_id WHERE a.tenant_id=$1 AND a.liability_id=$2 AND a.state='TRANSFERRED' ORDER BY a.created_at,a.id",
  [tenant.into(),id.into()])).await?.into_iter().map(|r|Ok(serde_json::json!({"kind":r.try_get::<String>("","source_kind")?,"allocated_minor":r.try_get::<i64>("","amount_minor")?}))).collect::<KabiPayResult<Vec<_>>>()?;
    Ok(
        serde_json::json!({"registered":true,"liability_id":id,"approved_minor":row.try_get::<i64>("","amount_minor")?,"outstanding_minor":store::remaining(db,tenant,employee,id).await?,"available_minor":store::available(db,tenant,employee,id).await?,"transferred_minor":transferred,"direct_paid_minor":row.try_get::<i64>("","direct_paid_minor")?,"generated_payables":links,"classification":decision}),
    )
}
