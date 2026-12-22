use super::{
    employee_code_service::validate_reason, rbac_admin_service as rbac,
    tenant_role_delegation as delegation,
};
use kabipay_common::{entitlements::Entitlements, KabiPayError, KabiPayResult};
use kabipay_organization_tenant::statement;
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, TransactionTrait};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct RoleControl {
    pub id: Uuid,
    pub name: String,
    pub is_system_role: bool,
    pub revision: i64,
}
pub fn validate_role_name(name: &str) -> KabiPayResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(KabiPayError::Validation(
            "role name must contain 1-100 printable characters".into(),
        ));
    }
    Ok(name.to_owned())
}
pub fn validate_identity_change(system: bool) -> KabiPayResult<()> {
    if system {
        return Err(KabiPayError::Forbidden(
            "built-in role identities cannot be renamed or archived".into(),
        ));
    }
    Ok(())
}
pub async fn list(db: &DatabaseConnection, tenant: Uuid) -> KabiPayResult<Vec<RoleControl>> {
    db.query_all(statement("SELECT r.id,r.name,r.is_system_role,coalesce(v.revision,0) AS revision FROM role r LEFT JOIN tenant_role_revision v ON v.tenant_id=r.tenant_id AND v.role_id=r.id WHERE r.tenant_id=$1 AND NOT r.is_deleted ORDER BY r.name,r.id LIMIT 200",vec![tenant.into()])).await?
        .into_iter().map(from_row).collect()
}
fn from_row(r: sea_orm::QueryResult) -> KabiPayResult<RoleControl> {
    Ok(RoleControl {
        id: r.try_get("", "id")?,
        name: r.try_get("", "name")?,
        is_system_role: r.try_get("", "is_system_role")?,
        revision: r.try_get("", "revision")?,
    })
}
pub async fn lock_revision(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    role: Uuid,
    expected: Option<i64>,
) -> KabiPayResult<i64> {
    tx.execute(statement(
        "INSERT INTO tenant_role_revision(tenant_id,role_id) VALUES($1,$2) ON CONFLICT DO NOTHING",
        vec![tenant.into(), role.into()],
    ))
    .await?;
    let row=tx.query_one(statement("SELECT revision FROM tenant_role_revision WHERE tenant_id=$1 AND role_id=$2 FOR UPDATE",vec![tenant.into(),role.into()])).await?.ok_or_else(||KabiPayError::Internal("role revision unavailable".into()))?;
    let revision = row.try_get("", "revision")?;
    if expected.is_some_and(|value| value != revision) {
        return Err(KabiPayError::ConflictRule {
            code: "TENANT_ROLE_STALE",
            message: "role changed; reload before saving".into(),
        });
    }
    Ok(revision)
}
pub async fn revision(db: &DatabaseConnection, tenant: Uuid, role: Uuid) -> KabiPayResult<i64> {
    db.query_one(statement("SELECT coalesce(v.revision,0) AS revision FROM role r LEFT JOIN tenant_role_revision v ON v.tenant_id=r.tenant_id AND v.role_id=r.id WHERE r.tenant_id=$1 AND r.id=$2 AND NOT r.is_deleted",vec![tenant.into(),role.into()])).await?
        .ok_or_else(||KabiPayError::NotFound {entity:"role",id:role.to_string()})?.try_get("","revision").map_err(Into::into)
}

