//! Current direct grants and their resolved subjects define delegation authority.
use kabipay_common::{
    client_data_scope::{resolve_employee_scope_filter_with_connection, EmployeeScopeFilter},
    context::{ClientViewerEmployee, ScopeType},
    entitlements::{permission_module, Entitlements},
    KabiPayError, KabiPayResult,
};
use kabipay_organization_tenant::statement;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub fn scope_covers(ceiling: &str, requested: &str) -> bool {
    matches!(
        (ceiling, requested),
        ("ALL", "ALL" | "DEPARTMENT" | "TEAM" | "SELF")
            | ("TEAM", "TEAM" | "SELF")
            | ("DEPARTMENT", "DEPARTMENT" | "SELF")
            | ("SELF", "SELF")
    )
}
pub fn validate_delegation(
    grants: &HashMap<String, Vec<String>>,
    scopes: &[(String, String, String)],
    entitled: impl Fn(&str) -> bool,
) -> KabiPayResult<()> {
    for (resource, action, scope) in scopes {
        let key = format!("{resource}:{action}");
        if !entitled(&key)
            || !grants
                .get(&key)
                .is_some_and(|ceilings| ceilings.iter().any(|ceiling| scope_covers(ceiling, scope)))
        {
            return Err(KabiPayError::Forbidden(format!(
                "permission {key} at {scope} exceeds current entitled direct delegation authority"
            )));
        }
    }
    Ok(())
}
pub async fn direct_grants<C: ConnectionTrait>(
    tx: &C,
    tenant: Uuid,
    actor: Uuid,
) -> KabiPayResult<HashMap<String, Vec<String>>> {
    let rows=tx.query_all(statement("SELECT DISTINCT p.resource,p.action,ps.scope_type FROM \"user\" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=$1 AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.role_id=r.id AND ps.tenant_id=$1 AND ps.resource=p.resource AND ps.action=p.action WHERE u.id=$2 AND u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND NOT u.must_change_password",vec![tenant.into(),actor.into()])).await?;
    let mut grants: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        grants
            .entry(format!(
                "{}:{}",
                row.try_get::<String>("", "resource")?,
                row.try_get::<String>("", "action")?
            ))
            .or_default()
            .push(row.try_get("", "scope_type")?);
    }
    Ok(grants)
}
pub async fn role_scopes(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    roles: &[Uuid],
) -> KabiPayResult<Vec<(String, String, String)>> {
    let rows=tx.query_all(statement("SELECT DISTINCT p.resource,p.action,ps.scope_type FROM role r JOIN role_permission rp ON rp.role_id=r.id LEFT JOIN permission p ON p.id=rp.permission_id LEFT JOIN permission_scope ps ON ps.role_id=r.id AND ps.tenant_id=$1 AND ps.resource=p.resource AND ps.action=p.action WHERE r.tenant_id=$1 AND NOT r.is_deleted AND r.id IN (SELECT value::uuid FROM jsonb_array_elements_text($2::jsonb))",vec![tenant.into(),serde_json::json!(roles).into()])).await?;
    rows.into_iter()
        .map(|r| {
            let resource: Option<String> = r.try_get("", "resource")?;
            let action: Option<String> = r.try_get("", "action")?;
            let scope: Option<String> = r.try_get("", "scope_type")?;
            match (resource, action, scope) {
                (Some(resource), Some(action), Some(scope))
                    if matches!(scope.as_str(), "ALL" | "DEPARTMENT" | "TEAM" | "SELF") =>
                {
                    Ok((resource, action, scope))
                }
                _ => Err(KabiPayError::Forbidden(
                    "every role permission requires a valid scope".into(),
                )),
            }
        })
        .collect()
}
pub async fn validate_role_catalogue(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    roles: &[Uuid],
    entitlements: &Entitlements,
) -> KabiPayResult<()> {
    entitlements.require_tenant(tenant)?;
    let rows=tx.query_all(statement("SELECT DISTINCT p.module_id FROM role r JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id WHERE r.tenant_id=$1 AND NOT r.is_deleted AND r.id IN(SELECT value::uuid FROM jsonb_array_elements_text($2::jsonb))",vec![tenant.into(),serde_json::json!(roles).into()])).await?;
    for row in rows {
        if !entitlements.allows_module_id(row.try_get("", "module_id")?) {
            return Err(KabiPayError::Forbidden(
                "role includes permissions outside the company's entitled catalogue".into(),
            ));
        }
    }
    Ok(())
}

