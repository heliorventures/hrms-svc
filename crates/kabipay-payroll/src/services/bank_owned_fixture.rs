use crate::services::{
    bank_authority::{BankActor, BankPermission},
    bank_batch_read,
    bank_types::BatchSelection,
};
use kabipay_common::{context::ClientClaims, entitlements::Entitlements};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;

pub struct Fixture {
    pub db: DatabaseConnection,
    pub admin: DatabaseConnection,
    pub tenant: Uuid,
    pub user: Uuid,
    pub employee: Uuid,
    pub slip: Uuid,
    pub bank: Uuid,
    pub role: Uuid,
    pub claims: ClientClaims,
    pub entitlements: Entitlements,
}
impl Fixture {
    pub async fn load() -> Self {
        let path = PathBuf::from(
            std::env::var("KABIPAY_BANK_OWNED_FIXTURE")
                .expect("explicit owned bank fixture required"),
        )
        .canonicalize()
        .unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["kind"], "owned-bank-command-fixture-v1");
        let manifest_path = PathBuf::from(value["sourceManifest"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        let raw = std::fs::read_to_string(&manifest_path).unwrap();
        let manifest: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap();
        assert_eq!(manifest["kind"], "owned-local-controls-fixture-v1");
        assert_eq!(manifest["host"], "127.0.0.1");
        assert_eq!(manifest["user"], "controls_fixture");
        let root = PathBuf::from(manifest["root"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        let workspace = PathBuf::from("D:/work/heliorventures/.codex-tmp")
            .canonicalize()
            .unwrap();
        assert_eq!(root.parent().unwrap(), workspace);
        assert_eq!(manifest_path.parent().unwrap(), root);
        assert_eq!(path.parent().unwrap().parent().unwrap(), root);
        let database = value["database"].as_str().unwrap();
        assert_eq!(database, manifest["databases"]["leave"].as_str().unwrap());
        assert_eq!(
            database,
            format!(
                "hrms_controls_leave_{}",
                &manifest["fixtureId"].as_str().unwrap()[..12]
            )
        );
        let schema = value["schema"].as_str().unwrap();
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
        let mut options = ConnectOptions::new(format!(
            "postgres://controls_fixture@127.0.0.1:{port}/{database}?sslmode=disable"
        ));
        options
            .set_schema_search_path(format!("{schema},public"))
            .max_connections(5)
            .sqlx_logging(false);
        let db = Database::connect(options).await.unwrap();
        let row = db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user::text AS actor,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_schema() AS schema")).await.unwrap().unwrap();
        assert_eq!(row.try_get::<String>("", "db").unwrap(), database);
        assert_eq!(
            row.try_get::<String>("", "actor").unwrap(),
            "controls_fixture"
        );
        assert_eq!(row.try_get::<String>("", "host").unwrap(), "127.0.0.1");
        assert_eq!(row.try_get::<i64>("", "port").unwrap(), port as i64);
        assert_eq!(row.try_get::<String>("", "schema").unwrap(), schema);
        let id = |key: &str| Uuid::parse_str(value[key].as_str().unwrap()).unwrap();
        let tenant = id("tenant");
        let user = id("user");
        let permissions = [
            "payroll:bank_configure",
            "payroll:bank_prepare",
            "payroll:bank_export",
            "payroll:bank_reconcile",
            "payroll:generate",
        ];
        let claims = serde_json::from_value(json!({"sub":user,"iss":"kabipay-client","exp":0,"iat":0,"tenant_id":tenant,
            "permissions":permissions,"permission_scopes":permissions.iter().map(|p|(*p,"ALL")).collect::<HashMap<_,_>>()})).unwrap();
        let entitlements = Entitlements::load(&db, tenant).await.unwrap();
        let admin = db;
        let db = if let Some(role) = value["runtimeRole"].as_str() {
            let expected = format!(
                "bank_native_{}",
                &path
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .strip_prefix("fullchain-")
                    .unwrap()[..16]
            );
            assert_eq!(role, expected);
            assert_eq!(value["runtimeContractSha256"].as_str().unwrap().len(), 64);
            let mut options = ConnectOptions::new(format!(
                "postgres://{role}@127.0.0.1:{port}/{database}?sslmode=disable"
            ));
            options
                .set_schema_search_path(format!("{schema},public"))
                .max_connections(5)
                .sqlx_logging(false);
            let connection = Database::connect(options).await.unwrap();
            let actual = connection
                .query_one(Statement::from_string(
                    DbBackend::Postgres,
                    "SELECT current_user::text AS actor",
                ))
                .await
                .unwrap()
                .unwrap()
                .try_get::<String>("", "actor")
                .unwrap();
            assert_eq!(actual, role);
            connection
        } else {
            admin.clone()
        };
        Self {
            db,
            admin,
            tenant,
            user,
            employee: id("employee"),
            slip: id("slip"),
            bank: id("bank"),
            role: id("role"),
            claims,
            entitlements,
        }
    }
    pub fn actor(&self, permission: BankPermission) -> BankActor {
        BankActor::new(&self.claims, self.tenant, permission, &self.entitlements).unwrap()
    }
    pub async fn selection(&self) -> BatchSelection {
        let page = bank_batch_read::candidates(
            &self.db,
            &self.actor(BankPermission::Prepare),
            12,
            2026,
            None,
        )
        .await
        .unwrap();
        let row = &page["items"][0];
        serde_json::from_value(json!({"liabilityId":row["liabilityId"],"employeeId":row["employeeId"],"sourceVersion":row["sourceVersion"],
            "amount":row["available"],"bankId":row["bankId"],"bankUpdatedAt":row["bankUpdatedAt"],"beneficiaryName":"Verified Employee"})).unwrap()
    }
    pub async fn sql(&self, sql: &str) {
        self.admin.execute_unprepared(sql).await.unwrap();
    }
    pub async fn scalar(&self, sql: &str) -> String {
        self.admin
            .query_one(Statement::from_string(DbBackend::Postgres, sql))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "value")
            .unwrap()
    }
}
