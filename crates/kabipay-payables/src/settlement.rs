//! Cash evidence is separate from source transfer; partial/unknown outcomes retain holds.
use crate::{Action, ConclusiveFailure, Owner, OwnerKind, PayableAuthority, PaymentAmount, store};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

pub fn normalize_reference(value: &str) -> KabiPayResult<String> {
    let value = value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    if !(1..=160).contains(&value.len())
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -_/.:".contains(&b))
    {
        return Err(KabiPayError::Validation(
            "record a valid external payment reference (1 to 160 characters)".into(),
        ));
    }
    Ok(value)
}
fn evidence(value: &serde_json::Value) -> KabiPayResult<()> {
    if value.as_object().is_none_or(|v| v.is_empty()) || value.to_string().len() > 32000 {
        return Err(KabiPayError::Validation(
            "record bounded payment/reconciliation evidence".into(),
        ));
    }
    Ok(())
}

pub fn validate_failure_evidence(value: &serde_json::Value) -> KabiPayResult<()> {
    evidence(value)?;
    let reference = value.get("documentReference").and_then(serde_json::Value::as_str);
    if reference.is_none_or(|reference| {
        let length = reference.trim().chars().count();
        !(1..=500).contains(&length) || reference.chars().any(char::is_control)
    }) {
        return Err(KabiPayError::Validation(
            "record a conclusive evidence document reference of 1 to 500 characters".into(),
        ));
    }
    Ok(())
}
pub async fn settle_payment(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    owner: &Owner,
    payments: &[PaymentAmount],
    account_ref: &str,
    external_ref: &str,
    proof: serde_json::Value,
    key: &str,
) -> KabiPayResult<Vec<Uuid>> {
    let action = match owner.kind {
        OwnerKind::BankBatch => Action::BankReconcile,
        OwnerKind::ExpenseDirect => Action::ExpensePay,
        OwnerKind::FnfCash => Action::FnfCashSettle,
        OwnerKind::SalaryPaymentRefund => Action::SalaryPaymentRefund,
        _ => {
            return Err(KabiPayError::Forbidden(
                "generation and draft approval cannot record cash settlement".into(),
            ));
        }
    };
    authority.require(&[action])?;
    evidence(&proof)?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    let account = normalize_reference(account_ref)?;
    let reference = normalize_reference(external_ref)?;
    if payments.is_empty() || payments.len() > 2000 {
        return Err(KabiPayError::Validation(
            "cash settlement requires 1 to 2000 positive observed items".into(),
        ));
    }
    let payload = (owner, payments, &account, &reference, &proof);
    if let Some(result) = store::replay(tx, authority, "SETTLE", key, &payload).await? {
        return serde_json::from_value(result)
            .map_err(|_| KabiPayError::Internal("stored cash receipt is invalid".into()));
    }
    let payment = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_liability_payment(id,tenant_id,account_reference,external_reference,kind,evidence,actor_id) VALUES($1,$2,$3,$4,'CASH',$5,$6)",
        [payment.into(),authority.tenant().into(),account.clone().into(),reference.clone().into(),proof.clone().into(),authority.require_local_user()?.into()])).await?;
    let mut ids = std::collections::HashSet::new();
    let mut result = Vec::new();
    for item in payments {
        if item.amount_minor <= 0 || !ids.insert(item.allocation_id) {
            return Err(KabiPayError::Validation(
                "cash items must be positive and unique".into(),
            ));
        }
        let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT a.liability_id,a.employee_id,a.amount_minor-a.settled_minor AS uncollected,l.source_kind,l.source_id FROM employee_liability_allocation a JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id AND l.direction='PAYABLE' WHERE a.tenant_id=$1 AND a.owner_kind=$2 AND a.owner_id=$3 AND a.owner_revision=$4 AND a.id=$5 AND (a.state='PAYMENT_HELD' OR (a.state='RESERVED' AND a.expires_at>NOW()))",
            [authority.tenant().into(),owner.kind.wire().into(),owner.id.into(),owner.revision.into(),item.allocation_id.into()])).await?.ok_or_else(||KabiPayError::Conflict("payment attempt is not reserved for this owner; reconcile before retry".into()))?;
        if item.amount_minor > row.try_get::<i64>("", "uncollected")? {
            return Err(KabiPayError::Conflict(
                "observed settlement exceeds the remaining payment attempt".into(),
            ));
        }
        if owner.kind == OwnerKind::ExpenseDirect {
            crate::expense::ensure_direct_tax(
                tx,
                authority.tenant(),
                row.try_get("", "source_id")?,
                serde_json::from_value(proof["value_date"].clone()).map_err(|_| {
                    KabiPayError::Validation(
                        "direct settlement requires its actual observed value date".into(),
                    )
                })?,
            )
            .await?;
        }
        let id = Uuid::new_v4();
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO employee_liability_settlement(id,tenant_id,allocation_id,payment_id,amount_minor,actor_id) VALUES($1,$2,$3,$4,$5,$6)",
            [id.into(),authority.tenant().into(),item.allocation_id.into(),payment.into(),item.amount_minor.into(),authority.require_local_user()?.into()])).await?;
        result.push(id);
    }
    store::receipt(
        tx,
        authority,
        "SETTLE",
        key,
        &payload,
        serde_json::json!(result),
    )
    .await?;
    Ok(result)
}
pub async fn release_payment(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    owner: &Owner,
    ids: &[Uuid],
    outcome: ConclusiveFailure,
    reason: &str,
    proof: serde_json::Value,
    key: &str,
) -> KabiPayResult<()> {
    authority.require(&[Action::BankReconcile])?;
    if owner.kind != OwnerKind::BankBatch || ids.is_empty() || ids.len() > 2000 {
        return Err(KabiPayError::Forbidden(
            "only a bank attempt's conclusive residual hold may be released".into(),
        ));
    }
    store::reason(reason)?;
    validate_failure_evidence(&proof)?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    let payload = (owner, ids, outcome, reason, &proof);
    if store::replay(tx, authority, "RELEASE_PAYMENT", key, &payload)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let proof = serde_json::json!({"outcome":outcome,"reason":reason,"evidence":proof});
    for id in ids {
        let result=tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE employee_liability_allocation SET state='RELEASED',expires_at=NULL,release_reason=$6,release_evidence=$7,updated_at=NOW(),updated_by=$8,updated_by_principal_id=$9,authority_context=$10 WHERE tenant_id=$1 AND owner_kind=$2 AND owner_id=$3 AND owner_revision=$4 AND id=$5 AND state='PAYMENT_HELD'",
            [authority.tenant().into(),owner.kind.wire().into(),owner.id.into(),owner.revision.into(),(*id).into(),reason.trim().into(),proof.clone().into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
        if result.rows_affected() != 1 {
            return Err(KabiPayError::Conflict(
                "payment hold is no longer pending for this batch".into(),
            ));
        }
    }
    store::receipt(
        tx,
        authority,
        "RELEASE_PAYMENT",
        key,
        &payload,
        serde_json::json!({"released":ids}),
    )
    .await
}
pub async fn reverse_settlement(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    settlement: Uuid,
    amount_minor: i64,
    external_ref: &str,
    reason: &str,
    proof: serde_json::Value,
    key: &str,
) -> KabiPayResult<Uuid> {
    authority.require(&[
        Action::ExpensePay,
        Action::BankReconcile,
        Action::FnfCashSettle,
        Action::SalaryPaymentRefund,
    ])?;
    store::reason(reason)?;
    evidence(&proof)?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    if amount_minor <= 0 {
        return Err(KabiPayError::Validation(
            "reversal amount must be positive".into(),
        ));
    }
    let reference = normalize_reference(external_ref)?;
    let payload = (settlement, amount_minor, &reference, reason, &proof);
    if let Some(result) = store::replay(tx, authority, "REVERSE", key, &payload).await? {
        return serde_json::from_value(result)
            .map_err(|_| KabiPayError::Internal("stored reversal receipt is invalid".into()));
    }
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT s.allocation_id,s.amount_minor,p.account_reference,a.owner_kind,l.source_kind FROM employee_liability_settlement s JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id JOIN employee_liability_allocation a ON a.tenant_id=s.tenant_id AND a.id=s.allocation_id JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id WHERE s.tenant_id=$1 AND s.id=$2 AND s.amount_minor>0 AND (a.state IN ('SETTLED','RELEASED') OR (a.state='PAYMENT_HELD' AND a.owner_kind='BANK_BATCH' AND l.source_kind='PAYROLL' AND l.direction='PAYABLE'))",
        [authority.tenant().into(),settlement.into()])).await?.ok_or_else(||KabiPayError::Forbidden("original recorded cash settlement is unavailable".into()))?;
    if (authority.action() == Action::ExpensePay
        && row.try_get::<String>("", "owner_kind")? != "EXPENSE_DIRECT")
        || (authority.action() == Action::BankReconcile
            && row.try_get::<String>("", "owner_kind")? != "BANK_BATCH")
        || (authority.action() == Action::FnfCashSettle
            && (row.try_get::<String>("", "owner_kind")? != "FNF_CASH"
                || row.try_get::<String>("", "source_kind")? != "FNF"))
        || (authority.action() == Action::SalaryPaymentRefund
            && (row.try_get::<String>("", "owner_kind")? != "SALARY_PAYMENT_REFUND"
                || row.try_get::<String>("", "source_kind")? != "SALARY_PAYMENT_REFUND"))
    {
        return Err(KabiPayError::Forbidden(
            "this capability cannot reverse a different payment route".into(),
        ));
    }
    let payment = Uuid::new_v4();
    let reversal = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_liability_payment(id,tenant_id,account_reference,external_reference,kind,evidence,actor_id) VALUES($1,$2,$3,$4,'REVERSAL',$5,$6)",
        [payment.into(),authority.tenant().into(),row.try_get::<String>("","account_reference")?.into(),reference.clone().into(),serde_json::json!({"reason":reason,"evidence":proof}).into(),authority.require_local_user()?.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_liability_settlement(id,tenant_id,allocation_id,payment_id,amount_minor,reverses_settlement_id,actor_id) VALUES($1,$2,$3,$4,$5,$6,$7)",
        [reversal.into(),authority.tenant().into(),row.try_get::<Uuid>("","allocation_id")?.into(),payment.into(),(-amount_minor).into(),settlement.into(),authority.require_local_user()?.into()])).await?;
    store::receipt(
        tx,
        authority,
        "REVERSE",
        key,
        &payload,
        serde_json::json!(reversal),
    )
    .await?;
    Ok(reversal)
}
