use super::has_configure_authority;
use crate::{client_sessions::repository::one, rbac};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, FromQueryResult,
    Statement, TransactionTrait,
};
use uuid::Uuid;

#[derive(FromQueryResult)]
struct Account {
    is_active: bool,
    is_deleted: bool,
    must_change_password: bool,
}
#[derive(FromQueryResult)]
struct Employment {
    is_deleted: bool,
    status: String,
}

/// The same lock used by company RBAC/account administration serializes absent policies
/// and prevents a concurrent authority change between reload and policy/audit commit.
pub async fn authorized_transaction(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
) -> KabiPayResult<DatabaseTransaction> {
    let tx = db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        vec![format!("company-account-admin:{tenant}").into()],
    ))
    .await?;
    let account = one::<Account,_>(&tx,"SELECT is_active,is_deleted,must_change_password FROM \"user\" WHERE tenant_id=$1 AND id=$2 FOR SHARE",vec![tenant.into(),actor.into()]).await?.ok_or(KabiPayError::Unauthorised)?;
    if !account.is_active || account.is_deleted || account.must_change_password {
        return Err(KabiPayError::Unauthorised);
    }
    let linked = tx
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT is_deleted,status FROM employee WHERE tenant_id=$1 AND user_id=$2 FOR SHARE",
            vec![tenant.into(), actor.into()],
        ))
        .await?;
    let employees = linked
        .iter()
        .map(|row| Employment::from_query_result(row, ""))
        .collect::<Result<Vec<_>, _>>()?;
    if !employment_eligible(&employees) {
        return Err(KabiPayError::Unauthorised);
    }
    let authorization = rbac::load_client_authorization(&tx, tenant, actor).await?;
    if !has_configure_authority(&authorization) {
        return Err(KabiPayError::Forbidden(
            "session_policy:configure with explicit ALL scope required".into(),
        ));
    }
    Ok(tx)
}

fn employment_eligible(rows: &[Employment]) -> bool {
    rows.is_empty()
        || rows.len() == 1
            && !rows[0].is_deleted
            && matches!(rows[0].status.as_str(), "ACTIVE" | "PROBATION" | "ON_LEAVE")
}
