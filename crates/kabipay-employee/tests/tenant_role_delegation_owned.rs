//! Role delegation checks against an explicitly guarded disposable Auth fixture.
#[path = "../../kabipay-auth/tests/support/mod.rs"]
mod support;

use kabipay_employee::services::tenant_role_delegation::{direct_grants, role_scopes, validate_delegation};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use support::{execute, owned_fixture, scalar};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires explicit owned local controls fixture manifest"]
async fn unscoped_role_permission_cannot_be_delegated() {
    let (admin, db, _schema) = owned_fixture().await;
    let tenant = Uuid::new_v4();
    let role = Uuid::new_v4();
    let permission = Uuid::new_v4();
    execute(&db, "INSERT INTO role(id,tenant_id,name) VALUES($1,$2,'fixture-role')", vec![role.into(),tenant.into()]).await;
    execute(&db, "INSERT INTO permission(id,resource,action,module_id) VALUES($1,'payroll','read',$2)", vec![permission.into(),Uuid::new_v4().into()]).await;
    execute(&db, "INSERT INTO role_permission(role_id,permission_id) VALUES($1,$2)", vec![role.into(),permission.into()]).await;
    let tx = db.begin().await.unwrap();
    assert!(role_scopes(&tx, tenant, &[role]).await.is_err(), "an unscoped permission must not be silently omitted");
    tx.rollback().await.unwrap();
    execute(&db, "INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES($1,$2,$3,'payroll','read','INVALID')", vec![Uuid::new_v4().into(),tenant.into(),role.into()]).await;
    let tx = db.begin().await.unwrap();
    assert!(role_scopes(&tx, tenant, &[role]).await.is_err(), "invalid scopes must be rejected");
    tx.rollback().await.unwrap();
    execute(&db, "UPDATE permission_scope SET scope_type='SELF' WHERE role_id=$1", vec![role.into()]).await;
    let orphan = Uuid::new_v4();
    execute(&db, "INSERT INTO role_permission(role_id,permission_id) VALUES($1,$2)", vec![role.into(),orphan.into()]).await;
    let tx = db.begin().await.unwrap();
    assert!(role_scopes(&tx, tenant, &[role]).await.is_err(), "orphaned permission references must be rejected");
    tx.rollback().await.unwrap();
    execute(&db, "DELETE FROM role_permission WHERE role_id=$1 AND permission_id=$2", vec![role.into(),orphan.into()]).await;
    let tx = db.begin().await.unwrap();
    assert_eq!(role_scopes(&tx, tenant, &[role]).await.unwrap(), vec![("payroll".into(), "read".into(), "SELF".into())]);
    tx.rollback().await.unwrap();
    let actor = Uuid::new_v4();
    let other_actor = Uuid::new_v4();
    execute(&db, "INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES($1,$2,'delegate','fixture'),($3,$2,'other','fixture')", vec![actor.into(),tenant.into(),other_actor.into()]).await;
    execute(&db, "INSERT INTO user_role(user_id,role_id) VALUES($1,$2)", vec![actor.into(),role.into()]).await;
    let requested = vec![("payroll".into(), "read".into(), "SELF".into())];
    let direct = direct_grants(&db, tenant, actor).await.unwrap();
    let absent = direct_grants(&db, tenant, other_actor).await.unwrap();
    assert!(validate_delegation(&direct, &requested, |_| true).is_ok());
    assert!(validate_delegation(&direct, &requested, |_| false).is_err());
    assert!(validate_delegation(&absent, &requested, |_| true).is_err());
    let provisional = Uuid::new_v4();
    let tx = db.begin().await.unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, "INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES($1,$2,'provisional','fixture')", vec![provisional.into(),tenant.into()])).await.unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, "DELETE FROM permission_scope WHERE role_id=$1", vec![role.into()])).await.unwrap();
    assert!(role_scopes(&tx, tenant, &[role]).await.is_err());
    tx.rollback().await.unwrap();
    assert_eq!(scalar::<i64>(&db, "SELECT count(*) AS value FROM \"user\" WHERE id=$1", vec![provisional.into()]).await, 0);
    assert_eq!(scalar::<i64>(&db, "SELECT count(*) AS value FROM permission_scope WHERE role_id=$1", vec![role.into()]).await, 1);
    db.close().await.unwrap();
    admin.close().await.unwrap();
}