pub struct RoleAccessSnapshot {
    pub revision: i64,
    pub permissions: Vec<Uuid>,
    pub scopes: Vec<(String, String, String)>,
}
pub async fn access_snapshot(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    role: Uuid,
) -> KabiPayResult<RoleAccessSnapshot> {
    let tx = db.begin().await?;
    let result=async {
        rbac::require_fresh_direct_rbac_admin(&tx,tenant,actor).await?;
        let row=tx.query_one(statement("SELECT coalesce(v.revision,0) AS revision FROM role r LEFT JOIN tenant_role_revision v ON v.tenant_id=r.tenant_id AND v.role_id=r.id WHERE r.tenant_id=$1 AND r.id=$2 AND NOT r.is_deleted FOR SHARE OF r",vec![tenant.into(),role.into()])).await?.ok_or_else(||KabiPayError::NotFound {entity:"role",id:role.to_string()})?;
        let permissions=tx.query_all(statement("SELECT permission_id FROM role_permission WHERE role_id=$1 ORDER BY permission_id",vec![role.into()])).await?.into_iter().map(|row|row.try_get("","permission_id").map_err(KabiPayError::from)).collect::<KabiPayResult<Vec<Uuid>>>()?;
        let scopes=tx.query_all(statement("SELECT resource,action,scope_type FROM permission_scope WHERE tenant_id=$1 AND role_id=$2 ORDER BY resource,action",vec![tenant.into(),role.into()])).await?.into_iter().map(|row|Ok((row.try_get("","resource")?,row.try_get("","action")?,row.try_get("","scope_type")?))).collect::<KabiPayResult<Vec<_>>>()?;
        Ok(RoleAccessSnapshot {revision:row.try_get("","revision")?,permissions,scopes})
    }.await;
    match result {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
pub async fn audit(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    role: Option<Uuid>,
    actor: Uuid,
    operation: &str,
    reason: &str,
    snapshot: serde_json::Value,
) -> KabiPayResult<i64> {
    let revision = if let Some(role) = role {
        tx.query_one(statement("UPDATE tenant_role_revision SET revision=revision+1 WHERE tenant_id=$1 AND role_id=$2 RETURNING revision",vec![tenant.into(),role.into()])).await?
            .ok_or_else(||KabiPayError::Internal("role revision unavailable".into()))?.try_get("","revision")?
    } else {
        0_i64
    };
    tx.execute(statement("INSERT INTO tenant_role_audit(id,tenant_id,role_id,actor_id,revision,operation,reason,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        vec![Uuid::new_v4().into(),tenant.into(),role.into(),actor.into(),revision.into(),operation.into(),reason.into(),snapshot.into()])).await?;
    Ok(revision)
}
pub async fn change(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    role: Option<Uuid>,
    name: Option<String>,
    expected: Option<i64>,
    reason: String,
) -> KabiPayResult<RoleControl> {
    validate_reason(Some(&reason))?;
    let name = name.map(|name| validate_role_name(&name)).transpose()?;
    let tx = db.begin().await?;
    let result=async {
        let before=rbac::begin_role_authority_change(&tx,tenant,Some(actor)).await?;
        let mut control=if let Some(id)=role {
            let row=tx.query_one(statement("SELECT id,name,is_system_role,0::bigint AS revision FROM role WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE",vec![tenant.into(),id.into()])).await?
                .ok_or_else(||KabiPayError::NotFound {entity:"role",id:id.to_string()})?;
            let mut existing=from_row(row)?;
            validate_identity_change(existing.is_system_role)?;
            existing.revision=lock_revision(&tx,tenant,id,expected).await?;
            if name.is_none() {
                let orphan=tx.query_one(statement("SELECT EXISTS(SELECT 1 FROM \"user\" u JOIN user_role ur ON ur.user_id=u.id AND ur.role_id=$2 WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND NOT EXISTS(SELECT 1 FROM user_role other JOIN role r ON r.id=other.role_id AND r.tenant_id=$1 AND NOT r.is_deleted WHERE other.user_id=u.id AND other.role_id<>$2)) AS orphan",vec![tenant.into(),id.into()])).await?.ok_or_else(||KabiPayError::Internal("role account check unavailable".into()))?.try_get::<bool>("","orphan")?;
                if orphan {return Err(KabiPayError::Forbidden("assign another active role before archiving the last role of an active account".into()));}
                tx.execute(statement("UPDATE role SET is_deleted=true,deleted_at=now(),deleted_by=$3 WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),id.into(),actor.into()])).await?;
            } else {
                tx.execute(statement("UPDATE role SET name=$3 WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),id.into(),name.clone().into()])).await.map_err(role_error)?;
            }
            existing
        } else {
            let name=name.clone().ok_or_else(||KabiPayError::Validation("role name is required".into()))?;
            let id=Uuid::new_v4();
            tx.execute(statement("INSERT INTO role(id,tenant_id,name,is_system_role,is_deleted,created_at,updated_at) VALUES($1,$2,$3,false,false,now(),now())",vec![id.into(),tenant.into(),name.clone().into()])).await.map_err(role_error)?;
            lock_revision(&tx,tenant,id,Some(0)).await?;
            RoleControl {id,name,is_system_role:false,revision:0}
        };
        let operation=if role.is_none() {"CREATE"}else if name.is_none() {"ARCHIVE"}else{"RENAME"};
        let prior_name=control.name.clone();
        if let Some(name)=name {control.name=name;}
        control.revision=audit(&tx,tenant,Some(control.id),actor,operation,&reason,serde_json::json!({"previousName":prior_name,"name":control.name,"archived":operation=="ARCHIVE"})).await?;
        rbac::finish_role_authority_change(&tx,tenant,Some(actor),before).await?;
        tx.execute(statement("DELETE FROM user_session WHERE user_id IN(SELECT u.id FROM \"user\" u JOIN user_role ur ON ur.user_id=u.id WHERE u.tenant_id=$1 AND ur.role_id=$2)",vec![tenant.into(),control.id.into()])).await?;
        // Migration0118 role/user_role triggers invalidate assigned access tokens.
        Ok(control)
    }.await;
    match result {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
fn role_error(error: sea_orm::DbErr) -> KabiPayError {
    if error.to_string().contains("uq_role") {
        KabiPayError::ConflictRule {
            code: "TENANT_ROLE_NAME_CONFLICT",
            message: "role name is already reserved in this company".into(),
        }
    } else {
        error.into()
    }
}
pub async fn assign_user_roles(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    user: Uuid,
    roles: Vec<Uuid>,
    entitlements: &Entitlements,
) -> KabiPayResult<()> {
    rbac::require_nonempty_role_assignment(&roles)?;
    let tx = db.begin().await?;
    let outcome = async {
        rbac::require_fresh_direct_rbac_admin(&tx, tenant, actor).await?;
        let roles = rbac::validated_active_role_ids(&tx, tenant, &roles).await?;
        delegation::validate_role_catalogue(&tx, tenant, &roles, entitlements).await?;
        let scopes = delegation::role_scopes(&tx, tenant, &roles).await?;
        delegation::validate_for_recipients(&tx, tenant, actor, &scopes, &[user], entitlements)
            .await?;
        rbac::guard_account_change(&tx, tenant, user, actor == user, Some(&roles), None).await?;
        rbac::replace_user_roles_in_transaction(&tx, tenant, user, &roles).await?;
        audit(
            &tx,
            tenant,
            None,
            actor,
            "ASSIGN",
            "Employee role assignment",
            serde_json::json!({"userId":user,"roleIds":roles}),
        )
        .await?;
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => {
            tx.commit().await?;
            Ok(())
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

pub async fn provision_login(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    employee: Uuid,
    account: super::employee_service::NewLoginAccount,
    entitlements: &Entitlements,
) -> KabiPayResult<crate::entities::d0007_employee_core::employee::Model> {
    let roles = account.role_ids.clone();
    let tx = db.begin().await?;
    let outcome = async {
        rbac::require_fresh_direct_rbac_admin(&tx, tenant, actor).await?;
        let result =
            super::employee_service::provision_login_in_transaction(&tx, tenant, employee, account)
                .await?;
        delegation::validate_role_catalogue(&tx, tenant, &roles, entitlements).await?;
        let scopes = delegation::role_scopes(&tx, tenant, &roles).await?;
        let user = result
            .user_id
            .ok_or_else(|| KabiPayError::Internal("provisioned login link unavailable".into()))?;
        delegation::validate_for_recipients(&tx, tenant, actor, &scopes, &[user], entitlements)
            .await?;
        audit(
            &tx,
            tenant,
            None,
            actor,
            "ASSIGN",
            "Employee login role assignment",
            serde_json::json!({"userId":user,"roleIds":roles}),
        )
        .await?;
        Ok(result)
    }
    .await;
    match outcome {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_role_identity_requires_bounded_name_and_protects_system_roles() {
        assert_eq!(
            validate_role_name("  Team Approver  ").unwrap(),
            "Team Approver"
        );
        assert!(validate_role_name(" ").is_err());
        assert!(validate_role_name(&"x".repeat(101)).is_err());
        assert!(validate_identity_change(true).is_err());
        assert!(validate_identity_change(false).is_ok());
    }
}
