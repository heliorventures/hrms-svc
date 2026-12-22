//! Test-only exact manifest/receipt binding shared by the native fixture binaries.
use anyhow::{ensure, Context, Result};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub struct OwnedWorkflow {
    pub record: Value,
    pub source: Value,
    pub target: Value,
    pub manifest: Value,
}
fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(
        std::fs::read_to_string(path)?.trim_start_matches('\u{feff}'),
    )?)
}
fn string<'a>(record: &'a Value, key: &str) -> Result<&'a str> {
    record[key]
        .as_str()
        .context("missing explicit fixture field")
}
impl OwnedWorkflow {
    pub fn load() -> Result<Self> {
        let path = PathBuf::from(std::env::var("KABIPAY_ORGANIZATION_WORKFLOW_FIXTURE")?)
            .canonicalize()?;
        let record = read(&path)?;
        ensure!(
            record["kind"] == "owned-organization-payroll-workflow-v1",
            "explicit owned workflow receipt required"
        );
        let manifest_path = PathBuf::from(string(&record, "sourceManifest")?).canonicalize()?;
        let manifest = read(&manifest_path)?;
        ensure!(
            manifest["kind"] == "owned-local-controls-fixture-v1"
                && manifest["host"] == "127.0.0.1"
                && manifest["user"] == "controls_fixture",
            "owned loopback manifest required"
        );
        let root = PathBuf::from(string(&manifest, "root")?).canonicalize()?;
        ensure!(
            root.parent()
                == Some(
                    PathBuf::from("D:/work/heliorventures/.codex-tmp")
                        .canonicalize()?
                        .as_path()
                ),
            "fixture outside owned root"
        );
        ensure!(
            manifest_path.parent() == Some(root.as_path())
                && path.parent().and_then(Path::parent) == Some(root.as_path()),
            "fixture path mismatch"
        );
        let id = string(&manifest, "fixtureId")?;
        ensure!(
            id.len() == 32
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && root.file_name().and_then(|s| s.to_str())
                    == Some(format!("controls-fixture-{id}").as_str()),
            "fixture ID mismatch"
        );
        let load_part = |name: &str, domain: &str, kind: &str, prefix: &str| -> Result<Value> {
            let part_path = PathBuf::from(string(&record, name)?).canonicalize()?;
            ensure!(
                part_path.parent().and_then(Path::parent) == Some(root.as_path()),
                "part outside owned root"
            );
            let part = read(&part_path)?;
            ensure!(
                part["kind"] == kind
                    && part["domain"] == domain
                    && part["database"] == manifest["databases"][domain],
                "part target mismatch"
            );
            ensure!(
                PathBuf::from(string(&part, "sourceManifest")?).canonicalize()? == manifest_path,
                "part manifest mismatch"
            );
            ensure!(
                part["database"] == format!("hrms_controls_{domain}_{}", &id[..12]),
                "database fixture ID mismatch"
            );
            let schema = string(&part, "schema")?;
            ensure!(
                schema.starts_with(prefix)
                    && schema.len() < 64
                    && schema
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "invalid exact schema"
            );
            ensure!(
                !Uuid::parse_str(string(&part, "tenant")?)?.is_nil(),
                "non-nil tenant required"
            );
            let directory = part_path.parent().context("fixture directory required")?;
            let directory_name = directory
                .file_name()
                .and_then(|s| s.to_str())
                .context("fixture directory name required")?;
            let (directory_prefix, role_prefix) = if domain == "migration" {
                ("fullchain-", "org_payable_native_")
            } else {
                ("financial-fullchain-", "financial_native_")
            };
            let suffix = directory_name
                .strip_prefix(directory_prefix)
                .context("fixture directory type mismatch")?;
            ensure!(
                suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit()),
                "fixture directory ID mismatch"
            );
            ensure!(
                part["runtimeRole"] == format!("{role_prefix}{}", &suffix[..16]),
                "exact restricted runtime role mismatch"
            );
            Ok(part)
        };
        let source = load_part(
            "sourceReceipt",
            "migration",
            "owned-organization-payable-fixture-v1",
            "controls_chain_",
        )?;
        let target = load_part(
            "targetReceipt",
            "payroll",
            "owned-financial-command-fixture-v1",
            "financial_chain_",
        )?;
        ensure!(
            source["tenant"] != target["tenant"] && source["database"] != target["database"],
            "foreign source must remain distinct"
        );
        let upgrade_path =
            PathBuf::from(string(&record, "sourceUpgradeReceipt")?).canonicalize()?;
        let source_path = PathBuf::from(string(&record, "sourceReceipt")?).canonicalize()?;
        ensure!(
            upgrade_path.parent() == source_path.parent(),
            "source upgrade outside owning receipt directory"
        );
        let upgrade = read(&upgrade_path)?;
        ensure!(
            upgrade["kind"] == "owned-controls-fullchain-v1"
                && upgrade["schema"] == source["schema"]
                && upgrade["database"] == source["database"]
                && upgrade["tenant"] == source["tenant"]
                && upgrade["migrationReceiptSha256"] == record["sourceMigrationSha256"],
            "source migration receipt mismatch"
        );
        Ok(Self {
            record,
            source,
            target,
            manifest,
        })
    }
    pub fn tenant(part: &Value) -> Result<Uuid> {
        Ok(Uuid::parse_str(string(part, "tenant")?)?)
    }
    pub fn schema(part: &Value) -> Result<&str> {
        string(part, "schema")
    }
    pub fn url(&self, part: &Value, user: &str) -> Result<String> {
        ensure!(
            user == "controls_fixture" || Some(user) == part["runtimeRole"].as_str(),
            "unexpected fixture login"
        );
        let port = self.manifest["port"]
            .as_u64()
            .filter(|p| *p > 1024 && *p < 65536)
            .context("invalid exact port")?;
        Ok(format!(
            "postgres://{user}@127.0.0.1:{port}/{}?sslmode=disable",
            string(part, "database")?
        ))
    }
    pub async fn connect(&self, part: &Value, user: &str) -> Result<DatabaseConnection> {
        let mut options = ConnectOptions::new(self.url(part, user)?);
        options
            .set_schema_search_path(format!("{},public", Self::schema(part)?))
            .max_connections(3)
            .sqlx_logging(false);
        let db = Database::connect(options).await?;
        let row = db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user::text AS actor,current_schema() AS schema,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port")).await?.context("missing live fixture identity")?;
        ensure!(
            row.try_get::<String>("", "db")? == string(part, "database")?
                && row.try_get::<String>("", "actor")? == user
                && row.try_get::<String>("", "schema")? == Self::schema(part)?
                && row.try_get::<String>("", "host")? == "127.0.0.1"
                && row.try_get::<i64>("", "port")?
                    == self.manifest["port"].as_i64().context("invalid port")?,
            "live target identity mismatch"
        );
        // Fixture ownership and migration inspection belong to the exact fixture owner. The
        // business runtime receives no new changelog or metadata read privilege.
        let receipts = if user == "controls_fixture" {
            db.clone()
        } else {
            let mut options = ConnectOptions::new(self.url(part, "controls_fixture")?);
            options
                .set_schema_search_path(format!("{},public", Self::schema(part)?))
                .max_connections(1)
                .sqlx_logging(false);
            Database::connect(options).await?
        };
        let tenant = Self::tenant(part)?;
        let settings = receipts
            .query_all(Statement::from_string(
                DbBackend::Postgres,
                "SELECT tenant_id FROM tenant_email_settings LIMIT 2",
            ))
            .await?;
        ensure!(
            settings.len() == 1 && settings[0].try_get::<Uuid>("", "tenant_id")? == tenant,
            "live schema owning tenant mismatch"
        );
        let migration=receipts.query_one(Statement::from_string(DbBackend::Postgres,"SELECT count(*)::bigint AS n FROM databasechangelog WHERE id='0155-001-organization-payable-actors'")).await?.context("actual actor migration missing")?;
        ensure!(
            migration.try_get::<i64>("", "n")? == 1,
            "actual actor migration required"
        );
        let chain=receipts.query_one(Statement::from_string(DbBackend::Postgres,"SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS chain FROM databasechangelog")).await?.context("actual chain receipt required")?;
        let actual = hex::encode(Sha256::digest(serde_json::to_vec(
            &chain.try_get::<Value>("", "chain")?,
        )?));
        let field = if part["tenant"] == self.source["tenant"] {
            "sourceMigrationSha256"
        } else {
            "targetMigrationSha256"
        };
        ensure!(
            actual == string(&self.record, field)?,
            "live fullchain receipt digest mismatch"
        );
        if user != "controls_fixture" {
            receipts.close().await?;
        }
        let role = string(part, "runtimeRole")?;
        let restricted = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT rolcanlogin AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE r.oid IN(m.roleid,m.member)) AS restricted FROM pg_roles r WHERE rolname=$1",
            [role.into()])).await?.context("restricted runtime role missing")?;
        ensure!(
            restricted.try_get::<bool>("", "restricted")?,
            "runtime role inherited or elevated"
        );
        Ok(db)
    }
}
