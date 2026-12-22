//! Transaction-scoped revalidation for probation actions.
use kabipay_common::{
    client_data_scope::resolve_employee_scope_filter_with_connection,
    context::{ClientViewerEmployee, ScopeType},
    KabiPayError, KabiPayResult,
};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

/// Find a currently valid, independently authorized delegation using its recorded scope.
/// The caller still authenticates the exact probation HOD permission at the request boundary.
pub async fn current_delegation(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    case_id: Uuid,
    actor: Uuid,
    today: chrono::NaiveDate,
) -> KabiPayResult<Option<(Uuid, ScopeType, Uuid)>> {
    let rows = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres, r#"
        SELECT d.id,d.delegate_scope,c.employee_id,c.hod_user_id,c.hod_scope
        FROM probation_case_revision c
        JOIN probation_hod_delegation d ON d.tenant_id=c.tenant_id AND d.case_revision_id=c.id
          AND d.delegator_user_id=c.hod_user_id
        JOIN employee e ON e.tenant_id=c.tenant_id AND e.id=c.employee_id AND NOT e.is_deleted
        JOIN department department ON department.tenant_id=e.tenant_id AND department.id=e.department_id AND NOT department.is_deleted
        JOIN employee head ON head.tenant_id=e.tenant_id AND head.id=department.head_employee_id AND head.id=c.hod_employee_id AND NOT head.is_deleted AND head.status IN ('ACTIVE','PROBATION','ON_LEAVE')
        JOIN "user" head_user ON head_user.tenant_id=head.tenant_id AND head_user.id=head.user_id AND head_user.id=c.hod_user_id AND head_user.is_active AND NOT head_user.is_deleted
        WHERE c.tenant_id=$1 AND c.id=$2 AND c.state='HOD_REVIEW' AND d.delegate_user_id=$3
          AND c.hod_user_id<>$3 AND c.created_by IS DISTINCT FROM $3
          AND d.valid_from<=$4 AND d.valid_through>=$4
        ORDER BY d.created_at DESC,d.id DESC FOR SHARE OF d"#,
        [tenant.into(),case_id.into(),actor.into(),today.into()])).await?;
    'candidate: for row in rows {
        let subject: Uuid = row.try_get("", "employee_id")?;
        let hod: Uuid = row.try_get("", "hod_user_id")?;
        let Some(hod_scope) = row.try_get::<Option<String>>("", "hod_scope")?.and_then(|value| ScopeType::parse_loose(&value)) else { continue };
        let Some(delegate_scope) = ScopeType::parse_loose(&row.try_get::<String>("", "delegate_scope")?) else { continue };
        for (user, scope) in [(hod, hod_scope), (actor, delegate_scope)] {
            match require_actor(tx, tenant, user, subject, "probation_hod", scope).await {
                Ok(()) => {},
                Err(KabiPayError::Forbidden(_)) => continue 'candidate,
                Err(error) => return Err(error),
            }
        }
        return Ok(Some((row.try_get("", "id")?, delegate_scope, hod)));
    }
    Ok(None)
}

/// Rechecks the exact permission/scope against current tenant grants. The caller
/// must also require that exact permission in the authenticated request.
pub async fn require_actor(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    subject: Uuid,
    permission_action: &str,
    scope: ScopeType,
) -> KabiPayResult<()> {
    if !matches!(
        permission_action,
        "probation_manage" | "probation_hod" | "probation_hr" | "probation_waive"
    ) {
        return Err(KabiPayError::Forbidden(
            "invalid probation permission".into(),
        ));
    }
    let grant = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres, r#"
        SELECT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id
        JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted
        JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id
        JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action
        WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted
          AND p.resource='employee' AND p.action=$3 AND ps.scope_type=$4
        LIMIT 1 FOR SHARE OF u,ur,r,rp,p,ps"#,
        [tenant.into(), actor.into(), permission_action.into(), scope.to_wire().into()])).await?;
    if grant.is_none() {
        return Err(KabiPayError::Forbidden(
            "current probation authority is required".into(),
        ));
    }
    let viewer = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,department_id FROM employee WHERE tenant_id=$1 AND user_id=$2 AND NOT is_deleted", [tenant.into(),actor.into()])).await?;
    let viewer = viewer
        .map(|row| -> KabiPayResult<ClientViewerEmployee> {
            Ok(ClientViewerEmployee {
                employee_id: row.try_get("", "id")?,
                department_id: row.try_get("", "department_id")?,
            })
        })
        .transpose()?;
    let subject_row = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT user_id FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted FOR UPDATE", [tenant.into(),subject.into()])).await?
        .ok_or_else(|| KabiPayError::NotFound { entity: "employee", id: subject.to_string() })?;
    if subject_row.try_get::<Option<Uuid>>("", "user_id")? == Some(actor) {
        return Err(KabiPayError::Forbidden(
            "employees cannot decide their own probation".into(),
        ));
    }
    let filter = resolve_employee_scope_filter_with_connection(tx, tenant, scope, viewer).await?;
    if !filter.allows_employee(subject) {
        return Err(KabiPayError::Forbidden(
            "employee is outside probation approval scope".into(),
        ));
    }
    Ok(())
}
