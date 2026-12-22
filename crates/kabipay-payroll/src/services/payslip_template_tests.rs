//! Persistence and tenant-boundary checks without a live company database.
use super::{payroll_service::upsert_payroll_compliance_setting, payslip_template};
use chrono::Utc;
use sea_orm::entity::prelude::async_trait;
use sea_orm::{
    Database, DbBackend, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow, Statement,
};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug)]
struct SettingsProxy {
    responses: Mutex<VecDeque<Vec<ProxyRow>>>,
    queries: Arc<Mutex<Vec<String>>>,
    statements: Arc<Mutex<Vec<Statement>>>,
    fail: bool,
}

#[async_trait::async_trait]
impl ProxyDatabaseTrait for SettingsProxy {
    async fn query(&self, statement: Statement) -> Result<Vec<ProxyRow>, DbErr> {
        self.queries.lock().unwrap().push(statement.to_string());
        self.statements.lock().unwrap().push(statement);
        if self.fail {
            return Err(DbErr::Custom("settings unavailable".into()));
        }
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| DbErr::Custom("unexpected query".into()))
    }
    async fn execute(&self, _statement: Statement) -> Result<ProxyExecResult, DbErr> {
        Err(DbErr::Custom("unexpected non-returning write".into()))
    }
}

fn row(tenant: Uuid, template: &str) -> ProxyRow {
    row_with_fields(tenant, template, super::payslip_employee_fields::defaults())
}

pub(super) fn row_with_fields(tenant: Uuid, template: &str, fields: Vec<String>) -> ProxyRow {
    row_with_address(tenant, template, fields, None)
}

fn row_with_address(
    tenant: Uuid,
    template: &str,
    fields: Vec<String>,
    address: Option<&str>,
) -> ProxyRow {
    let now = Utc::now();
    ProxyRow::new(BTreeMap::from([
        ("id".into(), Uuid::new_v4().into()),
        ("tenant_id".into(), tenant.into()),
        ("employer_tan".into(), Option::<String>::None.into()),
        ("employer_legal_name".into(), Option::<String>::None.into()),
        ("base_salary_component_code".into(), "BASIC".into()),
        ("arrear_salary_component_code".into(), "ARREAR".into()),
        ("payslip_header_title".into(), Option::<String>::None.into()),
        (
            "payslip_company_address".into(),
            address.map(str::to_owned).into(),
        ),
        (
            "payslip_logo_file_storage_id".into(),
            Option::<Uuid>::None.into(),
        ),
        ("payslip_template".into(), template.into()),
        (
            "payslip_employee_fields".into(),
            serde_json::json!(fields).into(),
        ),
        ("created_at".into(), now.into()),
        ("updated_at".into(), now.into()),
    ]))
}

pub(super) async fn connection(
    responses: Vec<Vec<ProxyRow>>,
    fail: bool,
) -> (sea_orm::DatabaseConnection, Arc<Mutex<Vec<String>>>) {
    let (db, queries, _) = connection_with_statements(responses, fail).await;
    (db, queries)
}

async fn connection_with_statements(
    responses: Vec<Vec<ProxyRow>>,
    fail: bool,
) -> (
    sea_orm::DatabaseConnection,
    Arc<Mutex<Vec<String>>>,
    Arc<Mutex<Vec<Statement>>>,
) {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let statements = Arc::new(Mutex::new(Vec::new()));
    let db = Database::connect_proxy(
        DbBackend::Postgres,
        Arc::new(Box::new(SettingsProxy {
            responses: Mutex::new(responses.into()),
            queries: Arc::clone(&queries),
            statements: Arc::clone(&statements),
            fail,
        })),
    )
    .await
    .unwrap();
    (db, queries, statements)
}

#[tokio::test]
async fn payslip_template_reads_only_the_requested_tenant() {
    let tenant = Uuid::new_v4();
    let (db, queries) = connection(vec![vec![row(tenant, "TABLE")]], false).await;
    assert_eq!(payslip_template::load(&db, tenant).await.unwrap(), "TABLE");
    let queries = queries.lock().unwrap();
    assert_eq!(queries.len(), 1);
    assert!(
        queries[0].starts_with("SELECT \"payroll_compliance_setting\".\"payslip_template\" FROM")
    );
    assert!(queries[0].contains(&format!("\"tenant_id\" = '{}'", tenant)));
}

#[tokio::test]
async fn payslip_template_absence_defaults_but_read_failure_does_not() {
    let (db, _) = connection(vec![vec![]], false).await;
    assert_eq!(
        payslip_template::load(&db, Uuid::new_v4()).await.unwrap(),
        "EXISTING"
    );
    let (db, _) = connection(vec![], true).await;
    assert!(payslip_template::load(&db, Uuid::new_v4()).await.is_err());
}

#[tokio::test]
async fn payslip_template_omitted_update_does_not_overwrite_saved_selection() {
    let tenant = Uuid::new_v4();
    let saved = row(tenant, "TABLE");
    let (db, queries) = connection(vec![vec![saved.clone()], vec![saved]], false).await;
    let result = upsert_payroll_compliance_setting(
        &db, tenant, None, None, None, None, None, None, None, None, None,
    )
    .await
    .unwrap();
    assert_eq!(result.payslip_template, "TABLE");
    let queries = queries.lock().unwrap();
    let update = queries
        .iter()
        .find(|query| query.starts_with("UPDATE"))
        .unwrap();
    let assignments = update.split(" RETURNING ").next().unwrap();
    assert!(!assignments.contains("payslip_template"), "{update}");
    assert!(!assignments.contains("payslip_employee_fields"), "{update}");
}

