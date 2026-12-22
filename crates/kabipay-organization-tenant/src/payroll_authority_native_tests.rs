use super::*;
use sea_orm::{ConnectOptions, Database, TransactionTrait};
use std::path::PathBuf;

#[tokio::test]
#[ignore = "requires explicit root-reserved organization fullchain fixture"]
async fn native_cloned_authority_marker_cannot_escape_the_verified_transaction() {
    let path = PathBuf::from(std::env::var("KABIPAY_ORGANIZATION_PAYABLE_FIXTURE").expect("explicit owned receipt required")).canonicalize().unwrap();
    let record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(record["kind"], "owned-organization-payable-fixture-v1");
    assert_eq!(record["domain"], "migration");
    let manifest_path = PathBuf::from(record["sourceManifest"].as_str().unwrap()).canonicalize().unwrap();
    let raw = std::fs::read_to_string(&manifest_path).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap();
    assert_eq!(manifest["kind"], "owned-local-controls-fixture-v1");
    assert_eq!(manifest["host"], "127.0.0.1");
    assert_eq!(manifest["user"], "controls_fixture");
    let root = PathBuf::from(manifest["root"].as_str().unwrap()).canonicalize().unwrap();
    assert_eq!(manifest_path.parent().unwrap(), root);
    assert_eq!(root.parent().unwrap(), PathBuf::from("D:/work/heliorventures/.codex-tmp").canonicalize().unwrap());
    assert_eq!(path.parent().unwrap().parent().unwrap(), root);
    let database = record["database"].as_str().unwrap();
    assert_eq!(database, manifest["databases"]["migration"].as_str().unwrap());
    assert_eq!(database, format!("hrms_controls_migration_{}", &manifest["fixtureId"].as_str().unwrap()[..12]));
    let schema = record["schema"].as_str().unwrap();
    assert!(schema.starts_with("controls_chain_") && schema.len()<64 && schema.bytes().all(|b| b.is_ascii_alphanumeric() || b==b'_'));
    let role = record["runtimeRole"].as_str().unwrap();
    let directory = path.parent().unwrap().file_name().unwrap().to_str().unwrap().strip_prefix("fullchain-").unwrap();
    assert_eq!(role, format!("org_payable_native_{}", &directory[..16]));
    let port = manifest["port"].as_u64().filter(|p| *p>1024 && *p<65536).unwrap();
    let mut options = ConnectOptions::new(format!("postgres://{role}@127.0.0.1:{port}/{database}?sslmode=disable"));
    options.set_schema_search_path(format!("{schema},public")).max_connections(2).sqlx_logging(false);
    let db = Database::connect(options).await.unwrap();
    let identity = db.query_one(statement("SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_schema() AS schema", vec![])).await.unwrap().unwrap();
    assert_eq!(identity.try_get::<String>("", "db").unwrap(), database);
    assert_eq!(identity.try_get::<String>("", "actor").unwrap(), role);
    assert_eq!(identity.try_get::<String>("", "host").unwrap(), "127.0.0.1");
    assert_eq!(identity.try_get::<i64>("", "port").unwrap(), port as i64);
    assert_eq!(identity.try_get::<String>("", "schema").unwrap(), schema);
    let first = db.begin().await.unwrap();
    let original = TransactionBinding::load(&first).await.unwrap();
    let escaped = original.clone();
    original.require(&first).await.unwrap();
    first.commit().await.unwrap();
    let next = db.begin().await.unwrap();
    assert!(matches!(escaped.require(&next).await, Err(kabipay_common::KabiPayError::Forbidden(_))));
    let fresh = TransactionBinding::load(&next).await.unwrap();
    fresh.require(&next).await.unwrap();
    next.rollback().await.unwrap();
    let concurrent_a = db.begin().await.unwrap();
    let concurrent_b = db.begin().await.unwrap();
    let marker = TransactionBinding::load(&concurrent_a).await.unwrap().clone();
    assert!(matches!(marker.require(&concurrent_b).await, Err(kabipay_common::KabiPayError::Forbidden(_))));
    concurrent_a.rollback().await.unwrap();
    concurrent_b.rollback().await.unwrap();
}
