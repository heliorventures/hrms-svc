use crate::{Action, GeneratedKind, Liability, PayableAuthority};
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub async fn lock(tx: &DatabaseTransaction, tenant: Uuid) -> KabiPayResult<()> {
    lock_authority(tx, tenant).await?;
    if tenant.is_nil() {
        return Err(KabiPayError::Unauthorised);
    }
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("employee-payables:{tenant}").into()],
    ))
    .await?;
    Ok(())
}
/// First financial lock, shared with company RBAC/account revocation.
pub async fn lock_authority(tx: &DatabaseTransaction, tenant: Uuid) -> KabiPayResult<()> {
    if tenant.is_nil() {
        return Err(KabiPayError::Unauthorised);
    }
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        [format!("company-account-admin:{tenant}").into()],
    ))
    .await?;
    Ok(())
}
pub fn signed_minor(value: Decimal) -> KabiPayResult<i64> {
    if value.normalize().scale() > 2 || value.abs() > Decimal::from(1_000_000_000_000_i64) {
        return Err(KabiPayError::Validation(
            "payable money requires at most two decimal places within the supported range".into(),
        ));
    }
    value
        .checked_mul(Decimal::from(100))
        .and_then(|v| v.to_i64())
        .ok_or_else(|| KabiPayError::Validation("payable money overflow".into()))
}
pub fn minor(value: Decimal) -> KabiPayResult<i64> {
    let minor = signed_minor(value)?;
    if minor < 0 {
        return Err(KabiPayError::Validation(
            "payable amount must not be negative".into(),
        ));
    }
    Ok(minor)
}
pub fn amount(minor: i64) -> Decimal {
    Decimal::new(minor, 2)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_database_numeric_zero_suffixes_do_not_change_money_precision() {
        assert_eq!(
            minor(Decimal::from_str_exact("1.0000").unwrap()).unwrap(),
            100
        );
        assert_eq!(
            signed_minor(Decimal::from_str_exact("-1.0000").unwrap()).unwrap(),
            -100
        );
        assert!(minor(Decimal::from_str_exact("1.0001").unwrap()).is_err());
        assert!(minor(Decimal::from_str_exact("-1.0000").unwrap()).is_err());
    }
}
pub(crate) fn hash(value: &impl Serialize) -> KabiPayResult<String> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| KabiPayError::Internal("payable evidence serialization failed".into()))?;
    Ok(hex::encode(Sha256::digest(bytes)))
}
pub(crate) fn reason(value: &str) -> KabiPayResult<()> {
    if !(5..=2000).contains(&value.trim().chars().count()) {
        return Err(KabiPayError::Validation(
            "record an audit reason between 5 and 2000 characters".into(),
        ));
    }
    Ok(())
}
pub async fn load(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    employee: Uuid,
    id: Uuid,
) -> KabiPayResult<Liability> {
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT to_jsonb(l) AS snapshot FROM employee_liability l WHERE tenant_id=$1 AND employee_id=$2 AND id=$3 AND status='APPROVED'",
        [tenant.into(),employee.into(),id.into()])).await?.ok_or_else(||KabiPayError::Forbidden("approved employee liability is unavailable in this scope".into()))?;
    serde_json::from_value(row.try_get("", "snapshot")?)
        .map_err(|_| KabiPayError::Internal("stored liability is invalid".into()))
}
pub async fn remaining(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    employee: Uuid,
    id: Uuid,
) -> KabiPayResult<i64> {
    load(db, tenant, employee, id).await?;
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT outstanding_minor FROM hrms_payable_balance_v1($1,$2,$3)",
            [tenant.into(), employee.into(), id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Internal("payable balance unavailable".into()))?;
    Ok(row.try_get("", "outstanding_minor")?)
}
pub async fn available(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    employee: Uuid,
    id: Uuid,
) -> KabiPayResult<i64> {
    load(db, tenant, employee, id).await?;
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT available_minor FROM hrms_payable_balance_v1($1,$2,$3)",
            [tenant.into(), employee.into(), id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Internal("payable balance unavailable".into()))?;
    Ok(row.try_get("", "available_minor")?)
}
pub async fn find_generated(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    employee: Uuid,
    kind: GeneratedKind,
    source: Uuid,
) -> KabiPayResult<Liability> {
    let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id FROM employee_liability WHERE tenant_id=$1 AND employee_id=$2 AND source_kind=$3 AND source_id=$4 AND status='APPROVED'",
        [tenant.into(),employee.into(),kind.wire().into(),source.into()])).await?.ok_or_else(||KabiPayError::Validation("generated payable is unavailable; legacy net-salary fallback is forbidden".into()))?;
    load(db, tenant, employee, row.try_get("", "id")?).await
}
pub(crate) async fn insert_source(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    kind: &str,
    source: Uuid,
    version: &str,
    direction: &str,
    face: i64,
    currency: &str,
    evidence: serde_json::Value,
    authority: &PayableAuthority,
) -> KabiPayResult<Liability> {
    if tenant != authority.tenant() || tenant.is_nil()
        || employee.is_nil()
        || source.is_nil()
        || face < 0
        || currency != "INR"
        || version.len() != 64
        || !matches!(direction, "PAYABLE" | "RECEIVABLE")
    {
        return Err(KabiPayError::Validation(
            "invalid liability identity, money, currency or reviewed version".into(),
        ));
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by,created_by_principal_id,authority_context) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT(tenant_id,source_kind,source_id) DO NOTHING",
        [Uuid::new_v4().into(),tenant.into(),employee.into(),kind.into(),source.into(),version.into(),direction.into(),face.into(),currency.into(),evidence.into(),authority.local_user().into(),authority.principal_id().into(),authority.context().into()])).await?;
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,source_version,amount_minor,currency FROM employee_liability WHERE tenant_id=$1 AND employee_id=$2 AND source_kind=$3 AND source_id=$4 AND status='APPROVED'",
        [tenant.into(),employee.into(),kind.into(),source.into()])).await?.ok_or_else(||KabiPayError::Conflict("liability source changed or was cancelled; reviewed compensation is required".into()))?;
    if row.try_get::<String>("", "source_version")? != version
        || row.try_get::<i64>("", "amount_minor")? != face
        || row.try_get::<String>("", "currency")? != currency
    {
        return Err(KabiPayError::Conflict("approved liability source changed; preserve the original and record a reviewed adjustment".into()));
    }
    load(tx, tenant, employee, row.try_get("", "id")?).await
}
pub async fn create_generated(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    kind: GeneratedKind,
    source: Uuid,
    employee: Uuid,
    face_minor: i64,
    evidence: serde_json::Value,
) -> KabiPayResult<Liability> {
    authority.require(&[match kind {
        GeneratedKind::Payroll => Action::PayrollGenerate,
        GeneratedKind::Fnf => Action::FnfRecovery,
    }])?;
    authority.revalidate(tx).await?;
    lock(tx, authority.tenant()).await?;
    let valid = match kind {
        GeneratedKind::Payroll => {
            "SELECT p.id FROM payslip p JOIN payslip_statement s ON s.tenant_id=p.tenant_id AND s.payslip_id=p.id JOIN payroll_review_state r ON r.tenant_id=p.tenant_id AND r.cycle_id=p.payroll_cycle_id AND r.status='APPROVED_LOCKED' WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.id=$3 AND (s.statement->'payables'->>'face_minor')::bigint=$4"
        }
        GeneratedKind::Fnf => {
            "SELECT f.id FROM fnf_settlement f JOIN fnf_financial_review r ON r.tenant_id=f.tenant_id AND r.fnf_id=f.id WHERE f.tenant_id=$1 AND r.employee_id=$2 AND f.id=$3 AND r.finalized_at IS NOT NULL AND (f.net_payable*100)=$4"
        }
    };
    if tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            valid,
            [
                authority.tenant().into(),
                employee.into(),
                source.into(),
                face_minor.into(),
            ],
        ))
        .await?
        .is_none()
    {
        return Err(KabiPayError::Validation(
            "generated payable requires its authoritative sealed financial record".into(),
        ));
    }
    let version = hash(&(kind, source, employee, face_minor, &evidence))?;
    insert_source(
        tx,
        authority.tenant(),
        employee,
        kind.wire(),
        source,
        &version,
        "PAYABLE",
        face_minor,
        "INR",
        evidence,
        authority,
    )
    .await
}
pub(crate) async fn replay(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    operation: &str,
    key: &str,
    payload: &impl Serialize,
) -> KabiPayResult<Option<serde_json::Value>> {
    if !(1..=160).contains(&key.len()) || key.trim() != key {
        return Err(KabiPayError::Validation(
            "invalid payable command key".into(),
        ));
    }
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT payload_hash,result FROM employee_liability_command WHERE tenant_id=$1 AND command_key=$2",
        [authority.tenant().into(),key.into()])).await?;
    match row {
        None => Ok(None),
        Some(row) => {
            if row.try_get::<String>("", "payload_hash")?
                != receipt_hash(authority, operation, payload)?
            {
                return Err(KabiPayError::Conflict(
                    "payable command key was reused with a changed payload".into(),
                ));
            }
            Ok(Some(row.try_get("", "result")?))
        }
    }
}
pub(crate) async fn receipt(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    operation: &str,
    key: &str,
    payload: &impl Serialize,
    result: serde_json::Value,
) -> KabiPayResult<()> {
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_liability_command(tenant_id,command_key,actor_id,operation,payload_hash,result,actor_principal_id,authority_context) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        [authority.tenant().into(),key.into(),authority.local_user().into(),operation.into(),receipt_hash(authority,operation,payload)?.into(),result.into(),authority.principal_id().into(),authority.context().into()])).await?;
    Ok(())
}

fn receipt_hash(authority: &PayableAuthority, operation: &str, payload: &impl Serialize) -> KabiPayResult<String> {
    if authority.is_organization() {
        hash(&("organization_grant", authority.local_user(), authority.principal_id(), authority.context(), operation, payload))
    } else {
        // Deliberate compatibility with existing immutable direct-local receipts.
        hash(&(authority.require_local_user()?, operation, payload))
    }
}
