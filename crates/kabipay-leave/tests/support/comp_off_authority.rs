//! Exact fullchain/receipt guard; owner facts never expand the business role.
use chrono::NaiveDate;
use kabipay_common::tenant_business_clock::TenantBusinessClock;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use uuid::Uuid;

pub struct Fixture {
    pub owner: DatabaseConnection,
    pub runtime: DatabaseConnection,
    pub record: Value,
    pub tenant: Uuid,
    pub actor: Uuid,
    pub role: Uuid,
    pub scope: Uuid,
    pub employee: Uuid,
    pub slot: usize,
    pub directory: PathBuf,
    pub date: NaiveDate,
    pub clock: TenantBusinessClock,
}
pub fn sql(text: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, text, values)
}
fn uid(record: &Value, field: &str) -> Uuid {
    let id = Uuid::parse_str(record[field].as_str().unwrap()).unwrap();
    assert!(!id.is_nil());
    id
}
fn read(path: &std::path::Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap();
    serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap()
}
impl Fixture {
    pub async fn load() -> Self {
        let path = PathBuf::from(
            std::env::var("KABIPAY_COMP_OFF_AUTHORITY_FIXTURE")
                .expect("explicit comp-off receipt required"),
        )
        .canonicalize()
        .unwrap();
        let record = read(&path);
        assert_eq!(record["kind"], "owned-comp-off-authority-v1");
        let manifest_path = PathBuf::from(record["sourceManifest"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        let manifest = read(&manifest_path);
        assert_eq!(manifest["kind"], "owned-local-controls-fixture-v1");
        assert_eq!(manifest["host"], "127.0.0.1");
        assert_eq!(manifest["user"], "controls_fixture");
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .unwrap();
        let root = PathBuf::from(manifest["root"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        assert_eq!(
            root.parent().unwrap(),
            workspace.join(".codex-tmp").canonicalize().unwrap()
        );
        assert_eq!(manifest_path.parent().unwrap(), root);
        let fixture_id = manifest["fixtureId"].as_str().unwrap();
        assert_eq!(fixture_id.len(), 32);
        assert!(fixture_id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            root.file_name().unwrap().to_str().unwrap(),
            format!("controls-fixture-{fixture_id}")
        );
        let source_path = PathBuf::from(record["sourceReceipt"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        assert_eq!(source_path.parent().unwrap().parent().unwrap(), root);
        assert_eq!(
            path.parent().unwrap().parent().unwrap(),
            source_path.parent().unwrap()
        );
        assert_eq!(
            hex::encode(Sha256::digest(std::fs::read(&source_path).unwrap())),
            record["sourceReceiptSha256"].as_str().unwrap()
        );
        let source = read(&source_path);
        assert_eq!(source["kind"], "owned-controls-fullchain-v1");
        assert_eq!(source["domain"], "leave");
        let receipt_count = source["tenantReceipts"].as_u64().expect("migration count required");
        assert!([312, 318, 321].contains(&receipt_count), "unreviewed migration chain length");
        if let Some(child_count) = record.get("tenantReceipts") {
            assert_eq!(child_count.as_u64(), Some(receipt_count));
        }
        for field in [
            "database",
            "schema",
            "tenant",
            "sourceManifest",
            "migrationReceiptSha256",
        ] {
            assert_eq!(source[field], record[field]);
        }
        assert_eq!(record["database"], manifest["databases"]["leave"]);
        assert_eq!(
            record["database"].as_str().unwrap(),
            format!("hrms_controls_leave_{}", &fixture_id[..12])
        );
        let run = record["run"].as_str().unwrap();
        assert_eq!(run.len(), 32);
        assert!(run.bytes().all(|b| b.is_ascii_hexdigit()));
        let directory = path.parent().unwrap().to_owned();
        assert_eq!(
            directory.file_name().unwrap().to_str().unwrap(),
            format!("comp-off-authority-{run}")
        );
        let runtime_role = record["runtimeRole"].as_str().unwrap();
        assert_eq!(runtime_role, format!("compoff_auth_{}", &run[..16]));
        let schema = record["schema"].as_str().unwrap();
        assert!(
            schema.starts_with("controls_chain_")
                && schema.len() < 64
                && schema
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        );
        let port = manifest["port"]
            .as_u64()
            .filter(|p| *p > 1024 && *p < 65536)
            .unwrap();
        let database = record["database"].as_str().unwrap();
        let connect = |user: &str, maximum| {
            let mut options = ConnectOptions::new(format!(
                "postgres://{user}@127.0.0.1:{port}/{database}?sslmode=disable"
            ));
            options
                .set_schema_search_path(format!("{schema},public"))
                .max_connections(maximum)
                .sqlx_logging(false);
            options
        };
        let owner = Database::connect(connect("controls_fixture", 4))
            .await
            .unwrap();
        let runtime = Database::connect(connect(runtime_role, 1)).await.unwrap();
        let expected_data = PathBuf::from(manifest["data"].as_str().expect("fixture data path"))
            .canonicalize().unwrap();
        assert_eq!(expected_data, root.join("data").canonicalize().unwrap());
        let actual_data: String = owner.query_one(sql("SHOW data_directory", vec![])).await.unwrap().unwrap()
            .try_get("", "data_directory").unwrap();
        assert_eq!(PathBuf::from(actual_data).canonicalize().unwrap(), expected_data);
        for (db, expected_user) in [(&owner, "controls_fixture"), (&runtime, runtime_role)] {
            let live = db.query_one(sql("SELECT current_database() AS db,current_user::text AS actor,current_schema() AS schema,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port",vec![])).await.unwrap().unwrap();
            assert_eq!(live.try_get::<String>("", "db").unwrap(), database);
            assert_eq!(live.try_get::<String>("", "actor").unwrap(), expected_user);
            assert_eq!(live.try_get::<String>("", "schema").unwrap(), schema);
            assert_eq!(live.try_get::<String>("", "host").unwrap(), "127.0.0.1");
            assert_eq!(live.try_get::<i64>("", "port").unwrap(), port as i64);
        }
        let tenant = uid(&record, "tenant");
        let settings = owner
            .query_all(sql(
                "SELECT tenant_id FROM tenant_email_settings LIMIT 2",
                vec![],
            ))
            .await
            .unwrap();
        assert_eq!(settings.len(), 1);
        assert_eq!(
            settings[0].try_get::<Uuid>("", "tenant_id").unwrap(),
            tenant
        );
        let chain = owner.query_one(sql("SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS chain FROM databasechangelog",vec![])).await.unwrap().unwrap().try_get::<Value>("","chain").unwrap();
        assert_eq!(chain.as_array().expect("migration chain array required").len() as u64, receipt_count);
        assert_eq!(
            hex::encode(Sha256::digest(serde_json::to_vec(&chain).unwrap())),
            record["migrationReceiptSha256"].as_str().unwrap()
        );
        if receipt_count == 321 {
            for id in ["0159-021-rbac-link-identity", "0159-salary-prepayment-correction", "0159-training-attempts"] {
                assert_eq!(chain.as_array().unwrap().iter().filter(|row| row[0].as_str() == Some(id)).count(), 1, "missing reviewed 0159 change set");
            }
        }
        if record["purpose"] == "human-review-v1" {
            assert_eq!(receipt_count, 321, "human fixture requires reviewed identity guards");
            let triggers = owner.query_one(sql("SELECT count(*)::bigint AS n FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid JOIN pg_namespace n ON n.oid=c.relnamespace JOIN pg_proc p ON p.oid=t.tgfoid JOIN pg_namespace pn ON pn.oid=p.pronamespace WHERE n.nspname=$1 AND pn.nspname=n.nspname AND NOT t.tgisinternal AND t.tgenabled IN ('O','A') AND (t.tgtype & 2)=2 AND (t.tgtype & 16)=16 AND ((c.relname='user_role' AND t.tgname='guard_user_role_link_identity' AND p.proname='guard_user_role_link_identity_v1') OR (c.relname='role_permission' AND t.tgname='guard_role_permission_link_identity' AND p.proname='guard_role_permission_link_identity_v1'))",vec![schema.into()])).await.unwrap().unwrap();
            assert_eq!(triggers.try_get::<i64>("", "n").unwrap(), 2, "RBAC identity triggers unavailable");
        }
        let restricted = owner.query_one(sql("SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE r.oid IN(m.roleid,m.member)) AS safe FROM pg_roles r WHERE rolname=$1",vec![runtime_role.into()])).await.unwrap().unwrap();
        assert!(restricted.try_get::<bool>("", "safe").unwrap());
        if record["purpose"] == "evidence-failure-v1" {
            let safe = owner.query_one(sql("SELECT NOT has_column_privilege($1, 'user_role','user_id','UPDATE') AND NOT has_column_privilege($1,'user_role','role_id','UPDATE') AND NOT has_column_privilege($1,'role_permission','role_id','UPDATE') AND NOT has_column_privilege($1,'role_permission','permission_id','UPDATE') AND NOT has_column_privilege($1,'comp_off_auto_event','actor_user_id','INSERT') AND NOT has_column_privilege($1,'comp_off_auto_event','review_reason','INSERT') AND NOT has_column_privilege($1,'comp_off_auto_source','accepted_snapshot','UPDATE') AND NOT has_column_privilege($1,'comp_off_auto_source','rejected_snapshot','UPDATE') AS safe", vec![runtime_role.into()])).await.unwrap().unwrap();
            assert!(safe.try_get::<bool>("", "safe").unwrap(), "failure-only role has authority or decision writes");
        } else if record["purpose"] == "human-review-v1" {
            let safe = owner.query_one(sql("SELECT NOT has_column_privilege($1,'user_role','role_id','UPDATE') AND NOT has_column_privilege($1,'role_permission','permission_id','UPDATE') AND NOT has_table_privilege($1,'user_role','DELETE') AND NOT has_table_privilege($1,'role_permission','DELETE') AS safe", vec![runtime_role.into()])).await.unwrap().unwrap();
            assert!(safe.try_get::<bool>("", "safe").unwrap(), "human role exceeds reviewed link projections");
        }
        let slot = std::env::var("KABIPAY_COMP_OFF_AUTHORITY_SLOT")
            .expect("explicit fresh subject slot required")
            .parse::<usize>()
            .unwrap();
        assert!(slot < 2);
        let employee = uid(&record["subjects"][slot], "employee");
        let actor = uid(&record, "actor");
        let role = uid(&record, "role");
        let scope = uid(&record, "scope");
        let clock = TenantBusinessClock::from_name(record["timezone"].as_str().unwrap()).unwrap();
        let date =
            NaiveDate::parse_from_str(record["workedDate"].as_str().unwrap(), "%Y-%m-%d").unwrap();
        Self {
            owner,
            runtime,
            record,
            tenant,
            actor,
            role,
            scope,
            employee,
            slot,
            directory,
            date,
            clock,
        }
    }
}
