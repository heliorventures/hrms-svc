//! Explicit owned controls fixture; never reads a fallback database URL.
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, EntityTrait, Schema,
    Statement, Value,
};
use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf};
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
pub async fn fixture(key: &str) -> (DatabaseConnection, DatabaseConnection, String) {
    assert!(matches!(key, "leave" | "migration"));
    let path = PathBuf::from(
        std::env::var("KABIPAY_ATTENDANCE_CONTROLS_FIXTURE_MANIFEST")
            .expect("explicit owned manifest required"),
    );
    let bytes = std::fs::read(&path).unwrap();
    let m: Manifest =
        serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes)).unwrap();
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let root = m.root.canonicalize().unwrap();
    assert_eq!(m.kind, "owned-local-controls-fixture-v1");
    assert!(root.starts_with(workspace.join(".codex-tmp").canonicalize().unwrap()));
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("controls-fixture-"));
    assert_eq!(path.canonicalize().unwrap().parent().unwrap(), root);
    assert_eq!(m.host, "127.0.0.1");
    assert_eq!(m.user, "controls_fixture");
    let database = &m.databases[key];
    assert!(database.starts_with(&format!("hrms_controls_{key}_")));
    assert!(database
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let url = format!("postgres://{}@{}:{}/{}", m.user, m.host, m.port, database);
    let mut options = ConnectOptions::new(url.clone());
    options.sqlx_logging(false);
    let owner = Database::connect(options).await.unwrap();
    let target = owner
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_database() AS db,current_user AS usr,inet_server_port()::int AS port",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(target.try_get::<String>("", "db").unwrap(), *database);
    assert_eq!(target.try_get::<String>("", "usr").unwrap(), m.user);
    assert_eq!(
        target.try_get::<i32>("", "port").unwrap(),
        i32::from(m.port)
    );
    let schema = format!("attendance_controls_{}", Uuid::new_v4().simple());
    owner
        .execute_unprepared(&format!("CREATE SCHEMA {schema}"))
        .await
        .unwrap();
    let mut options = ConnectOptions::new(url);
    options
        .sqlx_logging(false)
        .set_schema_search_path(schema.clone());
    (Database::connect(options).await.unwrap(), owner, schema)
}
pub async fn table<E: EntityTrait>(db: &DatabaseConnection, entity: E) {
    let ddl = Schema::new(DbBackend::Postgres).create_table_from_entity(entity);
    db.execute(db.get_database_backend().build(&ddl))
        .await
        .unwrap();
}
pub async fn execute(db: &DatabaseConnection, sql: &str, values: Vec<Value>) {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        values,
    ))
    .await
    .unwrap();
}
pub async fn value<T: sea_orm::TryGetable>(
    db: &DatabaseConnection,
    sql: &str,
    values: Vec<Value>,
) -> T {
    db.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        values,
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "value")
    .unwrap()
}
pub async fn cleanup(db: DatabaseConnection, owner: DatabaseConnection, schema: String) {
    db.close().await.unwrap();
    assert!(
        schema.starts_with("attendance_controls_")
            && schema
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    );
    owner
        .execute_unprepared(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
}
