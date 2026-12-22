//! Reviewed salary cash sources and signed prior-period adjustments.
use crate::{Action, Liability, PayableAuthority};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

pub async fn register_lwp(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    id: Uuid,
) -> KabiPayResult<Liability> {
    authority.require(&[Action::PayrollPrepare, Action::FnfPrepare])?;
    authority.revalidate(tx).await?;
    crate::lock(tx, authority.tenant()).await?;
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(a) AS snapshot FROM payroll_lwp_adjustment a WHERE tenant_id=$1 AND id=$2",[authority.tenant().into(),id.into()])).await?.ok_or_else(||KabiPayError::Validation("independently reviewed LWP adjustment is unavailable".into()))?;
    let snapshot: serde_json::Value = row.try_get("", "snapshot")?;
    let employee = serde_json::from_value(snapshot["employee_id"].clone())
        .map_err(|_| KabiPayError::Internal("LWP employee evidence invalid".into()))?;
    let signed = snapshot["net_signed_minor"]
        .as_i64()
        .filter(|v| *v != 0)
        .ok_or_else(|| KabiPayError::Internal("LWP assessment invalid".into()))?;
    let face = signed
        .checked_abs()
        .ok_or_else(|| KabiPayError::Validation("LWP adjustment overflow".into()))?;
    crate::store::insert_source(
        tx,
        authority.tenant(),
        employee,
        if signed > 0 {
            "LWP_REFUND"
        } else {
            "LWP_RECOVERY"
        },
        id,
        &crate::store::hash(&snapshot)?,
        if signed > 0 { "PAYABLE" } else { "RECEIVABLE" },
        face,
        "INR",
        snapshot,
        authority,
    )
    .await
}

pub async fn record_prepayment(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    employee: Uuid,
    year: i32,
    month: i32,
    amount_minor: i64,
    value_date: chrono::NaiveDate,
    account: &str,
    reference: &str,
    evidence: serde_json::Value,
    key: &str,
) -> KabiPayResult<Uuid> {
    authority.require(&[Action::PayrollPrepare])?;
    authority.revalidate(tx).await?;
    crate::lock(tx, authority.tenant()).await?;
    let account = crate::settlement::normalize_reference(account)?;
    let reference = crate::settlement::normalize_reference(reference)?;
    if employee.is_nil()
        || !(1900..=2200).contains(&year)
        || !(1..=12).contains(&month)
        || amount_minor <= 0
        || amount_minor > 100_000_000_000_000
        || evidence["evidence_reference"]
            .as_str()
            .is_none_or(|v| v.trim().len() < 5)
    {
        return Err(KabiPayError::Validation(
            "record the actual salary payment amount, period, date and evidence reference".into(),
        ));
    }
    let payload = serde_json::json!({"employee_id":employee,"year":year,"month":month,"amount_minor":amount_minor,"value_date":value_date,"account_reference":account,"external_reference":reference,"evidence":evidence});
    if let Some(v) = crate::store::replay(tx, authority, "SALARY_PREPAYMENT", key, &payload).await?
    {
        return serde_json::from_value(v)
            .map_err(|_| KabiPayError::Internal("prepayment receipt invalid".into()));
    }
    let payment = Uuid::new_v4();
    let id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability_payment(id,tenant_id,account_reference,external_reference,kind,evidence,actor_id) VALUES($1,$2,$3,$4,'SALARY_PREPAYMENT',$5,$6)",[payment.into(),authority.tenant().into(),account.into(),reference.into(),payload.clone().into(),authority.require_local_user()?.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_salary_prepayment(id,tenant_id,employee_id,year,month,payment_id,amount_minor,value_date,evidence,created_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",[id.into(),authority.tenant().into(),employee.into(),year.into(),month.into(),payment.into(),amount_minor.into(),value_date.into(),evidence.clone().into(),authority.require_local_user()?.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_advance_classification(tenant_id,id,employee_id,kind,prepayment_id,evidence,actor_id) VALUES($1,$2,$3,'ALREADY_PAID_SALARY',$2,$4,$5)",[authority.tenant().into(),id.into(),employee.into(),evidence.into(),authority.require_local_user()?.into()])).await?;
    crate::store::receipt(
        tx,
        authority,
        "SALARY_PREPAYMENT",
        key,
        &payload,
        serde_json::json!(id),
    )
    .await?;
    Ok(id)
}

pub async fn apply_prepayment(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    target: &Liability,
    prepayment: Uuid,
    applied: i64,
    overpayment: i64,
    payslip: Uuid,
) -> KabiPayResult<()> {
    authority.require(&[Action::PayrollGenerate])?;
    authority.revalidate(tx).await?;
    crate::lock(tx, authority.tenant()).await?;
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(p)||jsonb_build_object('amount_minor',p.amount_minor-COALESCE((SELECT SUM(c.amount_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0),'corrections',COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),'[]'::jsonb)) AS snapshot FROM employee_salary_prepayment p WHERE tenant_id=$1 AND employee_id=$2 AND id=$3 AND NOT EXISTS(SELECT 1 FROM employee_salary_prepayment_application a WHERE a.tenant_id=p.tenant_id AND a.prepayment_id=p.id)",[authority.tenant().into(),target.employee_id.into(),prepayment.into()])).await?.ok_or_else(||KabiPayError::Conflict("salary payment was applied to another generated payable".into()))?;
    let snapshot: serde_json::Value = row.try_get("", "snapshot")?;
    if applied < 0
        || overpayment < 0
        || snapshot["amount_minor"].as_i64().is_none_or(|value| value <= 0)
        || applied.checked_add(overpayment) != snapshot["amount_minor"].as_i64()
    {
        return Err(KabiPayError::Validation(
            "salary prepayment application does not reconcile".into(),
        ));
    }
    let debt = if overpayment > 0 {
        Some(
            crate::store::insert_source(
                tx,
                authority.tenant(),
                target.employee_id,
                "SALARY_OVERPAYMENT",
                prepayment,
                &crate::store::hash(&snapshot)?,
                "RECEIVABLE",
                overpayment,
                "INR",
                snapshot.clone(),
                authority,
            )
            .await?
            .id,
        )
    } else {
        None
    };
    if applied > 0 {
        let allocation = Uuid::new_v4();
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,owner_kind,owner_id,owner_revision,amount_minor,state,expires_at,created_by,created_by_principal_id,authority_context) VALUES($1,$2,$3,$4,$5,'PAYROLL_DRAFT',$6,1,$7,'RESERVED',NOW()+INTERVAL '24 hours',$8,$9,$10)",[allocation.into(),authority.tenant().into(),target.id.into(),target.employee_id.into(),target.source_version.clone().into(),prepayment.into(),applied.into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
        let payment: Uuid = serde_json::from_value(snapshot["payment_id"].clone())
            .map_err(|_| KabiPayError::Internal("salary payment identity invalid".into()))?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability_settlement(id,tenant_id,allocation_id,payment_id,amount_minor,actor_id,actor_principal_id,authority_context) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",[Uuid::new_v4().into(),authority.tenant().into(),allocation.into(),payment.into(),applied.into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_salary_prepayment_application(tenant_id,prepayment_id,payslip_id,applied_minor,overpayment_liability_id,actor_id,actor_principal_id,authority_context) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",[authority.tenant().into(),prepayment.into(),payslip.into(),applied.into(),debt.into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
    Ok(())
}
