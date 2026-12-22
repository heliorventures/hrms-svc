//! Requires a new, explicitly reviewed full-chain receipt; never reuse prior acceptance schemas.
#[path = "support/role_fresh.rs"]
mod owned;

use anyhow::{ensure, Context, Result};
use kabipay_common::entitlements::Entitlements;
use kabipay_employee::services::{
    employee_create::{self, EmployeeCreateCommand},
    employee_service::{NewEmployee, NewLoginAccount},
    tenant_role_lifecycle,
};
use owned::OwnedEmployee;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, Value};
use uuid::Uuid;

async fn exec(db: &DatabaseConnection, sql: &str, values: Vec<Value>) -> Result<()> {
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values)).await?;
    Ok(())
}
async fn count(db: &DatabaseConnection, sql: &str, values: Vec<Value>) -> Result<i64> {
    Ok(db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, values)).await?
        .context("count row required")?.try_get("", "n")?)
}
async fn catalogue(db: &DatabaseConnection, resource: &str, action: &str) -> Result<sea_orm::QueryResult> {
    db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,module_id FROM permission WHERE resource=$1 AND action=$2", vec![resource.into(),action.into()])).await?
        .context("required catalogue permission")
}

#[tokio::test]
#[ignore = "requires a fresh, reviewed role-delegation fullchain receipt"]
async fn public_assignment_and_provision_fail_closed() -> Result<()> {
    let fixture = OwnedEmployee::load()?;
    let tenant = OwnedEmployee::tenant(&fixture.target)?;
    let db = fixture.connect(&fixture.target, "controls_fixture").await?;
    let entitlements = Entitlements::load(&db, tenant).await?;
    for code in ["EMPLOYEE", "ATTENDANCE", "LEAVE", "PAYROLL", "EXPENSE", "TAX", "WORKFLOW", "RECRUITMENT", "LOANS"] {
        entitlements.require(code)?;
    }
    let manage = catalogue(&db, "role", "manage").await?;
    let read = catalogue(&db, "employee", "read").await?;
    let write = catalogue(&db, "employee", "write").await?;
    let manage_id: Uuid = manage.try_get("", "id")?;
    let read_id: Uuid = read.try_get("", "id")?;
    let write_id: Uuid = write.try_get("", "id")?;
    ensure!(entitlements.allows_module_id(read.try_get("", "module_id")?), "catalogue module not entitled");
    let admin = Uuid::new_v4();
    let weaker = Uuid::new_v4();
    let recipient_a = Uuid::new_v4();
    let recipient_b = Uuid::new_v4();
    let admin_role = Uuid::new_v4();
    let weak_role = Uuid::new_v4();
    let target_role = Uuid::new_v4();
    for (id, name) in [(admin,"review-admin"), (weaker,"review-weaker"), (recipient_a,"review-recipient-a"), (recipient_b,"review-recipient-b")] {
        exec(&db, "INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES($1,$2,$3,'fixture')", vec![id.into(),tenant.into(),format!("{name}-{id}").into()]).await?;
    }
    for (id, name) in [(admin_role,"review-admin"), (weak_role,"review-weak"), (target_role,"review-target")] {
        exec(&db, "INSERT INTO role(id,tenant_id,name,is_system_role,is_deleted,created_at,updated_at) VALUES($1,$2,$3,false,false,now(),now())", vec![id.into(),tenant.into(),format!("{name}-{id}").into()]).await?;
    }
    for (role, permission) in [(admin_role,manage_id),(admin_role,read_id),(admin_role,write_id),(weak_role,manage_id),(target_role,read_id)] {
        exec(&db, "INSERT INTO role_permission(role_id,permission_id) VALUES($1,$2)", vec![role.into(),permission.into()]).await?;
    }
    for (role, resource, action) in [(admin_role,"role","manage"),(admin_role,"employee","read"),(admin_role,"employee","write"),(weak_role,"role","manage")] {
        exec(&db, "INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES($1,$2,$3,$4,$5,'ALL')", vec![Uuid::new_v4().into(),tenant.into(),role.into(),resource.into(),action.into()]).await?;
    }
    for (user, role) in [(admin,admin_role),(weaker,weak_role),(recipient_b,target_role)] {
        exec(&db, "INSERT INTO user_role(user_id,role_id) VALUES($1,$2)", vec![user.into(),role.into()]).await?;
    }
    let before = kabipay_auth::rbac::load_client_authorization(&db, tenant, recipient_b).await?;
    ensure!(before.permissions.iter().any(|p| p == "employee:read") && !before.permission_scopes.contains_key("employee:read"), "Auth must actually emit the unscoped direct role permission");
    let rejected = tenant_role_lifecycle::assign_user_roles(&db,tenant,admin,recipient_a,vec![target_role],&entitlements).await.expect_err("unscoped assignment must fail");
    ensure!(matches!(&rejected, kabipay_common::KabiPayError::Forbidden(message) if message == "every role permission requires a valid scope"), "assignment failed before the scope guard: {rejected}");
    ensure!(count(&db,"SELECT count(*) AS n FROM user_role WHERE user_id=$1",vec![recipient_a.into()]).await? == 0,"assignment did not roll back");
    let employee = employee_create::create_for_actor(&db,tenant,admin,NewEmployee { employee_code:String::new(),first_name:"Fixture".into(),last_name:"Recipient".into(),date_of_joining:entitlements.business_date(),department_id:None,designation_id:None,reporting_manager_id:None,employment_type:None,status:"ACTIVE".into(),user_id:None },None,EmployeeCreateCommand { request_id:Some(Uuid::new_v4()),override_reason:None,override_authorized:false },&entitlements).await?;
    let username = format!("review-provision-{}",Uuid::new_v4().simple());
    let account = NewLoginAccount {username:username.clone(),email:None,password_hash:"fixture".into(),role_ids:vec![target_role]};
    let rejected = tenant_role_lifecycle::provision_login(&db,tenant,admin,employee.id,account,&entitlements).await.expect_err("unscoped provision must fail");
    ensure!(matches!(&rejected, kabipay_common::KabiPayError::Forbidden(message) if message == "every role permission requires a valid scope"), "provision failed before the scope guard: {rejected}");
    ensure!(count(&db,"SELECT count(*) AS n FROM \"user\" WHERE tenant_id=$1 AND username=$2",vec![tenant.into(),username.into()]).await? == 0,"provisioned user survived rollback");
    ensure!(count(&db,"SELECT count(*) AS n FROM employee WHERE id=$1 AND user_id IS NULL",vec![employee.id.into()]).await? == 1,"employee link survived rollback");
    exec(&db,"INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES($1,$2,$3,'employee','read','ALL')",vec![Uuid::new_v4().into(),tenant.into(),target_role.into()]).await?;
    let rejected = tenant_role_lifecycle::assign_user_roles(&db,tenant,weaker,recipient_a,vec![target_role],&entitlements).await.expect_err("actor without direct grant must be denied");
    ensure!(matches!(&rejected, kabipay_common::KabiPayError::Forbidden(message) if message.contains("exceeds current entitled direct delegation authority")), "weak actor failed before delegation guard: {rejected}");
    tenant_role_lifecycle::assign_user_roles(&db,tenant,admin,recipient_a,vec![target_role],&entitlements).await?;
    tenant_role_lifecycle::assign_user_roles(&db,tenant,admin,recipient_b,vec![target_role],&entitlements).await?;
    let provisioned = tenant_role_lifecycle::provision_login(&db,tenant,admin,employee.id,NewLoginAccount { username:format!("review-valid-{}",Uuid::new_v4().simple()),email:None,password_hash:"fixture".into(),role_ids:vec![target_role] },&entitlements).await?;
    let provisioned_user = provisioned.user_id.context("successful provision must link user")?;
    for user in [recipient_a,recipient_b,provisioned_user] {
        let auth = kabipay_auth::rbac::load_client_authorization(&db,tenant,user).await?;
        ensure!(auth.permissions.iter().any(|p| p == "employee:read") && auth.permission_scopes.get("employee:read").map(String::as_str) == Some("ALL"), "recipient Auth projection mismatch");
    }
    eprintln!("retained fresh public role-delegation schema {}", OwnedEmployee::schema(&fixture.target)?);
    db.close().await?;
    Ok(())
}
