//! Grants are read from the reviewed Python column contract exported for this receipt.
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};
use std::{collections::BTreeMap, path::Path};
use uuid::Uuid;

pub(super) fn identifier(value: &str) -> &str {
    assert!(
        !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    );
    value
}
pub(super) async fn connect(url: String, schema: &str) -> DatabaseConnection {
    let mut options = ConnectOptions::new(url);
    options
        .sqlx_logging(false)
        .set_schema_search_path(schema.to_owned());
    Database::connect(options).await.unwrap()
}
pub(super) async fn restricted(
    owner: &DatabaseConnection,
    url: &str,
    schema: &str,
    directory: &Path,
) -> (DatabaseConnection, String) {
    let role = format!("training_runtime_{}", Uuid::new_v4().simple());
    owner.execute_unprepared(&format!("CREATE ROLE {role} LOGIN NOINHERIT NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;GRANT USAGE ON SCHEMA {schema} TO {role}")).await.unwrap();
    let columns: BTreeMap<String, BTreeMap<String, Vec<String>>> = serde_json::from_slice(
        &std::fs::read(directory.join("training-columns.json"))
            .expect("export reviewed training_columns.py beside receipt"),
    )
    .unwrap();
    assert!(columns.len() >= 14 && columns.contains_key("training_command_receipt"));
    for (table, rights) in columns {
        identifier(&table);
        for (operation, names) in rights {
            assert!(matches!(operation.as_str(), "select" | "insert" | "update"));
            assert!(!names.is_empty());
            let names = names
                .iter()
                .map(|name| format!("\"{}\"", identifier(name)))
                .collect::<Vec<_>>()
                .join(",");
            owner
                .execute_unprepared(&format!(
                    "GRANT {operation}({names}) ON \"{schema}\".\"{table}\" TO {role}"
                ))
                .await
                .unwrap();
        }
    }
    // The owned server uses loopback trust. No password or application URL is read.
    let runtime_url = url.replacen(
        "postgres://controls_fixture@",
        &format!("postgres://{role}@"),
        1,
    );
    let db = connect(runtime_url, schema).await;
    let binding =
        super::owned_fixture::value::<String>(&db, "SELECT current_user::text AS value", vec![])
            .await;
    assert_eq!(binding, role);
    assert!(!super::owned_fixture::value::<bool>(&db,"SELECT rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls OR rolinherit AS value FROM pg_roles WHERE rolname=current_user",vec![]).await);
    assert_eq!(super::owned_fixture::value::<i64>(&db,"SELECT count(*) AS value FROM pg_auth_members WHERE member=(SELECT oid FROM pg_roles WHERE rolname=current_user)",vec![]).await,0);
    assert!(db
        .execute_unprepared("SELECT password_hash FROM \"user\" LIMIT 0")
        .await
        .is_err());
    assert!(db
        .execute_unprepared("UPDATE training_step_progress SET evidence=evidence WHERE false")
        .await
        .is_err());
    assert!(db
        .execute_unprepared("DELETE FROM training_assignment_event WHERE false")
        .await
        .is_err());
    assert!(db
        .execute_unprepared("CREATE TABLE training_forbidden_ddl(id int)")
        .await
        .is_err());
    (db, role)
}
