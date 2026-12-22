//! Leave-owned F&F entitlement hold/debit boundary; financial issuance is not cash.
use chrono::{Datelike, NaiveDate};
use kabipay_common::{KabiPayError, KabiPayResult, entitlements::Entitlements};
use kabipay_payables::{Action, Owner, OwnerKind, PayableAuthority};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub balance_id: Uuid,
    pub employee_id: Uuid,
    pub leave_type_id: Uuid,
    pub year: i32,
    pub basis_date: NaiveDate,
    pub available_half_days: i64,
    pub snapshot: Value,
    pub fingerprint: String,
}
fn invalid(message: &str) -> KabiPayError {
    KabiPayError::Validation(message.into())
}
fn hash(value: &impl Serialize) -> KabiPayResult<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(value)?)))
}
fn owner(owner: &Owner) -> KabiPayResult<()> {
    if owner.kind != OwnerKind::FnfDraft || owner.id.is_nil() || owner.revision <= 0 {
        return Err(KabiPayError::Forbidden(
            "FNF source owner is required".into(),
        ));
    }
    Ok(())
}
pub async fn quote(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    employee: Uuid,
    leave_type: Uuid,
    basis_date: NaiveDate,
    exclude: Option<&Owner>,
) -> KabiPayResult<Quote> {
    if !matches!(
        actor.action(),
        Action::FnfPrepare | Action::FnfApprove | Action::FnfRecovery
    ) {
        return Err(KabiPayError::Forbidden(
            "FNF financial authority is required for encashment".into(),
        ));
    }
    context.require_tenant(actor.tenant())?;
    context.require("LEAVE")?;
    if basis_date != context.business_date() {
        return Err(invalid(
            "Historical or future leave encashment requires an authoritative as-of balance; current balance cannot be substituted",
        ));
    }
    actor.revalidate(tx).await?;
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE",
        [actor.tenant().into(), employee.into()],
    ))
    .await?
    .ok_or_else(|| invalid("employee is unavailable for leave encashment"))?;
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT to_jsonb(b) AS snapshot FROM leave_balance b JOIN leave_type t ON t.tenant_id=b.tenant_id AND t.id=b.leave_type_id AND NOT t.is_deleted WHERE b.tenant_id=$1 AND b.employee_id=$2 AND b.leave_type_id=$3 AND b.year=$4 FOR UPDATE OF b",
        [actor.tenant().into(),employee.into(),leave_type.into(),basis_date.year().into()])).await?.ok_or_else(||invalid("current provisioned leave balance is required"))?;
    let snapshot: Value = row.try_get("", "snapshot")?;
    let balance: Uuid = serde_json::from_value(snapshot["id"].clone())
        .map_err(|_| invalid("stored leave identity is invalid"))?;
    let available = serde_json::from_value::<Decimal>(snapshot["balance_days"].clone())
        .map_err(|_| invalid("stored leave days are invalid"))?;
    for key in [
        "entitled_days",
        "carried_forward_days",
        "used_days",
        "pending_days",
        "encashed_days",
        "balance_days",
    ] {
        let value = serde_json::from_value::<Decimal>(snapshot[key].clone())
            .map_err(|_| invalid("stored leave components require reconciliation"))?;
        super::day_quantity::require_nonnegative_half_day(value, key)?;
    }
    let (exclude_id, exclude_revision) = match exclude {
        Some(value) => {
            owner(value)?;
            (Some(value.id), Some(value.revision))
        }
        None => (None, None),
    };
    let held=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT COALESCE(SUM(days),0) AS days FROM leave_encashment_reservation WHERE tenant_id=$1 AND balance_id=$2 AND state='RESERVED' AND expires_at>NOW() AND NOT(COALESCE(fnf_id=$3 AND owner_revision=$4,false))",
        [actor.tenant().into(),balance.into(),exclude_id.into(),exclude_revision.into()])).await?.ok_or_else(||invalid("leave source holds are unavailable"))?.try_get::<Decimal>("","days")?;
    let remaining = available
        .checked_sub(held)
        .filter(|v| *v >= Decimal::ZERO)
        .ok_or_else(|| invalid("leave holds exceed the current available balance"))?;
    super::day_quantity::require_nonnegative_half_day(remaining, "encashable available days")?;
    let units = remaining
        .checked_mul(Decimal::from(2))
        .and_then(|v| v.to_i64())
        .ok_or_else(|| invalid("leave quantity exceeds supported range"))?;
    let fingerprint = hash(&(
        actor.tenant(),
        employee,
        leave_type,
        basis_date,
        &snapshot,
        held,
    ))?;
    Ok(Quote {
        balance_id: balance,
        employee_id: employee,
        leave_type_id: leave_type,
        year: basis_date.year(),
        basis_date,
        available_half_days: units,
        snapshot,
        fingerprint,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn reserve(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    target: &Owner,
    reservation_id: Uuid,
    valuation: Uuid,
    version: &str,
    reviewed: &Quote,
    half_days: i64,
    reason: &str,
) -> KabiPayResult<Uuid> {
    owner(target)?;
    if actor.action() != Action::FnfPrepare {
        return Err(KabiPayError::Forbidden(
            "FNF preparation authority is required".into(),
        ));
    }
    if reservation_id.is_nil() || half_days <= 0
        || half_days > reviewed.available_half_days
        || version.len() != 64
        || reason.trim().chars().count() < 5
    {
        return Err(invalid(
            "review exact eligible encashment days and source evidence",
        ));
    }
    let current = quote(
        tx,
        actor,
        context,
        reviewed.employee_id,
        reviewed.leave_type_id,
        reviewed.basis_date,
        Some(target),
    )
    .await?;
    if &current != reviewed {
        return Err(KabiPayError::Conflict(
            "leave entitlement or another source hold changed; revalue and approve encashment"
                .into(),
        ));
    }
    let id = reservation_id;
    let days = Decimal::new(half_days, 1) * Decimal::from(5);
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO leave_encashment_reservation(tenant_id,id,balance_id,valuation_id,fnf_id,owner_revision,days,source_version,state,expires_at,created_by,updated_by,reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,'RESERVED',NOW()+INTERVAL '24 hours',$9,$9,$10)",
        [actor.tenant().into(),id.into(),reviewed.balance_id.into(),valuation.into(),target.id.into(),target.revision.into(),days.into(),version.into(),actor.require_local_user()?.into(),reason.trim().into()])).await?;
    Ok(id)
}

