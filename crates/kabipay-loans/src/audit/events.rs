use crate::{repository as store, LoanModuleError, LoanResult};
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

pub async fn due_financial_audits(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    first: u32,
) -> LoanResult<Vec<Uuid>> {
    if tenant.is_nil() || first == 0 || first > 100 {
        return Err(LoanModuleError::InvalidCommand);
    }
    store::synchronize(tx, tenant).await?;
    let rows = store::all(tx, r#"
        SELECT a.id FROM loan_account a
        LEFT JOIN loan_reconciliation_status s ON s.tenant_id=a.tenant_id AND s.id=a.id
        LEFT JOIN loan_reconciliation_run r ON r.tenant_id=s.tenant_id AND r.loan_id=s.id AND r.id=s.last_run_id
        LEFT JOIN loan_reconciliation_attempt f ON f.tenant_id=a.tenant_id AND f.loan_id=a.id AND f.resolved_at IS NULL
        WHERE a.tenant_id=$1 AND (f.loan_id IS NULL OR f.next_retry_at<=NOW())
          AND (f.loan_id IS NOT NULL OR s.id IS NULL OR s.checked_at<NOW()-INTERVAL '24 hours' OR r.account_version<>a.version
          OR EXISTS(SELECT 1 FROM loan_internal_outbox o WHERE o.tenant_id=a.tenant_id AND o.employee_id=a.employee_id AND o.delivered_at IS NULL AND o.available_at<=NOW() AND (r.employee_revision IS NULL OR r.employee_revision<o.aggregate_revision) AND NOT EXISTS(SELECT 1 FROM loan_reconciliation_invalid_event q WHERE q.tenant_id=o.tenant_id AND q.event_id=o.id)))
        ORDER BY COALESCE(f.next_retry_at,s.checked_at,'-infinity'::timestamptz),a.id LIMIT $2
    "#, vec![tenant.into(),i64::from(first).into()]).await?;
    rows.into_iter()
        .map(|row| Ok(row.try_get("", "id")?))
        .collect()
}

/// Claims are fenced by a unique token and recheck due eligibility under the financial lock.
pub async fn claim_financial_audit(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    loan: Uuid,
) -> LoanResult<Option<Uuid>> {
    if tenant.is_nil() || loan.is_nil() {
        return Err(LoanModuleError::InvalidCommand);
    }
    store::synchronize(tx, tenant).await?;
    let due = store::one(tx, r#"SELECT a.id FROM loan_account a
      LEFT JOIN loan_reconciliation_status s ON s.tenant_id=a.tenant_id AND s.id=a.id
      LEFT JOIN loan_reconciliation_run r ON r.tenant_id=s.tenant_id AND r.loan_id=s.id AND r.id=s.last_run_id
      LEFT JOIN loan_reconciliation_attempt f ON f.tenant_id=a.tenant_id AND f.loan_id=a.id AND f.resolved_at IS NULL
      WHERE a.tenant_id=$1 AND a.id=$2 AND (f.loan_id IS NULL OR f.next_retry_at<=NOW())
      AND (f.loan_id IS NOT NULL OR s.id IS NULL OR s.checked_at<NOW()-INTERVAL '24 hours' OR r.account_version<>a.version
      OR EXISTS(SELECT 1 FROM loan_internal_outbox o WHERE o.tenant_id=a.tenant_id AND o.employee_id=a.employee_id AND o.delivered_at IS NULL AND o.available_at<=NOW() AND (r.employee_revision IS NULL OR r.employee_revision<o.aggregate_revision) AND NOT EXISTS(SELECT 1 FROM loan_reconciliation_invalid_event q WHERE q.tenant_id=o.tenant_id AND q.event_id=o.id)))"#, vec![tenant.into(),loan.into()]).await?;
    if due.is_none() {
        return Ok(None);
    }
    let token = Uuid::new_v4();
    let row = store::one(tx, r#"INSERT INTO loan_reconciliation_attempt(tenant_id,loan_id,claim_token,attempts,first_failed_at,last_failed_at,next_retry_at,last_failure,state)
      VALUES($1,$2,$3,1,NOW(),NOW(),NOW()+INTERVAL '5 minutes',NULL,'IN_PROGRESS')
      ON CONFLICT(tenant_id,loan_id) DO UPDATE SET claim_token=EXCLUDED.claim_token,
      attempts=CASE WHEN loan_reconciliation_attempt.resolved_at IS NOT NULL THEN 1 ELSE LEAST(loan_reconciliation_attempt.attempts::bigint+1,2147483647)::integer END,
      first_failed_at=CASE WHEN loan_reconciliation_attempt.resolved_at IS NOT NULL THEN NOW() ELSE loan_reconciliation_attempt.first_failed_at END,
      resolved_at=NULL,last_failed_at=NOW(),next_retry_at=NOW()+INTERVAL '5 minutes',state='IN_PROGRESS'
      WHERE loan_reconciliation_attempt.resolved_at IS NOT NULL OR loan_reconciliation_attempt.next_retry_at<=NOW()
      RETURNING claim_token"#, vec![tenant.into(), loan.into(), token.into()]).await?;
    Ok(row.map(|_| token))
}

/// The caller retains the financial lock through inspection and persistence.
pub async fn financial_audit_claim_current(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    loan: Uuid,
    token: Uuid,
) -> LoanResult<bool> {
    if tenant.is_nil() || loan.is_nil() || token.is_nil() {
        return Err(LoanModuleError::InvalidCommand);
    }
    store::synchronize(tx, tenant).await?;
    Ok(store::one(tx, "SELECT loan_id FROM loan_reconciliation_attempt WHERE tenant_id=$1 AND loan_id=$2 AND claim_token=$3 AND resolved_at IS NULL AND state='IN_PROGRESS'", vec![tenant.into(),loan.into(),token.into()]).await?.is_some())
}

/// A stale failure may not reopen a resolved or superseded claim.
pub async fn record_financial_audit_failure(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    loan: Uuid,
    token: Uuid,
) -> LoanResult<bool> {
    if tenant.is_nil() || loan.is_nil() || token.is_nil() {
        return Err(LoanModuleError::InvalidCommand);
    }
    store::synchronize(tx, tenant).await?;
    let count = store::execute(tx, r#"UPDATE loan_reconciliation_attempt SET
      last_failed_at=NOW(),next_retry_at=NOW()+LEAST(3600,30 * power(2,LEAST(attempts-1,7))) * INTERVAL '1 second',last_failure='INSPECTION_FAILED',state='FAILED'
      WHERE tenant_id=$1 AND loan_id=$2 AND claim_token=$3 AND resolved_at IS NULL AND state='IN_PROGRESS'"#, vec![tenant.into(),loan.into(),token.into()]).await?;
    Ok(count == 1)
}

/// Quarantine malformed envelopes without acknowledging or altering their original evidence.
pub async fn acknowledge_financial_events(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    first: u32,
) -> LoanResult<u64> {
    if tenant.is_nil() || first == 0 || first > 100 {
        return Err(LoanModuleError::InvalidCommand);
    }
    store::synchronize(tx, tenant).await?;
    store::execute(tx, r#"INSERT INTO loan_reconciliation_invalid_event(tenant_id,event_id,reason)
      SELECT o.tenant_id,o.id,'INVALID_ENVELOPE' FROM loan_internal_outbox o
      WHERE o.tenant_id=$1 AND o.delivered_at IS NULL AND o.available_at<=NOW()
      AND (o.payload->>'employeeId'=o.employee_id::text AND o.payload->'revision'=to_jsonb(o.aggregate_revision)) IS NOT TRUE
      AND NOT EXISTS (SELECT 1 FROM loan_reconciliation_invalid_event q WHERE q.tenant_id=o.tenant_id AND q.event_id=o.id)
      ORDER BY o.available_at,o.id LIMIT $2 ON CONFLICT (tenant_id,event_id) DO NOTHING"#,
      vec![tenant.into(),i64::from(first).into()]).await?;
    let rows = store::all(tx, r#"
        SELECT o.id FROM loan_internal_outbox o
        WHERE o.tenant_id=$1 AND o.delivered_at IS NULL AND o.available_at<=NOW()
          AND o.payload->>'employeeId'=o.employee_id::text AND o.payload->'revision'=to_jsonb(o.aggregate_revision)
          AND NOT EXISTS(SELECT 1 FROM loan_reconciliation_invalid_event q WHERE q.tenant_id=o.tenant_id AND q.event_id=o.id)
          AND EXISTS(SELECT 1 FROM loan_employee_state e WHERE e.tenant_id=o.tenant_id AND e.employee_id=o.employee_id AND e.revision>=o.aggregate_revision)
          AND NOT EXISTS(SELECT 1 FROM loan_account a LEFT JOIN loan_reconciliation_status s ON s.tenant_id=a.tenant_id AND s.id=a.id
            LEFT JOIN loan_reconciliation_run r ON r.tenant_id=s.tenant_id AND r.loan_id=s.id AND r.id=s.last_run_id
            LEFT JOIN loan_reconciliation_attempt f ON f.tenant_id=a.tenant_id AND f.loan_id=a.id AND f.resolved_at IS NULL
            WHERE a.tenant_id=o.tenant_id AND a.employee_id=o.employee_id AND (s.id IS NULL OR r.employee_revision IS NULL OR r.employee_revision<o.aggregate_revision OR r.account_version<>a.version OR f.loan_id IS NOT NULL))
        ORDER BY o.available_at,o.id LIMIT $2
    "#,vec![tenant.into(),i64::from(first).into()]).await?;
    let mut count = 0;
    for row in rows {
        let id: Uuid = row.try_get("", "id")?;
        store::execute(tx,"INSERT INTO loan_consumer_receipt(id,tenant_id,event_id,consumer,processed_at) VALUES($1,$2,$3,'FINANCIAL_RECONCILIATION_V1',NOW()) ON CONFLICT(tenant_id,event_id,consumer) DO NOTHING", vec![Uuid::new_v4().into(),tenant.into(),id.into()]).await?;
        count += store::execute(tx,"UPDATE loan_internal_outbox SET delivered_at=NOW(),attempts=attempts+1 WHERE tenant_id=$1 AND id=$2 AND delivered_at IS NULL",vec![tenant.into(),id.into()]).await?;
    }
    Ok(count)
}

#[derive(Debug)]
pub struct FinancialAuditBacklog {
    pub deferred: i64,
    pub due: i64,
    pub oldest_due_seconds: i64,
    pub oldest_failure_seconds: i64,
    pub attempts: i64,
}

pub async fn financial_audit_backlog(
    tx: &DatabaseTransaction,
    tenant: Uuid,
) -> LoanResult<FinancialAuditBacklog> {
    if tenant.is_nil() {
        return Err(LoanModuleError::InvalidCommand);
    }
    let row = store::one(tx, r#"WITH due AS (
      SELECT a.id, LEAST(
        CASE WHEN s.id IS NULL THEN a.created_at END,
        CASE WHEN s.id IS NOT NULL AND s.checked_at<NOW()-INTERVAL '24 hours' THEN s.checked_at+INTERVAL '24 hours' END,
        CASE WHEN r.account_version<>a.version THEN s.checked_at END,
        f.first_failed_at,
        (SELECT MIN(GREATEST(o.created_at,o.available_at)) FROM loan_internal_outbox o
          WHERE o.tenant_id=a.tenant_id AND o.employee_id=a.employee_id AND o.delivered_at IS NULL
          AND o.available_at<=NOW() AND (r.employee_revision IS NULL OR r.employee_revision<o.aggregate_revision)
          AND NOT EXISTS(SELECT 1 FROM loan_reconciliation_invalid_event q WHERE q.tenant_id=o.tenant_id AND q.event_id=o.id))
      ) AS due_at
      FROM loan_account a
      LEFT JOIN loan_reconciliation_status s ON s.tenant_id=a.tenant_id AND s.id=a.id
      LEFT JOIN loan_reconciliation_run r ON r.tenant_id=s.tenant_id AND r.loan_id=s.id AND r.id=s.last_run_id
      LEFT JOIN loan_reconciliation_attempt f ON f.tenant_id=a.tenant_id AND f.loan_id=a.id AND f.resolved_at IS NULL
      WHERE a.tenant_id=$1
    ) SELECT count(*) FILTER (WHERE due_at IS NOT NULL)::bigint AS due,
      COALESCE(EXTRACT(EPOCH FROM NOW()-MIN(due_at)),0)::bigint AS due_age,
      (SELECT count(*) FROM loan_reconciliation_attempt WHERE tenant_id=$1 AND resolved_at IS NULL AND next_retry_at>NOW())::bigint AS deferred,
      (SELECT COALESCE(EXTRACT(EPOCH FROM NOW()-MIN(first_failed_at)),0)::bigint FROM loan_reconciliation_attempt WHERE tenant_id=$1 AND resolved_at IS NULL) AS age,
      (SELECT COALESCE(SUM(attempts),0)::bigint FROM loan_reconciliation_attempt WHERE tenant_id=$1 AND resolved_at IS NULL) AS attempts
      FROM due"#, vec![tenant.into()]).await?.ok_or(LoanModuleError::NotFound)?;
    Ok(FinancialAuditBacklog {
        deferred: row.try_get("", "deferred")?,
        due: row.try_get("", "due")?,
        oldest_due_seconds: row.try_get("", "due_age")?,
        oldest_failure_seconds: row.try_get("", "age")?,
        attempts: row.try_get("", "attempts")?,
    })
}
