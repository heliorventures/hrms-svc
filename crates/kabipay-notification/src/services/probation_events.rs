//! Tenant-local probation reminders. In-app occurrence and notification commit together.
use std::collections::BTreeSet;

use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use uuid::Uuid;

#[derive(Default)]
pub struct ProbationSweepResult {
    pub next_cursor: Option<Uuid>,
    pub notifications_created: u64,
    pub missing_dates: u64,
    pub failed: u64,
}

fn due_lead(days_remaining: i64) -> Option<i32> {
    match days_remaining {
        8..=30 => Some(30),
        0..=7 => Some(7),
        _ => None,
    }
}

async fn escalate_overdue(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
) -> KabiPayResult<u64> {
    let row = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id FROM probation_case_revision WHERE tenant_id=$1 AND employee_id=$2 AND state IN ('HOD_REVIEW','HR_REVIEW','BLOCKED') ORDER BY revision DESC LIMIT 1",[tenant.into(),employee.into()])).await?;
    let Some(row) = row else {
        return Ok(0);
    };
    let case_id: Uuid = row.try_get("", "id")?;
    let users = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,r#"
      SELECT DISTINCT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id
      JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted
      JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id
      JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action
      WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND p.resource='employee'
        AND p.action IN ('probation_manage','probation_hr') AND ps.scope_type='ALL'
        AND NOT EXISTS (SELECT 1 FROM employee e WHERE e.tenant_id=$1 AND e.id=$2 AND e.user_id=u.id)
      LIMIT 1001"#,[tenant.into(),employee.into()])).await?;
    if users.len() > 1000 {
        return Err(KabiPayError::Validation(
            "probation escalation needs routing review".into(),
        ));
    }
    let mut created = 0;
    for user in users {
        let user: Uuid = user.try_get("", "id")?;
        let notification = Uuid::new_v4();
        let inserted=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO probation_notification_occurrence(id,tenant_id,case_revision_id,recipient_user_id,kind,notification_id) VALUES($1,$2,$3,$4,'OVERDUE_ESCALATION',$5) ON CONFLICT(tenant_id,case_revision_id,recipient_user_id,kind) DO NOTHING RETURNING id",
            [Uuid::new_v4().into(),tenant.into(),case_id.into(),user.into(),notification.into()])).await?;
        if inserted.is_some() {
            tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                "INSERT INTO notification(id,tenant_id,user_id,type,title,message,action_url,is_read,created_at,updated_at) VALUES($1,$2,$3,'EMPLOYEE_PROBATION','Overdue probation review','A probation case is overdue and requires review.','/notifications',false,now(),now())",
                [notification.into(),tenant.into(),user.into()])).await?;
            created += 1;
        }
    }
    Ok(created)
}

async fn recipients(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    lead: i32,
) -> KabiPayResult<BTreeSet<Uuid>> {
    let rows = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres, r#"
      SELECT DISTINCT u.id FROM "user" u
      JOIN user_role ur ON ur.user_id=u.id
      JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted
      JOIN role_permission rp ON rp.role_id=r.id
      JOIN permission p ON p.id=rp.permission_id AND p.resource='employee' AND p.action IN ('manage','write','probation_manage','probation_hr')
      JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id
        AND ps.resource=p.resource AND ps.action=p.action AND ps.scope_type='ALL'
      WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted
      UNION
      SELECT u.id FROM employee e
      LEFT JOIN LATERAL (
        SELECT a.manager_employee_id FROM management_assignment a
        WHERE a.tenant_id=e.tenant_id AND a.subject_employee_id=e.id AND a.relationship_type='PRIMARY'
          AND a.status='ACTIVE' AND a.effective_from<=CURRENT_TIMESTAMP
          AND (a.effective_to IS NULL OR a.effective_to>CURRENT_TIMESTAMP)
      ) canonical ON true
      JOIN employee manager ON manager.tenant_id=e.tenant_id AND manager.id=
        CASE WHEN organization_reporting_owned($1) THEN canonical.manager_employee_id ELSE e.reporting_manager_id END
        AND NOT manager.is_deleted AND manager.status IN ('ACTIVE','PROBATION','ON_LEAVE')
      JOIN "user" u ON u.tenant_id=manager.tenant_id AND u.id=manager.user_id AND u.is_active AND NOT u.is_deleted
      WHERE e.tenant_id=$1 AND e.id=$2
      UNION
      SELECT u.id FROM employee e JOIN "user" u ON u.tenant_id=e.tenant_id AND u.id=e.user_id
      WHERE e.tenant_id=$1 AND e.id=$2 AND $3=7 AND u.is_active AND NOT u.is_deleted
    "#, vec![tenant.into(),employee.into(),lead.into()])).await?;
    rows.into_iter()
        .map(|row| row.try_get("", "id").map_err(KabiPayError::from))
        .collect()
}

