//! In-app probation tasks commit with the decision and are deduplicated by case and recipient.
use super::probation_authority::require_actor;
use kabipay_common::{context::ScopeType, KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

async fn notify(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    case_id: Uuid,
    recipient: Uuid,
    kind: &str,
    title: &str,
    message: &str,
) -> KabiPayResult<()> {
    let notification = Uuid::new_v4();
    let inserted=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO probation_notification_occurrence(id,tenant_id,case_revision_id,recipient_user_id,kind,notification_id) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(tenant_id,case_revision_id,recipient_user_id,kind) DO NOTHING RETURNING id",
        [Uuid::new_v4().into(),tenant.into(),case_id.into(),recipient.into(),kind.into(),notification.into()])).await?;
    if inserted.is_some() {
        let action_url = if kind == "OUTCOME" {
            "/notifications"
        } else {
            "/probation/reviews"
        };
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO notification(id,tenant_id,user_id,type,title,message,action_url,is_read,created_at,updated_at) VALUES($1,$2,$3,'EMPLOYEE_PROBATION',$4,$5,$6,false,now(),now())",
            [notification.into(),tenant.into(),recipient.into(),title.into(),message.into(),action_url.into()])).await?;
    }
    Ok(())
}
pub async fn hod_task(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    case_id: Uuid,
    user: Uuid,
) -> KabiPayResult<()> {
    notify(
        tx,
        tenant,
        case_id,
        user,
        "HOD_TASK",
        "Probation assessment needed",
        "A probation case is ready for your assessment.",
    )
    .await
}
pub async fn hr_tasks(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    case_id: Uuid,
    subject: Uuid,
    requester: Option<Uuid>,
    hod: Option<Uuid>,
    assigned_hod: Option<Uuid>,
) -> KabiPayResult<u32> {
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,r#"
      SELECT DISTINCT u.id,ps.scope_type FROM "user" u JOIN user_role ur ON ur.user_id=u.id
      JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted
      JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id
      JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action
      WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND p.resource='employee' AND p.action='probation_hr'
      ORDER BY u.id,ps.scope_type LIMIT 1001"#,[tenant.into()])).await?;
    if rows.len() > 1000 {
        return Err(KabiPayError::Validation(
            "probation HR routing requires administrator review".into(),
        ));
    }
    let mut users = std::collections::HashSet::new();
    for row in rows {
        let user: Uuid = row.try_get("", "id")?;
        if Some(user) == requester || Some(user) == hod || Some(user) == assigned_hod || users.contains(&user) {
            continue;
        }
        let Some(scope) = ScopeType::parse_loose(&row.try_get::<String>("", "scope_type")?) else {
            continue;
        };
        match require_actor(tx, tenant, user, subject, "probation_hr", scope).await {
            Ok(()) => {
                notify(
                    tx,
                    tenant,
                    case_id,
                    user,
                    "HR_TASK",
                    "Probation decision needed",
                    "A probation case is ready for HR review.",
                )
                .await?;
                users.insert(user);
            }
            Err(KabiPayError::Forbidden(_)) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(users.len() as u32)
}
pub async fn routing_tasks(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    case_id: Uuid,
    subject: Uuid,
) -> KabiPayResult<()> {
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,r#"
      SELECT DISTINCT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted
      JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id
      JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action
      WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND p.resource='employee' AND p.action='probation_manage' AND ps.scope_type='ALL' LIMIT 1001"#,[tenant.into()])).await?;
    if rows.len() > 1000 {
        return Err(KabiPayError::Validation(
            "probation routing requires administrator review".into(),
        ));
    }
    for row in rows {
        let user: Uuid = row.try_get("", "id")?;
        match require_actor(
            tx,
            tenant,
            user,
            subject,
            "probation_manage",
            ScopeType::All,
        )
        .await
        {
            Ok(()) => {
                notify(
                    tx,
                    tenant,
                    case_id,
                    user,
                    "ROUTING_TASK",
                    "Probation routing needs review",
                    "A probation case has no eligible approver and needs routing review.",
                )
                .await?
            }
            Err(KabiPayError::Forbidden(_)) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
pub async fn outcome(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    case_id: Uuid,
    subject: Uuid,
    outcome: &str,
) -> KabiPayResult<()> {
    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
      SELECT u.id FROM employee e JOIN "user" u ON u.tenant_id=e.tenant_id AND u.id=e.user_id
      WHERE e.tenant_id=$1 AND e.id=$2 AND u.is_active AND NOT u.is_deleted"#,
            [tenant.into(), subject.into()],
        ))
        .await?;
    if let Some(row) = row {
        let user: Uuid = row.try_get("", "id")?;
        let message = if outcome == "CONFIRMED" {
            "Your probation has been confirmed. Leave release status is available from HR."
        } else {
            "Your probation decision has been recorded. Contact HR for details."
        };
        notify(
            tx,
            tenant,
            case_id,
            user,
            "OUTCOME",
            "Probation decision",
            message,
        )
        .await?;
    }
    Ok(())
}