async fn viewer(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    user: Uuid,
) -> KabiPayResult<Option<ClientViewerEmployee>> {
    let rows=tx.query_all(statement("SELECT id,department_id FROM employee WHERE tenant_id=$1 AND user_id=$2 AND NOT is_deleted",vec![tenant.into(),user.into()])).await?;
    if rows.len() != 1 {
        return Ok(None);
    }
    Ok(Some(ClientViewerEmployee {
        employee_id: rows[0].try_get("", "id")?,
        department_id: rows[0].try_get("", "department_id")?,
    }))
}
fn ids(filter: EmployeeScopeFilter) -> KabiPayResult<HashSet<Uuid>> {
    match filter {
        EmployeeScopeFilter::EmployeeIds(ids) => Ok(ids.into_iter().collect()),
        EmployeeScopeFilter::Empty => Ok(HashSet::new()),
        EmployeeScopeFilter::Unrestricted => Err(KabiPayError::Forbidden(
            "bounded delegation cannot create unrestricted subject access".into(),
        )),
    }
}
pub async fn validate_for_recipients(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    scopes: &[(String, String, String)],
    users: &[Uuid],
    entitlements: &Entitlements,
) -> KabiPayResult<()> {
    entitlements.require_tenant(tenant)?;
    let grants = direct_grants(tx, tenant, actor).await?;
    validate_delegation(&grants, scopes, |key| {
        entitlements.allows(permission_module(key))
    })?;
    // A recipient's TEAM may be outside the delegator's TEAM.
    for (resource, action, requested) in scopes {
        let key = format!("{resource}:{action}");
        let ceilings = &grants[&key];
        if ceilings.iter().any(|scope| scope == "ALL") {
            continue;
        }
        let mut allowed = HashSet::new();
        for ceiling in ceilings {
            let scope = ScopeType::parse_loose(ceiling).ok_or_else(|| {
                KabiPayError::Forbidden("invalid current delegation scope".into())
            })?;
            allowed.extend(ids(resolve_employee_scope_filter_with_connection(
                tx,
                tenant,
                scope,
                viewer(tx, tenant, actor).await?,
            )
            .await?)?);
        }
        let requested = ScopeType::parse_loose(requested)
            .ok_or_else(|| KabiPayError::Forbidden("invalid requested delegation scope".into()))?;
        for user in users {
            let target = viewer(tx, tenant, *user).await?.ok_or_else(|| {
                KabiPayError::Forbidden(
                    "bounded role grants require an unambiguous employee identity".into(),
                )
            })?;
            let subjects = ids(resolve_employee_scope_filter_with_connection(
                tx,
                tenant,
                requested,
                Some(target),
            )
            .await?)?;
            if !subjects.is_subset(&allowed) {
                return Err(KabiPayError::Forbidden(format!(
                    "{key} would grant subjects outside current delegation authority"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn role_delegation_ceiling_never_merges_team_and_department() {
        assert!(scope_covers("ALL", "TEAM"));
        assert!(scope_covers("TEAM", "SELF"));
        assert!(scope_covers("DEPARTMENT", "SELF"));
        assert!(!scope_covers("TEAM", "DEPARTMENT"));
        assert!(!scope_covers("DEPARTMENT", "TEAM"));
        assert!(!scope_covers("SELF", "ALL"));
        assert!(!scope_covers("UNKNOWN", "UNKNOWN"));
    }
    #[test]
    fn role_delegation_rejects_unentitled_and_above_ceiling_grants() {
        let grants =
            std::collections::HashMap::from([("payroll:read".into(), vec!["TEAM".into()])]);
        assert!(validate_delegation(
            &grants,
            &[("payroll".into(), "read".into(), "ALL".into())],
            |_| true
        )
        .is_err());
        assert!(validate_delegation(
            &grants,
            &[("payroll".into(), "read".into(), "TEAM".into())],
            |_| false
        )
        .is_err());
        assert!(validate_delegation(
            &grants,
            &[("payroll".into(), "read".into(), "SELF".into())],
            |_| true
        )
        .is_ok());
        assert!(validate_delegation(&grants, &[], |_| false).is_ok());
    }
}