async fn process_employee(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    today: NaiveDate,
) -> KabiPayResult<(u64, bool)> {
    let tx = db.begin().await?;
    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
      SELECT first_name,last_name,employee_code,probation_end_date,confirmation_date,
        confirmation_provenance,probation_classification,probation_revision,status
      FROM employee WHERE tenant_id=$1 AND id=$2 AND NOT is_deleted
        AND status IN ('ACTIVE','PROBATION','ON_LEAVE') FOR UPDATE
    "#,
            vec![tenant.into(), employee.into()],
        ))
        .await?;
    let Some(row) = row else {
        tx.commit().await?;
        return Ok((0, false));
    };
    let classification: String = row.try_get("", "probation_classification")?;
    let status: String = row.try_get("", "status")?;
    if classification != "REQUIRED" && !(classification == "UNKNOWN" && status == "PROBATION") {
        tx.commit().await?;
        return Ok((0, false));
    }
    let confirmation: Option<NaiveDate> = row.try_get("", "confirmation_date")?;
    let provenance: String = row.try_get("", "confirmation_provenance")?;
    if provenance == "HR_CONFIRMED" && confirmation.is_some_and(|date| date <= today) {
        tx.commit().await?;
        return Ok((0, false));
    }
    let planned: Option<NaiveDate> = row.try_get("", "probation_end_date")?;
    let Some(planned) = planned else {
        tx.commit().await?;
        return Ok((0, true));
    };
    let remaining = (planned - today).num_days();
    if remaining < 0 {
        let created = escalate_overdue(&tx, tenant, employee).await?;
        tx.commit().await?;
        return Ok((created, false));
    }
    let Some(lead) = due_lead(remaining) else {
        tx.commit().await?;
        return Ok((0, false));
    };
    let revision: i32 = row.try_get("", "probation_revision")?;
    let name = format!(
        "{} {}",
        row.try_get::<String>("", "first_name")?,
        row.try_get::<String>("", "last_name")?
    );
    let code: String = row.try_get("", "employee_code")?;
    let foreign_manager = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT EXISTS(SELECT 1 FROM management_assignment WHERE tenant_id=$1 AND subject_employee_id=$2 AND relationship_type='PRIMARY' AND status='ACTIVE' AND effective_from<=CURRENT_TIMESTAMP AND (effective_to IS NULL OR effective_to>CURRENT_TIMESTAMP) AND manager_tenant_id<>$1) AND organization_reporting_owned($1) AS present",
        vec![tenant.into(),employee.into()])).await?.map(|row|row.try_get::<bool>("","present")).transpose()?.unwrap_or(false);
    let follow_up = if foreign_manager {
        " HR follow-up is required to notify the manager in the other company."
    } else {
        ""
    };
    let message = format!("{} ({code}) has a planned probation end date of {planned}. Please review the probation outcome.{follow_up}", name.trim());
    let mut created = 0;
    for user in recipients(&tx, tenant, employee, lead).await? {
        let existing = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT id FROM probation_reminder_occurrence WHERE tenant_id=$1 AND employee_id=$2 AND planned_end=$3 AND probation_revision=$4 AND lead_days=$5 AND recipient_user_id=$6",
            vec![tenant.into(),employee.into(),planned.into(),revision.into(),lead.into(),user.into()])).await?;
        if existing.is_some() {
            continue;
        }
        let id = Uuid::new_v4();
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO notification(id,tenant_id,user_id,type,title,message,action_url,is_read,created_at,updated_at) VALUES($1,$2,$3,'EMPLOYEE_PROBATION_END','Upcoming probation end',$4,'/notifications',false,NOW(),NOW())",
            vec![id.into(),tenant.into(),user.into(),message.clone().into()])).await?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO probation_reminder_occurrence(id,tenant_id,employee_id,planned_end,probation_revision,lead_days,recipient_user_id,notification_id,manager_delivery_review) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            vec![Uuid::new_v4().into(),tenant.into(),employee.into(),planned.into(),revision.into(),lead.into(),user.into(),id.into(),foreign_manager.into()])).await?;
        created += 1;
    }
    tx.commit().await?;
    Ok((created, false))
}

pub async fn process_due_probation_batch(
    db: &DatabaseConnection,
    tenant: Uuid,
    today: NaiveDate,
    after: Option<Uuid>,
) -> KabiPayResult<ProbationSweepResult> {
    let rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id FROM employee WHERE tenant_id=$1 AND NOT is_deleted AND status IN ('ACTIVE','PROBATION','ON_LEAVE') AND (probation_classification='REQUIRED' OR (probation_classification='UNKNOWN' AND status='PROBATION')) AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT 50",
        vec![tenant.into(),after.into()])).await?;
    let mut result = ProbationSweepResult::default();
    for row in &rows {
        let employee: Uuid = row.try_get("", "id")?;
        match process_employee(db, tenant, employee, today).await {
            Ok((created, missing)) => {
                result.notifications_created += created;
                result.missing_dates += u64::from(missing);
            }
            Err(_) => {
                result.failed += 1;
                tracing::warn!(tenant_id=%tenant,employee_id=%employee,"Probation reminder requires retry");
            }
        }
    }
    if rows.len() == 50 {
        result.next_cursor = rows.last().map(|row| row.try_get("", "id")).transpose()?;
    }
    Ok(result)
}

#[cfg(test)]
#[path = "probation_reminder_owned_test.rs"]
mod probation_reminder_owned_test;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reminder_windows_allow_catch_up_without_sending_both_intervals() {
        assert_eq!(due_lead(31), None);
        assert_eq!(due_lead(30), Some(30));
        assert_eq!(due_lead(8), Some(30));
        assert_eq!(due_lead(7), Some(7));
        assert_eq!(due_lead(0), Some(7));
        assert_eq!(due_lead(-1), None);
    }
}
