//! Short, server-clock scheduling statements. No domain I/O under these locks.
use kabipay_common::KabiPayResult;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use uuid::Uuid;

pub(crate) const ENROLL_SQL: &str = r#"INSERT INTO maintenance_schedule(tenant_id,job_kind)
 SELECT $1,job FROM unnest(ARRAY['offboarding','attendance','surveys','celebrations',
 'performance_cycles','performance_deadlines','company_upload_expiry','video_upload_expiry','private_file_cleanup',
 'probation_reminders','leave_accrual','comp_off_automatic']) job
 ON CONFLICT(tenant_id,job_kind) DO NOTHING"#;

// Discover every due hint before choosing execution. A busy leased job remains
// visible here so a new wake during execution is observed without a second claim.
pub(crate) const DISCOVER_SQL: &str = r#"SELECT job_kind,wake_generation,
 (job_kind IN('offboarding','surveys') AND wake_generation>claimed_generation) AS fresh_urgent
 FROM maintenance_schedule WHERE tenant_id=$1 AND NOT permanent_hold AND next_due_at<=clock_timestamp()
 AND job_kind IN (SELECT jsonb_array_elements_text($2::jsonb))
 ORDER BY CASE
 WHEN GREATEST(next_due_at,COALESCE(last_started_at,next_due_at))<=clock_timestamp()-interval '15 seconds' THEN 0
 WHEN job_kind IN('offboarding','surveys') AND wake_generation>claimed_generation THEN 1 ELSE 2 END,
 last_started_at NULLS FIRST,next_due_at,job_kind"#;

pub(crate) const CLAIM_SQL: &str = r#"WITH candidate AS (
 SELECT tenant_id,job_kind FROM maintenance_schedule
 WHERE tenant_id=$1 AND NOT permanent_hold AND next_due_at<=clock_timestamp()
 AND job_kind IN (SELECT jsonb_array_elements_text($4::jsonb))
 AND (lease_until IS NULL OR lease_until<=clock_timestamp())
 ORDER BY CASE
 WHEN GREATEST(next_due_at,COALESCE(last_started_at,next_due_at))<=clock_timestamp()-interval '15 seconds' THEN 0
 WHEN job_kind IN('offboarding','surveys') AND wake_generation>claimed_generation THEN 1 ELSE 2 END,
 last_started_at NULLS FIRST,next_due_at,job_kind
 FOR UPDATE SKIP LOCKED LIMIT 1
 ) UPDATE maintenance_schedule AS schedule SET lease_token=$2,
 lease_until=clock_timestamp()+make_interval(secs=>$3::integer),last_started_at=clock_timestamp(),
 attempts=LEAST(schedule.attempts+1,32),claimed_generation=schedule.wake_generation
 FROM candidate WHERE schedule.tenant_id=candidate.tenant_id AND schedule.job_kind=candidate.job_kind
 RETURNING schedule.job_kind,schedule.wake_generation,schedule.attempts,schedule.continuation,
 clock_timestamp() AS admitted_at"#;

pub(crate) const ACK_SQL: &str = r#"UPDATE maintenance_schedule SET
 next_due_at=CASE WHEN wake_generation<>$4 THEN LEAST(next_due_at,clock_timestamp())
 ELSE LEAST(CASE WHEN $6='SUCCEEDED' AND $5::integer>0 AND $8::uuid IS NULL AND NOT $7
 THEN COALESCE($10::timestamptz,clock_timestamp()+make_interval(secs=>$5::integer))
 ELSE clock_timestamp()+make_interval(secs=>$5::integer) END,
 COALESCE($9::timestamptz,'infinity'::timestamptz)) END,
 lease_token=NULL,lease_until=NULL,last_completed_at=clock_timestamp(),last_outcome=$6,
 permanent_hold=permanent_hold OR $7,attempts=CASE WHEN $6 IN('SUCCEEDED','DISABLED') THEN 0 ELSE attempts END,
 continuation=$8,next_domain_due_at=$9
 WHERE tenant_id=$1 AND job_kind=$2 AND lease_token=$3 AND lease_until>clock_timestamp()"#;

pub(crate) struct Claim {
    pub job: String,
    pub token: Uuid,
    pub generation: i64,
    pub attempts: i32,
    pub continuation: Option<Uuid>,
    pub admitted_at: chrono::DateTime<chrono::Utc>,
    observed_before_claim: std::time::Instant,
}

impl Claim {
    pub(crate) fn completion_reference(&self) -> KabiPayResult<chrono::DateTime<chrono::Utc>> {
        let elapsed =
            chrono::Duration::from_std(self.observed_before_claim.elapsed()).map_err(|_| {
                kabipay_common::KabiPayError::Validation(
                    "maintenance elapsed time out of range".into(),
                )
            })?;
        self.admitted_at.checked_add_signed(elapsed).ok_or_else(|| {
            kabipay_common::KabiPayError::Validation(
                "maintenance completion time out of range".into(),
            )
        })
    }
}

