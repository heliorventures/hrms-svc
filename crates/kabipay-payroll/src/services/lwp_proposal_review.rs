//! Audited terminal decisions and bounded navigation for immutable maker proposals.
use chrono::{DateTime, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Action, PayableAuthority};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

pub async fn page(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    cursor: Option<(DateTime<Utc>, Uuid)>,
    first: i32,
    include_closed: bool,
) -> KabiPayResult<serde_json::Value> {
    if !(1..=200).contains(&first) {
        return Err(KabiPayError::Validation(
            "correction page size must be between 1 and 200".into(),
        ));
    }
    let (date, id) = cursor.map_or((None, None), |(date, id)| (Some(date), Some(id)));
    let mut rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT p.created_at,p.id,to_jsonb(p)||jsonb_build_object('state',COALESCE(r.state,CASE WHEN a.proposal_id IS NOT NULL THEN 'APPROVED' ELSE 'PENDING' END),'resolution',to_jsonb(r),'approved_adjustment_id',a.id) AS snapshot FROM payroll_lwp_proposal p JOIN payslip s ON s.tenant_id=p.tenant_id AND s.id=p.original_payslip_id LEFT JOIN payroll_lwp_proposal_resolution r ON r.tenant_id=p.tenant_id AND r.proposal_id=p.id LEFT JOIN payroll_lwp_adjustment a ON a.tenant_id=p.tenant_id AND a.proposal_id=p.id WHERE p.tenant_id=$1 AND s.employee_id=$2 AND ($3::timestamptz IS NULL OR (p.created_at,p.id)>($3,$4::uuid)) AND ($5 OR (r.proposal_id IS NULL AND a.proposal_id IS NULL)) ORDER BY p.created_at,p.id LIMIT $6",
        vec![tenant.into(),employee.into(),date.into(),id.into(),include_closed.into(),(first+1).into()])).await?;
    let has_next = rows.len() > first as usize;
    if has_next {
        rows.pop();
    }
    let next = if has_next {
        rows.last().map(|row| -> KabiPayResult<_> {Ok(serde_json::json!({"created_at":row.try_get::<DateTime<Utc>>("","created_at")?,"id":row.try_get::<Uuid>("","id")?}))}).transpose()?
    } else {
        None
    };
    let proposals = rows
        .into_iter()
        .map(|row| row.try_get::<serde_json::Value>("", "snapshot"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(serde_json::json!({"rows":proposals,"next_cursor":next}))
}

pub async fn reject(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    proposal: Uuid,
    reason: &str,
) -> KabiPayResult<Uuid> {
    if authority.action() != Action::PayrollReview {
        return Err(KabiPayError::Unauthorised);
    }
    let actor = authority.require_local_user()?;
    if !(5..=2000).contains(&reason.trim().len()) {
        return Err(KabiPayError::Validation(
            "record a correction rejection reason between 5 and 2000 characters".into(),
        ));
    }
    kabipay_payables::lock_current_identity(tx, authority.tenant(), actor).await?;
    super::loan_recovery::lock(tx, authority.tenant()).await?;
    super::payroll_fingerprint::lock_inputs(tx, authority.tenant()).await?;
    authority.revalidate(tx).await?;
    kabipay_payables::lock(tx, authority.tenant()).await?;
    let source = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT created_by FROM payroll_lwp_proposal WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
            [authority.tenant().into(), proposal.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Validation("stored correction proposal is required".into()))?;
    if source.try_get::<Uuid>("", "created_by")? == actor {
        return Err(KabiPayError::Forbidden(
            "correction rejection requires an independent reviewer".into(),
        ));
    }
    if let Some(prior)=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT state,reason,actor_id FROM payroll_lwp_proposal_resolution WHERE tenant_id=$1 AND proposal_id=$2",[authority.tenant().into(),proposal.into()])).await? {
        if prior.try_get::<String>("","state")?=="REJECTED" && prior.try_get::<String>("","reason")?==reason.trim() && prior.try_get::<Uuid>("","actor_id")?==actor { return Ok(proposal); }
        return Err(KabiPayError::Conflict("correction already has a different terminal decision".into()));
    }
    if tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM payroll_lwp_adjustment WHERE tenant_id=$1 AND proposal_id=$2",
            [authority.tenant().into(), proposal.into()],
        ))
        .await?
        .is_some()
    {
        return Err(KabiPayError::Conflict(
            "approved correction cannot be rejected".into(),
        ));
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO payroll_lwp_proposal_resolution(tenant_id,proposal_id,state,reason,actor_id) VALUES($1,$2,'REJECTED',$3,$4)",[authority.tenant().into(),proposal.into(),reason.trim().into(),actor.into()])).await?;
    Ok(proposal)
}

/// Called only after current source preview and insertion under the shared financial locks.
pub(super) async fn supersede_stale(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    payslip: Uuid,
    new_proposal: Uuid,
    source_version: &str,
) -> KabiPayResult<()> {
    if authority.action() != Action::PayrollPrepare {
        return Err(KabiPayError::Unauthorised);
    }
    authority.revalidate(tx).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO payroll_lwp_proposal_resolution(tenant_id,proposal_id,state,superseding_proposal_id,reason,actor_id) SELECT p.tenant_id,p.id,'SUPERSEDED',$3,'Superseded by a proposal from freshly reviewed source evidence',$5 FROM payroll_lwp_proposal p WHERE p.tenant_id=$1 AND p.original_payslip_id=$2 AND p.source_version<>$4 AND NOT EXISTS(SELECT 1 FROM payroll_lwp_adjustment a WHERE a.tenant_id=p.tenant_id AND a.proposal_id=p.id) AND NOT EXISTS(SELECT 1 FROM payroll_lwp_proposal_resolution r WHERE r.tenant_id=p.tenant_id AND r.proposal_id=p.id)",[authority.tenant().into(),payslip.into(),new_proposal.into(),source_version.into(),authority.require_local_user()?.into()])).await?;
    Ok(())
}