#[tokio::test]
async fn employee_fields_explicit_empty_selection_is_persisted() {
    let tenant = Uuid::new_v4();
    let (db, queries) = connection(
        vec![
            vec![row(tenant, "TABLE")],
            vec![row_with_fields(tenant, "TABLE", vec![])],
        ],
        false,
    )
    .await;
    let result = upsert_payroll_compliance_setting(
        &db,
        tenant,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(vec![]),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.payslip_employee_fields, serde_json::json!([]));
    assert_eq!(result.payslip_template, "TABLE");
    assert!(queries
        .lock()
        .unwrap()
        .iter()
        .any(|query| query.contains("\"payslip_employee_fields\" = '[]'")));
}

#[tokio::test]
async fn invalid_employee_field_selection_is_rejected_before_database_access() {
    let tenant = Uuid::new_v4();
    let (db, queries) = connection(vec![], false).await;
    let result = upsert_payroll_compliance_setting(
        &db,
        tenant,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(vec!["BANK_ACCOUNT".into()]),
        None,
    )
    .await;
    assert!(result.is_err());
    assert!(queries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn payslip_template_explicit_update_is_persisted() {
    let tenant = Uuid::new_v4();
    let saved = row(tenant, "EXISTING");
    let (db, queries) = connection(vec![vec![saved], vec![row(tenant, "TABLE")]], false).await;
    let result = upsert_payroll_compliance_setting(
        &db,
        tenant,
        None,
        None,
        None,
        None,
        None,
        None,
        Some("TABLE".into()),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.payslip_template, "TABLE");
    let queries = queries.lock().unwrap();
    assert!(queries
        .iter()
        .any(|query| query.contains("\"payslip_template\" = 'TABLE'")));
}

#[tokio::test]
async fn payslip_company_address_insert_and_update_are_normalized_and_tenant_scoped() {
    for existing in [false, true] {
        let tenant = Uuid::new_v4();
        let address = "801, Business Court\nPune - 411038";
        let template = if existing { "TABLE" } else { "EXISTING" };
        let saved = row_with_address(
            tenant,
            template,
            super::payslip_employee_fields::defaults(),
            Some(address),
        );
        let initial = if existing {
            vec![row(tenant, "TABLE")]
        } else {
            vec![]
        };
        let (db, queries, statements) =
            connection_with_statements(vec![initial, vec![saved]], false).await;
        let result = upsert_payroll_compliance_setting(
            &db,
            tenant,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(Some("  801, Business Court\r\nPune - 411038  ".into())),
        )
        .await
        .unwrap();
        assert_eq!(result.payslip_company_address.as_deref(), Some(address));
        assert_eq!(result.payslip_template, template);
        let queries = queries.lock().unwrap();
        assert!(queries[0].contains(&format!("\"tenant_id\" = '{}'", tenant)));
        let write = &queries[1];
        assert!(write.contains("payslip_company_address"));
        // Inspect the bound value: SQL display escapes newlines for diagnostics.
        let statements = statements.lock().unwrap();
        assert!(statements[1]
            .values
            .as_ref()
            .unwrap()
            .0
            .contains(&sea_orm::Value::String(Some(Box::new(address.to_owned())))));
        if !existing {
            assert!(write.contains(&tenant.to_string()));
        }
    }
}

#[tokio::test]
async fn payslip_company_address_omission_preserves_and_explicit_null_or_blank_clears() {
    for input in [None, Some(None), Some(Some(" \n ".into()))] {
        let tenant = Uuid::new_v4();
        let address = "Saved company address";
        let saved = row_with_address(
            tenant,
            "TABLE",
            super::payslip_employee_fields::defaults(),
            Some(address),
        );
        let expected = input.is_none().then_some(address);
        let returned = row_with_address(
            tenant,
            "TABLE",
            super::payslip_employee_fields::defaults(),
            expected,
        );
        let (db, queries) = connection(vec![vec![saved], vec![returned]], false).await;
        let result = upsert_payroll_compliance_setting(
            &db, tenant, None, None, None, None, None, None, None, None, input,
        )
        .await
        .unwrap();
        assert_eq!(result.payslip_company_address.as_deref(), expected);
        let queries = queries.lock().unwrap();
        let assignments = queries[1].split(" RETURNING ").next().unwrap();
        if expected.is_some() {
            assert!(!assignments.contains("payslip_company_address"));
        } else {
            assert!(assignments.contains("\"payslip_company_address\" = NULL"));
        }
    }
}

#[tokio::test]
async fn invalid_payslip_company_address_is_rejected_before_database_access() {
    let (db, queries) = connection(vec![], false).await;
    let result = upsert_payroll_compliance_setting(
        &db,
        Uuid::new_v4(),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(Some("a".repeat(1001))),
    )
    .await;
    assert!(result.is_err());
    assert!(queries.lock().unwrap().is_empty());
}