pub(crate) async fn enroll(db: &DatabaseConnection, tenant: Uuid) -> KabiPayResult<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        ENROLL_SQL,
        [tenant.into()],
    ))
    .await?;
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT count(*)::bigint AS jobs FROM maintenance_schedule WHERE tenant_id=$1",
            [tenant.into()],
        ))
        .await?;
    if !row.is_some_and(|row| {
        row.try_get::<i64>("", "jobs").ok() == Some(crate::maintenance_policy::JOBS.len() as i64)
    }) {
        return Err(kabipay_common::KabiPayError::Internal(
            "maintenance enrollment incomplete".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn claim_enabled(
    db: &DatabaseConnection,
    tenant: Uuid,
    enabled: &[String],
) -> KabiPayResult<Option<Claim>> {
    if enabled.is_empty() {
        return Ok(None);
    }
    // Start before any query: admitted_at is produced by PostgreSQL before the
    // response arrives. Including discovery/round-trip latency conservatively
    // keeps a slow response from scheduling an already elapsed cron minute.
    let observed_before_claim = std::time::Instant::now();
    let enabled = serde_json::json!(enabled);
    let hints = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            DISCOVER_SQL,
            vec![tenant.into(), enabled.clone().into()],
        ))
        .await?;
    if hints.is_empty() {
        return Ok(None);
    }
    for row in hints {
        let job: String = row.try_get("", "job_kind")?;
        let generation: i64 = row.try_get("", "wake_generation")?;
        tracing::debug!(%tenant,job,wake_generation=generation,"durable maintenance hint discovered");
    }
    let token = Uuid::new_v4();
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            CLAIM_SQL,
            vec![tenant.into(), token.into(), 45_i32.into(), enabled.into()],
        ))
        .await?;
    row.map(|row| {
        Ok(Claim {
            job: row.try_get("", "job_kind")?,
            token,
            generation: row.try_get("", "wake_generation")?,
            attempts: row.try_get("", "attempts")?,
            continuation: row.try_get("", "continuation")?,
            admitted_at: row.try_get("", "admitted_at")?,
            observed_before_claim,
        })
    })
    .transpose()
}

pub(crate) const VERIFY_SQL: &str = r#"
      SELECT (SELECT count(*) FROM maintenance_schedule WHERE tenant_id=$1)=12
       AND (SELECT count(*) FROM pg_trigger t JOIN pg_proc p ON p.oid=t.tgfoid JOIN pg_namespace n ON n.oid=p.pronamespace
        JOIN pg_class c ON c.oid=t.tgrelid
        WHERE n.nspname=current_schema() AND p.proname='maintenance_source_wake' AND p.prosecdef
         AND p.proconfig=ARRAY['search_path=pg_catalog'] AND t.tgname='maintenance_schedule_wake'
         AND t.tgenabled='O' AND NOT t.tgisinternal AND t.tgtype=29 AND t.tgnargs=0
         AND c.relnamespace=n.oid AND c.relname=ANY(ARRAY['separation','attendance','attendance_day_profile',
          'attendance_day_policy_version','attendance_day_window','survey','employee','user','management_assignment',
          'notification_automation_setting','employee_celebration_preference','performance_program','appraisal_template',
          'review_cycle','goal','performance_participant','performance_participant_revision','file_upload_stage','announcement_video_stage','private_file_cleanup_task'])
         AND p.proowner=(SELECT relowner FROM pg_class WHERE oid='maintenance_schedule'::regclass)
         AND NOT EXISTS(SELECT 1 FROM aclexplode(COALESCE(p.proacl,acldefault('f',p.proowner))) acl
          WHERE acl.grantee=0 AND acl.privilege_type='EXECUTE'))=20
       AND NOT has_function_privilege(current_user,'maintenance_source_wake()','EXECUTE')
       AND (SELECT bool_and(has_column_privilege(current_user,'maintenance_schedule',col,'SELECT'))
        FROM unnest(ARRAY['tenant_id','job_kind','next_due_at','next_domain_due_at','wake_generation','claimed_generation','lease_token','lease_until','attempts',
         'last_started_at','last_completed_at','last_outcome','permanent_hold','continuation']) col)
       AND (SELECT bool_and(has_column_privilege(current_user,'maintenance_schedule',col,'INSERT')) FROM unnest(ARRAY['tenant_id','job_kind']) col)
       AND (SELECT bool_and(has_column_privilege(current_user,'maintenance_schedule',col,'UPDATE'))
        FROM unnest(ARRAY['next_due_at','next_domain_due_at','claimed_generation','lease_token','lease_until','attempts','last_started_at','last_completed_at','last_outcome','permanent_hold','continuation']) col)
       AS ready"#;

/// Read-only preflight for migration, exact grants, owner and fixed wake helpers.
pub(crate) async fn verify(db: &DatabaseConnection, tenant: Uuid) -> KabiPayResult<()> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            VERIFY_SQL,
            [tenant.into()],
        ))
        .await?;
    if !row.is_some_and(|row| row.try_get::<bool>("", "ready").ok() == Some(true)) {
        return Err(kabipay_common::KabiPayError::Internal(
            "maintenance schedule capability preflight failed".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn acknowledge(
    db: &DatabaseConnection,
    tenant: Uuid,
    claim: &Claim,
    seconds: i64,
    outcome: &str,
    hold: bool,
    continuation: Option<Uuid>,
    domain_due: Option<chrono::DateTime<chrono::Utc>>,
    reconciliation_due: Option<chrono::DateTime<chrono::Utc>>,
) -> KabiPayResult<bool> {
    let result = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            ACK_SQL,
            vec![
                tenant.into(),
                claim.job.clone().into(),
                claim.token.into(),
                claim.generation.into(),
                (seconds.clamp(0, 3600) as i32).into(),
                outcome.into(),
                hold.into(),
                continuation.into(),
                domain_due.into(),
                reconciliation_due.into(),
            ],
        ))
        .await?;
    Ok(result.rows_affected() == 1)
}
