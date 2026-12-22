use crate::{
    store, Action, GeneratedKind, Liability, Owner, OwnerKind, PayableAuthority, Reservation,
    Selection,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

fn draft_action(owner: &Owner) -> Action {
    match owner.kind {
        OwnerKind::PayrollDraft => Action::PayrollPrepare,
        OwnerKind::FnfDraft => Action::FnfPrepare,
        OwnerKind::FnfCash => Action::FnfCashSettle,
        OwnerKind::SalaryPaymentRefund => Action::SalaryPaymentRefund,
        OwnerKind::BankBatch => Action::BankPrepare,
        OwnerKind::ExpenseDirect => Action::ExpensePay,
    }
}
fn validate_owner(owner: &Owner) -> KabiPayResult<()> {
    if owner.id.is_nil() || owner.revision <= 0 {
        return Err(KabiPayError::Validation(
            "invalid payable allocation owner/revision".into(),
        ));
    }
    Ok(())
}
pub async fn reserve(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    owner: &Owner,
    selections: &[Selection],
    key: &str,
) -> KabiPayResult<Vec<Reservation>> {
    validate_owner(owner)?;
    authority.require(&[draft_action(owner)])?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    if selections.len() > 2000 {
        return Err(KabiPayError::Validation(
            "payable selection exceeds 2000 sources; split and review the allocation".into(),
        ));
    }
    let payload = (owner, selections);
    if let Some(result) = store::replay(tx, authority, "RESERVE", key, &payload).await? {
        return serde_json::from_value(result).map_err(|_| {
            KabiPayError::Internal("stored payable reservation receipt is invalid".into())
        });
    }
    let mut ids = std::collections::HashSet::new();
    let mut result = Vec::new();
    for selection in selections {
        if selection.amount_minor <= 0 || !ids.insert(selection.liability_id) {
            return Err(KabiPayError::Validation(
                "select each approved source once with a positive amount".into(),
            ));
        }
        let liability = store::load(
            tx,
            authority.tenant(),
            selection.employee_id,
            selection.liability_id,
        )
        .await?;
        if liability.source_version != selection.source_version || liability.currency != "INR" {
            return Err(KabiPayError::Conflict(
                "payable source revision/currency changed; review again".into(),
            ));
        }
        if owner.kind == OwnerKind::BankBatch
            && (!matches!(liability.source_kind.as_str(), "PAYROLL" | "FNF")
                || liability.direction != "PAYABLE")
        {
            return Err(KabiPayError::Forbidden(
                "bank payments require a generated positive employee payable".into(),
            ));
        }
        if owner.kind == OwnerKind::ExpenseDirect
            && (liability.source_kind != "EXPENSE_ACTUAL" || liability.direction != "PAYABLE")
        {
            return Err(KabiPayError::Forbidden(
                "expense payment cannot settle a different source".into(),
            ));
        }
        if owner.kind == OwnerKind::SalaryPaymentRefund
            && (liability.source_kind != "SALARY_PAYMENT_REFUND"
                || liability.source_id != owner.id
                || owner.revision != 1
                || liability.direction != "PAYABLE")
        {
            return Err(KabiPayError::Forbidden(
                "refund payment requires its exact salary correction payable".into(),
            ));
        }
        if liability.source_kind == "SALARY_PAYMENT_REFUND"
            && !matches!(owner.kind, OwnerKind::SalaryPaymentRefund | OwnerKind::FnfDraft)
        {
            return Err(KabiPayError::Forbidden(
                "salary payment refund requires its dedicated payment route or FNF review".into(),
            ));
        }
        if owner.kind == OwnerKind::FnfCash {
            let issued = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
                "SELECT s.fnf_id FROM fnf_statement s JOIN fnf_review_stage r ON r.tenant_id=s.tenant_id AND r.fnf_id=s.fnf_id AND r.revision=s.revision AND r.fingerprint=s.fingerprint AND r.status='GENERATED' WHERE s.tenant_id=$1 AND s.fnf_id=$2 AND s.revision=$3::integer AND r.employee_id=$4 AND s.fingerprint=$5",
                [authority.tenant().into(), owner.id.into(), owner.revision.into(), selection.employee_id.into(), liability.evidence["fingerprint"].as_str().unwrap_or("").into()])).await?;
            if issued.is_none()
                || liability.source_kind != "FNF"
                || liability.source_id != owner.id
                || liability.direction != "PAYABLE"
                || liability.amount_minor <= 0
                || liability.evidence["revision"].as_i64() != Some(i64::from(owner.revision))
            {
                return Err(KabiPayError::Forbidden(
                    "cash payment requires the exact issued FNF payable and revision".into(),
                ));
            }
        }
        if store::available(
            tx,
            authority.tenant(),
            selection.employee_id,
            selection.liability_id,
        )
        .await?
            < selection.amount_minor
        {
            return Err(KabiPayError::Conflict(
                "approved liability is already reserved, transferred or settled by another route"
                    .into(),
            ));
        }
        let id = Uuid::new_v4();
        let state = if owner.kind == OwnerKind::BankBatch {
            "PAYMENT_HELD"
        } else {
            "RESERVED"
        };
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,owner_kind,owner_id,owner_revision,amount_minor,state,expires_at,created_by,created_by_principal_id,authority_context) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,CASE WHEN $10='RESERVED' THEN NOW()+INTERVAL '24 hours' END,$11,$12,$13)",
            [id.into(),authority.tenant().into(),liability.id.into(),selection.employee_id.into(),selection.source_version.clone().into(),owner.kind.wire().into(),owner.id.into(),owner.revision.into(),selection.amount_minor.into(),state.into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
        result.extend(verify_reservations(tx, authority.tenant(), owner, &[id]).await?);
    }
    let value = serde_json::to_value(&result)
        .map_err(|_| KabiPayError::Internal("payable reservation serialization failed".into()))?;
    store::receipt(tx, authority, "RESERVE", key, &payload, value).await?;
    Ok(result)
}
pub async fn reserve_payment(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    owner: &Owner,
    selections: &[Selection],
    key: &str,
) -> KabiPayResult<Vec<Reservation>> {
    if owner.kind != OwnerKind::BankBatch {
        return Err(KabiPayError::Forbidden(
            "bank reservation requires a bank batch owner".into(),
        ));
    }
    reserve(tx, authority, owner, selections, key).await
}
pub async fn verify_reservations(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    owner: &Owner,
    ids: &[Uuid],
) -> KabiPayResult<Vec<Reservation>> {
    validate_owner(owner)?;
    if tenant.is_nil()
        || ids.len() > 2000
        || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
    {
        return Err(KabiPayError::Unauthorised);
    }
    let mut result = Vec::new();
    for id in ids {
        let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT a.id,a.liability_id,a.employee_id,a.source_version,a.amount_minor,a.expires_at,l.currency FROM employee_liability_allocation a JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id AND l.employee_id=a.employee_id AND l.source_version=a.source_version AND l.status='APPROVED' WHERE a.tenant_id=$1 AND a.owner_kind=$2 AND a.owner_id=$3 AND a.owner_revision=$4 AND a.id=$5 AND (a.state='PAYMENT_HELD' OR (a.state='RESERVED' AND a.expires_at>NOW()))",
            [tenant.into(),owner.kind.wire().into(),owner.id.into(),owner.revision.into(),(*id).into()])).await?.ok_or_else(||KabiPayError::Conflict("source reservation expired, changed or belongs to another run; recalculate and approve again".into()))?;
        result.push(Reservation {
            id: row.try_get("", "id")?,
            liability_id: row.try_get("", "liability_id")?,
            employee_id: row.try_get("", "employee_id")?,
            source_version: row.try_get("", "source_version")?,
            amount_minor: row.try_get("", "amount_minor")?,
            currency: row.try_get("", "currency")?,
            expires_at: row.try_get("", "expires_at")?,
        });
    }
    Ok(result)
}
pub async fn commit_transfer(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    owner: &Owner,
    ids: &[Uuid],
    target: &Liability,
) -> KabiPayResult<()> {
    let (action, kind) = match owner.kind {
        OwnerKind::PayrollDraft => (Action::PayrollGenerate, GeneratedKind::Payroll),
        OwnerKind::FnfDraft => (Action::FnfRecovery, GeneratedKind::Fnf),
        _ => {
            return Err(KabiPayError::Forbidden(
                "payment attempts do not transfer source earnings".into(),
            ));
        }
    };
    authority.require(&[action])?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    let current = store::load(tx, authority.tenant(), target.employee_id, target.id).await?;
    if current.source_kind != kind.wire() || current.direction != "PAYABLE" {
        return Err(KabiPayError::Forbidden(
            "source transfer requires the generated payable of this route".into(),
        ));
    }
    let matches_owner=match owner.kind {
        OwnerKind::PayrollDraft=>tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT p.id FROM payslip p JOIN payroll_review_state r ON r.tenant_id=p.tenant_id AND r.cycle_id=p.payroll_cycle_id AND r.revision=$4 AND r.status IN ('APPROVED_LOCKED','GENERATED') WHERE p.tenant_id=$1 AND p.id=$2 AND p.payroll_cycle_id=$3",[authority.tenant().into(),current.source_id.into(),owner.id.into(),owner.revision.into()])).await?.is_some(),
        OwnerKind::FnfDraft=>current.source_id==owner.id,
        _=>false,
    };
    if !matches_owner {
        return Err(KabiPayError::Conflict(
            "generated payable does not belong to this source owner and reviewed revision".into(),
        ));
    }
    let key = format!("transfer:{}", target.id);
    let payload = (owner, ids, target.id);
    if store::replay(tx, authority, "TRANSFER", &key, &payload)
        .await?
        .is_some()
    {
        return Ok(());
    }
    for source in verify_reservations(tx, authority.tenant(), owner, ids).await? {
        if source.employee_id != target.employee_id
            || source.currency != target.currency
            || source.liability_id == target.id
        {
            return Err(KabiPayError::Forbidden(
                "payable transfer cannot cross employee/currency or transfer to itself".into(),
            ));
        }
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE employee_liability_allocation SET state='TRANSFERRED',target_liability_id=$3,expires_at=NULL,updated_at=NOW(),updated_by=$4,updated_by_principal_id=$5,authority_context=$6 WHERE tenant_id=$1 AND id=$2 AND state='RESERVED'",
            [authority.tenant().into(),source.id.into(),target.id.into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
    }
    store::receipt(
        tx,
        authority,
        "TRANSFER",
        &key,
        &payload,
        serde_json::json!({"target":target.id}),
    )
    .await
}
pub async fn release_draft(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    owner: &Owner,
    reason: &str,
) -> KabiPayResult<()> {
    authority.require(&[draft_action(owner)])?;
    if !matches!(owner.kind, OwnerKind::PayrollDraft | OwnerKind::FnfDraft) {
        return Err(KabiPayError::Forbidden(
            "cash holds need a conclusive reconciliation outcome".into(),
        ));
    }
    store::reason(reason)?;
    authority.revalidate(tx).await?;
    store::lock(tx, authority.tenant()).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE employee_liability_allocation SET state='RELEASED',expires_at=NULL,release_reason=$5,updated_at=NOW(),updated_by=$6,updated_by_principal_id=$7,authority_context=$8 WHERE tenant_id=$1 AND owner_kind=$2 AND owner_id=$3 AND owner_revision=$4 AND state='RESERVED'",
        [authority.tenant().into(),owner.kind.wire().into(),owner.id.into(),owner.revision.into(),reason.trim().into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
    Ok(())
}
