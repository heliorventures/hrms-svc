//! Repeated stored-review reads must retain the source command's verified date.
use super::*;
use sea_orm::entity::prelude::async_trait;
use sea_orm::{Database, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
#[derive(Debug)]
struct SourceOnly {
    cycle: ProxyRow,
    snapshot: Arc<Mutex<serde_json::Value>>,
    writes: Arc<Mutex<Vec<String>>>,
    queries: Arc<Mutex<Vec<String>>>,
}
#[async_trait::async_trait]
impl ProxyDatabaseTrait for SourceOnly {
    async fn query(&self, statement: Statement) -> Result<Vec<ProxyRow>, DbErr> {
        let sql = statement.to_string();
        if sql.starts_with("SELECT pg_advisory_xact_lock(") {
            return Ok(vec![]);
        }
        self.queries.lock().unwrap().push(sql.clone());
        if sql.starts_with("SELECT is_active,is_deleted FROM \"user\"") {
            assert!(sql.ends_with("FOR UPDATE"));
            return Ok(vec![ProxyRow::new(BTreeMap::from([
                ("is_active".into(), true.into()),
                ("is_deleted".into(), false.into()),
            ]))]);
        }
        if sql.starts_with("SELECT id,status,is_deleted FROM employee WHERE") {
            assert!(sql.ends_with("ORDER BY id FOR UPDATE"));
            return Ok(vec![]); // Explicit unlinked active company administrator fixture.
        }
        if sql.starts_with("SELECT jsonb_build_object('liabilities'")
            || sql.starts_with("WITH employees AS (")
        {
            assert!(!sql.contains("kabipay_ops"));
            assert!(sql.contains("tenant_id='"));
            return Ok(vec![ProxyRow::new(BTreeMap::from([(
                "snapshot".into(),
                serde_json::json!({"owned_fixture":"empty approved liability inputs"}).into(),
            )]))]);
        }
        if sql.starts_with("SELECT snapshot FROM payroll_draft_calculation") {
            let snapshot = self.snapshot.lock().unwrap().clone();
            if snapshot.is_null() {
                return Ok(vec![]);
            }
            return Ok(vec![ProxyRow::new(BTreeMap::from([(
                "snapshot".into(),
                snapshot.into(),
            )]))]);
        }
        if sql.contains("FROM payroll_review_state") {
            return Ok(vec![]);
        }
        if sql.contains("SELECT ps.scope_type") {
            return Ok(vec![ProxyRow::new(BTreeMap::from([(
                "scope_type".into(),
                "ALL".into(),
            )]))]);
        }
        if sql.contains("FROM \"payroll_cycle\"") {
            return Ok(vec![self.cycle.clone()]);
        }
        if sql.starts_with("SELECT hrms_payroll_input_fingerprint_v1(") {
            return Ok(vec![ProxyRow::new(BTreeMap::from([(
                "fingerprint".into(),
                "a".repeat(64).into(),
            )]))]);
        }
        if sql.starts_with("SELECT employee_id,revision FROM loan_employee_state") {
            return Ok(vec![]);
        }
        if sql.starts_with("SELECT COUNT(*) AS n FROM payslip") {
            return Ok(vec![ProxyRow::new(BTreeMap::from([(
                "n".into(),
                0i64.into(),
            )]))]);
        }
        Err(DbErr::Custom(format!(
            "source-only review cannot query {sql}"
        )))
    }
    async fn execute(&self, statement: Statement) -> Result<ProxyExecResult, DbErr> {
        let sql = statement.to_string();
        assert!(!sql.contains("kabipay_ops"));
        self.writes.lock().unwrap().push(sql);
        Ok(ProxyExecResult {
            last_insert_id: 0,
            rows_affected: 1,
        })
    }
}
#[tokio::test]
async fn repeated_existing_review_reads_never_select_ops_with_verified_date() {
    let tenant = Uuid::new_v4();
    let id = Uuid::new_v4();
    let now = chrono::Utc::now();
    let date = chrono::NaiveDate::from_ymd_opt(2026, 10, 19).unwrap();
    let cycle = ProxyRow::new(BTreeMap::from([
        ("id".into(), id.into()),
        ("tenant_id".into(), tenant.into()),
        ("name".into(), "Synthetic".into()),
        ("month".into(), 10i32.into()),
        ("year".into(), 2026i32.into()),
        ("status".into(), "DRAFT".into()),
        ("payment_date".into(), Some(date).into()),
        ("processed_by".into(), Option::<Uuid>::None.into()),
        (
            "processed_at".into(),
            Option::<chrono::DateTime<chrono::Utc>>::None.into(),
        ),
        ("created_at".into(), now.into()),
        ("updated_at".into(), now.into()),
    ]));
    let snapshot = serde_json::to_value(PayrollDraft {
        cycle_id: id,
        year: 2026,
        month: 10,
        revision: 1,
        fingerprint: "synthetic".into(),
        employees: vec![],
        can_finalize: false,
        finalization_block_reason: None,
        review: None,
        register: None,
        recalculation_required: false,
    })
    .unwrap();
    let queries = Arc::new(Mutex::new(vec![]));
    let db = Database::connect_proxy(
        DbBackend::Postgres,
        Arc::new(Box::new(SourceOnly {
            cycle,
            snapshot: Arc::new(Mutex::new(snapshot)),
            queries: queries.clone(),
            writes: Arc::new(Mutex::new(vec![])),
        })),
    )
    .await
    .unwrap();
    for _ in 0..2 {
        let prior = find_with_date(&db, tenant, id, date)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(prior.revision, 1);
    }
    assert_eq!(queries.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn public_existing_draft_read_never_loads_metadata_from_company() {
    let (db, tenant, id, _, _) = company().await;
    let context = crate::metadata_test_support::metadata(tenant, true).await;
    let draft = find(&db, tenant, &context, id).await.unwrap().unwrap();
    assert_eq!(draft.revision, 1);
    assert!(draft.can_finalize);
}
async fn company() -> (
    DatabaseConnection,
    Uuid,
    Uuid,
    Arc<Mutex<Vec<String>>>,
    Arc<Mutex<serde_json::Value>>,
) {
    company_with_date(true).await
}

async fn company_with_date(dated: bool) -> (
    DatabaseConnection,
    Uuid,
    Uuid,
    Arc<Mutex<Vec<String>>>,
    Arc<Mutex<serde_json::Value>>,
) {
    let tenant = Uuid::new_v4();
    let id = Uuid::new_v4();
    let now = chrono::Utc::now();
    let date = now.date_naive();
    let cycle = ProxyRow::new(BTreeMap::from([
        ("id".into(), id.into()),
        ("tenant_id".into(), tenant.into()),
        ("name".into(), "Synthetic".into()),
        ("month".into(), 10i32.into()),
        ("year".into(), 2026i32.into()),
        ("status".into(), "DRAFT".into()),
        ("payment_date".into(), dated.then_some(date).into()),
        ("processed_by".into(), Option::<Uuid>::None.into()),
        (
            "processed_at".into(),
            Option::<chrono::DateTime<chrono::Utc>>::None.into(),
        ),
        ("created_at".into(), now.into()),
        ("updated_at".into(), now.into()),
    ]));
    let queries = Arc::new(Mutex::new(vec![]));
    let writes = Arc::new(Mutex::new(vec![]));
    let snapshot = Arc::new(Mutex::new(serde_json::json!({
        "cycle_id": id, "revision": 1, "fingerprint": "initial", "employees": [{"employee_id":Uuid::new_v4(), "employee_label":"Synthetic", "outcome":"READY", "reason":null, "prepared":null}], "can_finalize": false
    })));
    let proxy = SourceOnly {
        cycle,
        snapshot: snapshot.clone(),
        queries: queries.clone(),
        writes: writes.clone(),
    };
    let db = Database::connect_proxy(DbBackend::Postgres, Arc::new(Box::new(proxy)))
        .await
        .unwrap();
    (db, tenant, id, writes, snapshot)
}

#[tokio::test]
async fn new_cycle_requires_payment_date_before_database_work() {
    let error = super::super::payroll_service::create_payroll_cycle(
        &DatabaseConnection::Disconnected,
        Uuid::new_v4(),
        "Synthetic payroll".into(),
        10,
        2026,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, KabiPayError::Validation(_)));
}

#[tokio::test]
async fn undated_uncalculated_cycle_can_set_explicit_payment_date() {
    let (db, tenant, id, writes, snapshot) = company_with_date(false).await;
    *snapshot.lock().unwrap() = serde_json::Value::Null;
    let context = crate::metadata_test_support::metadata(tenant, true).await;
    set_payment_date(
        &db,
        tenant,
        &prepare_claims(tenant),
        &context,
        id,
        context.business_date(),
        None,
    )
    .await
    .expect("an undated legacy cycle must be repairable before first calculation");
    assert!(writes.lock().unwrap().iter().any(|sql| sql.starts_with("UPDATE payroll_cycle SET payment_date=")));
}
#[tokio::test]
async fn payment_date_edit_never_loads_metadata_from_company() {
    let (db, tenant, id, writes, snapshot) = company().await;
    let context = crate::metadata_test_support::metadata(tenant, true).await;
    let tx = db.begin().await.unwrap();
    let reviewed: PayrollDraft = serde_json::from_value(snapshot.lock().unwrap().clone()).unwrap();
    let fingerprint = crate::services::loan_recovery::fingerprint(&tx, tenant, &context, &reviewed)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    snapshot.lock().unwrap()["fingerprint"] = fingerprint.into();
    set_payment_date(
        &db,
        tenant,
        &prepare_claims(tenant),
        &context,
        id,
        context.business_date(),
        Some(1),
    )
    .await
    .unwrap();
    assert!(writes
        .lock()
        .unwrap()
        .iter()
        .any(|sql| sql.starts_with("UPDATE payroll_cycle SET payment_date=")));
}

fn prepare_claims(tenant: Uuid) -> kabipay_common::context::ClientClaims {
    let mut claims = crate::metadata_test_support::claims(tenant);
    claims
        .permissions
        .push(super::super::payroll_approval::PREPARE.into());
    claims
        .permission_scopes
        .insert(super::super::payroll_approval::PREPARE.into(), "ALL".into());
    claims
}

#[tokio::test]
async fn generation_without_approval_cannot_reach_financial_or_email_writes() {
    let (db, tenant, id, writes, snapshot) = company().await;
    let entitlements = crate::metadata_test_support::metadata(tenant, true).await;
    let tx = db.begin().await.unwrap();
    let reviewed: PayrollDraft = serde_json::from_value(snapshot.lock().unwrap().clone()).unwrap();
    let fingerprint =
        super::super::loan_recovery::fingerprint(&tx, tenant, &entitlements, &reviewed)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    snapshot.lock().unwrap()["fingerprint"] = fingerprint.clone().into();
    let mut claims = crate::metadata_test_support::claims(tenant);
    claims
        .permissions
        .push(super::super::payroll_approval::GENERATE.into());
    claims.permission_scopes.insert(
        super::super::payroll_approval::GENERATE.into(),
        "ALL".into(),
    );
    let error = super::super::payroll_finalize::finalize_payroll_cycle(
        &db,
        tenant,
        &claims,
        &entitlements,
        id,
        1,
        &fingerprint,
        FinalizeAcknowledgement::default(),
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("submit and approve this exact payroll revision"),
        "{error}"
    );
    for sql in writes.lock().unwrap().iter() {
        assert!(
            !sql.contains("INSERT INTO payslip")
                && !sql.contains("UPDATE payroll_cycle")
                && !sql.contains("loan_posting")
                && !sql.contains("important_email_intent"),
            "financial or notification write happened before approval: {sql}"
        );
    }
}
#[tokio::test]
async fn payment_date_edit_rejects_wrong_tenant_metadata_before_company_work() {
    let (db, tenant, id, writes, _) = company().await;
    let context = crate::metadata_test_support::metadata(Uuid::new_v4(), true).await;
    assert!(set_payment_date(
        &db,
        tenant,
        &crate::metadata_test_support::claims(tenant),
        &context,
        id,
        context.business_date(),
        Some(1)
    )
    .await
    .is_err());
    assert!(
        writes.lock().unwrap().is_empty(),
        "wrong tenant opened company work"
    );
}

#[tokio::test]
async fn public_read_rejects_wrong_tenant_context_before_company_reads() {
    let tenant = Uuid::new_v4();
    let context = crate::metadata_test_support::metadata(Uuid::new_v4(), true).await;
    let error = find(
        &DatabaseConnection::Disconnected,
        tenant,
        &context,
        Uuid::new_v4(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, KabiPayError::Forbidden(_)));
}
