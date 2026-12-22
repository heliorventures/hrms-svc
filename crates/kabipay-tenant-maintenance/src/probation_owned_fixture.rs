//! Shared admission for the exact retained synthetic Leave full-chain fixture.
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use uuid::Uuid;

pub async fn connect(user: &str) -> (DatabaseConnection, Uuid) {
    assert!(matches!(
        user,
        "controls_fixture" | "employee" | "leave" | "maintenance"
    ));
    let path = std::fs::canonicalize(
        std::env::var("HRMS_PROBATION_FIXTURE_MANIFEST")
            .expect("explicit fixture manifest required"),
    )
    .unwrap();
    let m: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&path)
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(m["kind"], "owned-local-controls-fixture-v1");
    assert_eq!(m["host"], "127.0.0.1");
    assert_eq!(m["user"], "controls_fixture");
    let root = std::fs::canonicalize(m["root"].as_str().unwrap()).unwrap();
    let workspace = std::fs::canonicalize(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(path.parent().unwrap(), root);
    assert_eq!(root.parent().unwrap(), workspace.join(".codex-tmp"));
    assert_eq!(
        root.file_name().unwrap().to_str().unwrap(),
        format!("controls-fixture-{}", m["fixtureId"].as_str().unwrap())
    );
    let runtime_path = std::fs::canonicalize(
        std::env::var("HRMS_PROBATION_RUNTIME_RECEIPT")
            .expect("explicit current runtime receipt required even for seed admission"),
    )
    .unwrap();
    assert_eq!(runtime_path.parent().unwrap().parent().unwrap(), root);
    let runtime: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&runtime_path)
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(runtime["kind"], "owned-probation-runtime-v1");
    let source_path = std::fs::canonicalize(runtime["sourceReceipt"].as_str().unwrap()).unwrap();
    assert_eq!(source_path.parent().unwrap().parent().unwrap(), root);
    let receipt: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&source_path)
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    assert_eq!(receipt["kind"], "owned-controls-fullchain-v1");
    assert_eq!(receipt["domain"], "leave");
    assert_eq!(
        std::fs::canonicalize(receipt["sourceManifest"].as_str().unwrap()).unwrap(),
        path
    );
    let database = m["databases"]["leave"].as_str().unwrap();
    assert_eq!(
        database,
        format!(
            "hrms_controls_leave_{}",
            &m["fixtureId"].as_str().unwrap()[..12]
        )
    );
    assert_eq!(receipt["database"], database);
    assert_eq!(runtime["database"], database);
    assert_eq!(runtime["schema"], receipt["schema"]);
    assert_eq!(runtime["tenant"], receipt["tenant"]);
    assert_eq!(
        std::fs::canonicalize(runtime["sourceManifest"].as_str().unwrap()).unwrap(),
        path
    );
    let schema = receipt["schema"].as_str().unwrap();
    assert!(
        schema.starts_with("controls_chain_")
            && schema
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    );
    let port = m["port"].as_u64().unwrap();
    assert!((1..=65535).contains(&port));
    let login = if user == "controls_fixture" {
        user.to_owned()
    } else {
        let role = runtime["roles"][user].as_str().unwrap();
        assert!(
            role.starts_with(&format!("probation_{user}_"))
                && role
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        );
        role.to_owned()
    };
    let mut options =
        ConnectOptions::new(format!("postgres://{login}@127.0.0.1:{port}/{database}"));
    options.max_connections(1);
    let db = Database::connect(options).await.unwrap();
    let row=db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user AS who,inet_server_port() AS port,(SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname=current_user) AS elevated")).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "db").unwrap(), database);
    assert_eq!(row.try_get::<String>("", "who").unwrap(), login);
    assert_eq!(row.try_get::<i32>("", "port").unwrap(), port as i32);
    if user != "controls_fixture" {
        assert!(!row.try_get::<bool>("", "elevated").unwrap());
    }
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("SET search_path TO {schema},public"),
    ))
    .await
    .unwrap();
    if user == "controls_fixture" {
        let row = db
            .query_one(Statement::from_string(
                DbBackend::Postgres,
                "SELECT count(*) AS n,min(tenant_id::text) AS tenant FROM tenant_email_settings",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get::<i64>("", "n").unwrap(), 1);
        assert_eq!(
            row.try_get::<String>("", "tenant").unwrap(),
            receipt["tenant"].as_str().unwrap()
        );
    }
    (
        db,
        Uuid::parse_str(receipt["tenant"].as_str().unwrap()).unwrap(),
    )
}
