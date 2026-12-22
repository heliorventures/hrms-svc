//! Live exact authority under the shared company account administration lock.
use kabipay_common::{
    context::{is_active_employment_status, ScopeType},
    KabiPayError, KabiPayResult,
};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait, Value,
};
use std::collections::HashMap;
use uuid::Uuid;

pub struct Authority {
    pub employee_id: Option<Uuid>,
    pub scopes: HashMap<String, ScopeType>,
}
impl Authority {
    pub fn permits(&self, code: &str, scopes: &[&str]) -> bool {
        self.scopes
            .get(code)
            .is_some_and(|scope| scopes.contains(&scope.to_wire()))
    }
    pub fn require_manage(&self) -> KabiPayResult<()> {
        if self.permits("learning:manage", &["ALL"]) {
            Ok(())
        } else {
            Err(KabiPayError::Forbidden(
                "learning:manage with exact ALL scope required".into(),
            ))
        }
    }
    pub fn require_self(&self) -> KabiPayResult<Uuid> {
        if !self.permits("learning:read", &["SELF"]) {
            return Err(KabiPayError::Forbidden(
                "learning:read with exact SELF scope required".into(),
            ));
        }
        self.employee_id.ok_or_else(|| {
            KabiPayError::Forbidden("training requires the current linked active employee".into())
        })
    }
}
pub fn sql(query: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, values)
}
pub fn unavailable() -> KabiPayError {
    KabiPayError::Conflict("training record or revision changed; refresh before retrying".into())
}
pub fn text(value: &str, maximum: usize) -> KabiPayResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > maximum
        || trimmed
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
    {
        return Err(KabiPayError::Validation(format!(
            "text must contain 1 to {maximum} characters without unsupported controls"
        )));
    }
    Ok(trimmed.to_owned())
}
pub async fn transaction(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
) -> KabiPayResult<(DatabaseTransaction, Authority)> {
    let tx = db.begin().await?;
    tx.query_one(sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        vec![format!("company-account-admin:{tenant}").into()],
    ))
    .await?;
    let authority = load(&tx, tenant, actor).await?;
    Ok((tx, authority))
}

pub async fn load(tx: &DatabaseTransaction, tenant: Uuid, actor: Uuid) -> KabiPayResult<Authority> {
    let user=tx.query_one(sql("SELECT is_active,is_deleted,must_change_password FROM \"user\" WHERE tenant_id=$1 AND id=$2 FOR SHARE",vec![tenant.into(),actor.into()])).await?.ok_or(KabiPayError::Unauthorised)?;
    if !user.try_get::<bool>("", "is_active")?
        || user.try_get::<bool>("", "is_deleted")?
        || user.try_get::<bool>("", "must_change_password")?
    {
        return Err(KabiPayError::Unauthorised);
    }
    let employees=tx.query_all(sql("SELECT id,is_deleted,status FROM employee WHERE tenant_id=$1 AND user_id=$2 ORDER BY id FOR SHARE",vec![tenant.into(),actor.into()])).await?;
    if employees.len() > 1 {
        return Err(KabiPayError::Unauthorised);
    }
    let employee_id = if let Some(row) = employees.first() {
        if row.try_get::<bool>("", "is_deleted")?
            || !is_active_employment_status(&row.try_get::<String>("", "status")?)
        {
            return Err(KabiPayError::Unauthorised);
        }
        Some(row.try_get("", "id")?)
    } else {
        None
    };
    let grants=tx.query_all(sql("SELECT p.resource,p.action,s.scope_type FROM user_role ur JOIN role r ON r.id=ur.role_id AND r.tenant_id=$1 AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope s ON s.role_id=r.id AND s.tenant_id=r.tenant_id AND lower(s.resource)=lower(p.resource) AND lower(s.action)=lower(p.action) WHERE ur.user_id=$2",vec![tenant.into(),actor.into()])).await?;
    let mut scopes: HashMap<String, ScopeType> = HashMap::new();
    for row in grants {
        let scope: String = row.try_get("", "scope_type")?;
        if let Some(candidate) = ScopeType::parse_loose(&scope) {
            let code = format!(
                "{}:{}",
                row.try_get::<String>("", "resource")?,
                row.try_get::<String>("", "action")?
            )
            .to_ascii_lowercase();
            scopes
                .entry(code)
                .and_modify(|current| {
                    if candidate.rank() > current.rank() {
                        *current = candidate;
                    }
                })
                .or_insert(candidate);
        }
    }
    Ok(Authority {
        employee_id,
        scopes,
    })
}
