//! Explicit real fullchain receipt; never reads fallback application URLs.
use super::owned_runtime::{connect, identifier, restricted};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, Value};
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Deserialize)]
struct Manifest {
    kind: String,
    root: PathBuf,
    host: String,
    port: u16,
    user: String,
    databases: HashMap<String, String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    kind: String,
    source_manifest: PathBuf,
    domain: String,
    database: String,
    schema: String,
    tenant: Uuid,
    tenant_receipts: i64,
    directory: PathBuf,
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> T {
    let bytes = std::fs::read(path).unwrap();
    serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes)).unwrap()
}
pub async fn fixture() -> (DatabaseConnection, DatabaseConnection, String, Uuid, String) {
    let path = PathBuf::from(
        std::env::var("KABIPAY_TRAINING_FULLCHAIN_RECEIPT")
            .expect("explicit reserved fullchain receipt required"),
    );
    let receipt: Receipt = read(&path);
    let manifest: Manifest = read(&receipt.source_manifest);
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let root = manifest.root.canonicalize().unwrap();
    assert_eq!(receipt.kind, "owned-controls-fullchain-v1");
    assert_eq!(manifest.kind, "owned-local-controls-fixture-v1");
    assert!(root.starts_with(workspace.join(".codex-tmp").canonicalize().unwrap()));
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("controls-fixture-"));
    assert_eq!(
        receipt
            .source_manifest
            .canonicalize()
            .unwrap()
            .parent()
            .unwrap(),
        root
    );
    let directory = receipt.directory.canonicalize().unwrap();
    assert!(directory.starts_with(&root));
    assert_eq!(path.canonicalize().unwrap().parent().unwrap(), directory);
    assert_eq!(manifest.host, "127.0.0.1");
    assert_eq!(manifest.user, "controls_fixture");
    assert_eq!(
        manifest.databases.get(&receipt.domain),
        Some(&receipt.database)
    );
    assert!(receipt
        .database
        .starts_with(&format!("hrms_controls_{}_", receipt.domain)));
    identifier(&receipt.database);
    identifier(&receipt.schema);
    assert!(receipt.schema.starts_with("controls_chain_"));
    assert!(receipt.tenant_receipts >= 302 && !receipt.tenant.is_nil());
    let url = format!(
        "postgres://{}@{}:{}/{}",
        manifest.user, manifest.host, manifest.port, receipt.database
    );
    let owner = connect(url.clone(), &receipt.schema).await;
    let target=owner.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user AS usr,current_schema() AS schema,inet_server_port()::int AS port")).await.unwrap().unwrap();
    assert_eq!(
        target.try_get::<String>("", "db").unwrap(),
        receipt.database
    );
    assert_eq!(target.try_get::<String>("", "usr").unwrap(), manifest.user);
    assert_eq!(
        target.try_get::<String>("", "schema").unwrap(),
        receipt.schema
    );
    assert_eq!(
        target.try_get::<i32>("", "port").unwrap(),
        i32::from(manifest.port)
    );
    assert_eq!(
        value::<i64>(
            &owner,
            "SELECT count(*) AS value FROM databasechangelog",
            vec![]
        )
        .await,
        receipt.tenant_receipts
    );
    assert_eq!(value::<i64>(&owner,"SELECT count(*) AS value FROM databasechangelog WHERE id='0150-001-training-programmes'",vec![]).await,1);
    assert_eq!(
        value::<i64>(
            &owner,
            "SELECT count(*) AS value FROM training_programme",
            vec![]
        )
        .await,
        0
    );
    let (runtime, role) = restricted(&owner, &url, &receipt.schema, &directory).await;
    (runtime, owner, receipt.schema, receipt.tenant, role)
}
pub async fn execute(db: &DatabaseConnection, query: &str, values: Vec<Value>) {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        query,
        values,
    ))
    .await
    .unwrap();
}
pub async fn value<T: sea_orm::TryGetable>(
    db: &DatabaseConnection,
    query: &str,
    values: Vec<Value>,
) -> T {
    db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        query,
        values,
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "value")
    .unwrap()
}
pub async fn cleanup(db: DatabaseConnection, owner: DatabaseConnection, role: String) {
    db.close().await.unwrap();
    assert!(identifier(&role).starts_with("training_runtime_"));
    owner
        .execute_unprepared(&format!("DROP OWNED BY {role};DROP ROLE {role}"))
        .await
        .unwrap();
    // Parent owns the reserved fullchain schema and its retained acceptance evidence.
    owner.close().await.unwrap();
}