pub async fn release(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    target: &Owner,
    reason: &str,
) -> KabiPayResult<()> {
    owner(target)?;
    if actor.action() != Action::FnfPrepare {
        return Err(KabiPayError::Forbidden(
            "FNF preparation authority is required".into(),
        ));
    }
    if !(5..=2000).contains(&reason.trim().chars().count()) {
        return Err(invalid("record the encashment hold release reason"));
    }
    actor.revalidate(tx).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE leave_encashment_reservation SET state='RELEASED',updated_by=$4,updated_at=NOW(),reason=$5 WHERE tenant_id=$1 AND fnf_id=$2 AND owner_revision=$3 AND state='RESERVED'",[actor.tenant().into(),target.id.into(),target.revision.into(),actor.require_local_user()?.into(),reason.trim().into()])).await?;
    Ok(())
}

pub async fn verify(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    target: &Owner,
    ids: &[Uuid],
) -> KabiPayResult<()> {
    owner(target)?;
    if ids.len() > 100 {
        return Err(invalid("too many encashment sources"));
    }
    let unique = ids
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    if unique.len() != ids.len() {
        return Err(invalid("duplicate encashment source"));
    }
    for id in ids {
        tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id FROM leave_encashment_reservation WHERE tenant_id=$1 AND fnf_id=$2 AND owner_revision=$3 AND id=$4 AND state='RESERVED' AND expires_at>NOW() FOR UPDATE",[tenant.into(),target.id.into(),target.revision.into(),(*id).into()])).await?.ok_or_else(||KabiPayError::Conflict("leave encashment source hold expired or changed; recalculate the FNF draft".into()))?;
    }
    Ok(())
}

pub async fn consume(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    target: &Owner,
    ids: &[Uuid],
) -> KabiPayResult<Vec<Uuid>> {
    if actor.action() != Action::FnfRecovery {
        return Err(KabiPayError::Forbidden(
            "FNF recovery authority is required to consume entitlement".into(),
        ));
    }
    actor.revalidate(tx).await?;
    verify(tx, actor.tenant(), target, ids).await?;
    let mut debits = Vec::new();
    for id in ids {
        let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT balance_id,valuation_id,days,to_jsonb(h) AS snapshot FROM leave_encashment_reservation h WHERE tenant_id=$1 AND id=$2",[actor.tenant().into(),(*id).into()])).await?.ok_or_else(||invalid("encashment source is unavailable"))?;
        let balance: Uuid = row.try_get("", "balance_id")?;
        let valuation: Uuid = row.try_get("", "valuation_id")?;
        let days: Decimal = row.try_get("", "days")?;
        let snapshot: Value = row.try_get("", "snapshot")?;
        let debit = Uuid::new_v4();
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO leave_encashment_debit(tenant_id,id,reservation_id,balance_id,valuation_id,fnf_id,days,snapshot,actor_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",[actor.tenant().into(),debit.into(),(*id).into(),balance.into(),valuation.into(),target.id.into(),days.into(),snapshot.into(),actor.require_local_user()?.into()])).await?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE leave_encashment_reservation SET state='CONSUMED',updated_by=$3,updated_at=NOW() WHERE tenant_id=$1 AND id=$2",[actor.tenant().into(),(*id).into(),actor.require_local_user()?.into()])).await?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE leave_balance SET encashed_days=encashed_days+$3,balance_days=balance_days-$3,updated_at=NOW() WHERE tenant_id=$1 AND id=$2",[actor.tenant().into(),balance.into(),days.into()])).await?;
        debits.push(debit);
    }
    Ok(debits)
}
