//! Guarded, root-owned disposable Auth database fixture; no fallback URL.
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult,
    Statement, Value,
};
use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;
#[derive(Deserialize)]
struct Manifest {
    kind: String,
    root: PathBuf,
    data: PathBuf,
    host: String,
    port: u16,
    user: String,
    databases: HashMap<String, String>,
}
#[derive(FromQueryResult)]
struct Target {
    database: String,
    username: String,
    port: i32,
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
pub async fn scalar<T: sea_orm::TryGetable>(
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

pub async fn owned_fixture() -> (DatabaseConnection, DatabaseConnection, String) {
    let path = PathBuf::from(
        std::env::var("KABIPAY_CLIENT_SESSION_FIXTURE_MANIFEST")
            .expect("explicit fixture manifest required"),
    );
    let bytes = std::fs::read(&path).unwrap();
    let manifest: Manifest =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes)).unwrap();
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let allowed = workspace.join(".codex-tmp").canonicalize().unwrap();
    let root = manifest.root.canonicalize().unwrap();
    assert_eq!(manifest.kind, "owned-local-controls-fixture-v1");
    assert!(root.starts_with(&allowed));
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("controls-fixture-"));
    assert_eq!(path.canonicalize().unwrap().parent().unwrap(), root);
    assert_eq!(manifest.host, "127.0.0.1");
    assert_eq!(manifest.user, "controls_fixture");
    let database = manifest.databases.get("auth").expect("auth database");
    assert!(database.starts_with("hrms_controls_auth_"));
    assert!(database
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'_'));
    let url = format!(
        "postgres://{}@{}:{}/{}",
        manifest.user, manifest.host, manifest.port, database
    );
    let mut options = ConnectOptions::new(url.clone());
    options.sqlx_logging(false);
    let admin = Database::connect(options)
        .await
        .expect("owned fixture connection");
    let target = admin.query_one(Statement::from_string(DbBackend::Postgres,
        "SELECT current_database() AS database,current_user AS username,inet_server_port()::integer AS port")).await.unwrap().unwrap();
    let target = Target::from_query_result(&target, "").unwrap();
    assert_eq!(&target.database, database);
    assert_eq!(target.username, manifest.user);
    assert_eq!(target.port, i32::from(manifest.port));
    let data = manifest
        .data
        .canonicalize()
        .expect("owned cluster data directory");
    assert_eq!(data, root.join("data").canonicalize().unwrap());
    let actual = admin
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_setting('data_directory') AS data".to_owned(),
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        PathBuf::from(actual.try_get::<String>("", "data").unwrap())
            .canonicalize()
            .unwrap(),
        data
    );
    // Synthetic metadata is confined to the verified, owned Auth fixture database.
    admin.execute_unprepared("CREATE SCHEMA IF NOT EXISTS kabipay_ops; CREATE TABLE IF NOT EXISTS kabipay_ops.module(id uuid PRIMARY KEY,code text NOT NULL); INSERT INTO kabipay_ops.module(id,code) SELECT gen_random_uuid(),'EMPLOYEE' WHERE NOT EXISTS(SELECT 1 FROM kabipay_ops.module WHERE upper(btrim(code))='EMPLOYEE')").await.unwrap();
    let schema = format!("client_session_test_{}", Uuid::new_v4().simple());
    admin
        .execute_unprepared(&format!("CREATE SCHEMA \"{schema}\""))
        .await
        .unwrap();
    let mut options = ConnectOptions::new(url);
    options
        .sqlx_logging(false)
        .set_schema_search_path(schema.clone());
    let db = Database::connect(options).await.unwrap();
    db.execute_unprepared(r#"
CREATE TABLE "user"(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,username text NOT NULL,email text,password_hash text NOT NULL,
 must_change_password boolean NOT NULL DEFAULT false,is_active boolean NOT NULL DEFAULT true,mfa_enabled boolean NOT NULL DEFAULT false,
 mfa_secret text,last_login_at timestamptz,is_deleted boolean NOT NULL DEFAULT false,deleted_at timestamptz,deleted_by uuid,
 created_at timestamptz NOT NULL DEFAULT now(),updated_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE user_session(id uuid PRIMARY KEY,user_id uuid NOT NULL,token_hash text NOT NULL,ip_address text,user_agent text,created_at timestamptz NOT NULL,expires_at timestamptz NOT NULL);
CREATE TABLE employee(id uuid PRIMARY KEY,tenant_id uuid,user_id uuid,is_deleted boolean DEFAULT false,status text DEFAULT 'ACTIVE');
CREATE TABLE user_role(user_id uuid,role_id uuid,assigned_at timestamptz DEFAULT now());
CREATE TABLE role(id uuid PRIMARY KEY,tenant_id uuid,name text,description text,is_system_role boolean DEFAULT false,is_deleted boolean DEFAULT false,deleted_at timestamptz,deleted_by uuid,created_at timestamptz DEFAULT now(),updated_at timestamptz DEFAULT now());
CREATE TABLE permission(id uuid PRIMARY KEY,resource text,action text,module_id uuid,description text,created_at timestamptz DEFAULT now(),updated_at timestamptz DEFAULT now());
CREATE TABLE role_permission(role_id uuid,permission_id uuid,created_at timestamptz DEFAULT now());
CREATE TABLE permission_scope(id uuid PRIMARY KEY,tenant_id uuid,role_id uuid,resource text,action text,scope_type text,created_at timestamptz DEFAULT now(),updated_at timestamptz DEFAULT now());
"#).await.unwrap();
    let xml = include_str!("../../../../../hrms-database/changelog/migrations/0144_client_session_families/client_session_families.xml");
    let migration = xml
        .split("<![CDATA[")
        .nth(1)
        .unwrap()
        .split("]]>")
        .next()
        .unwrap()
        .replace("${schema}", &schema);
    db.execute_unprepared(&migration)
        .await
        .expect("0144 migration");
    let rollback = xml
        .split("<![CDATA[")
        .nth(2)
        .unwrap()
        .split("]]>")
        .next()
        .unwrap()
        .replace("${schema}", &schema);
    db.execute_unprepared(&rollback)
        .await
        .expect("empty migration rollback");
    db.execute_unprepared(&migration)
        .await
        .expect("0144 reapply after empty rollback");
    let review = include_str!("../../../../../hrms-database/changelog/migrations/0158_review_workflow_hardening/review_workflow_hardening.xml");
    let activity = review
        .split("<![CDATA[")
        .skip(1)
        .filter_map(|part| part.split("]]>").next())
        .find(|part| part.contains("-- session-activity:"))
        .expect("0158 session activity block")
        .replace("${schema}", &schema);
    db.execute_unprepared(&activity)
        .await
        .expect("0158 session activity");
    (admin, db, schema)
}
