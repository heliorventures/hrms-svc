//! Test-only binding to two new actual-chain schemas in one exact owned cluster.
use anyhow::{ensure, Context, Result};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub struct OwnedEmployee {
    pub record: Value,
    pub manifest: Value,
    pub source: Value,
    pub target: Value,
}
pub fn string<'a>(record: &'a Value, key: &str) -> Result<&'a str> {
    record[key]
        .as_str()
        .context("explicit fixture field required")
}
fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(
        std::fs::read_to_string(path)?.trim_start_matches('\u{feff}'),
    )?)
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn exact_hash(path: &Path, expected: &str) -> Result<()> {
    ensure!(
        expected.len() == 64
            && expected.bytes().all(|b| b.is_ascii_hexdigit())
            && digest(&std::fs::read(path)?) == expected,
        "fixture file hash mismatch"
    );
    Ok(())
}
impl OwnedEmployee {
    pub fn load() -> Result<Self> {
        let path = PathBuf::from(std::env::var("KABIPAY_ORGANIZATION_EMPLOYEE_FIXTURE")?)
            .canonicalize()?;
        let record = read(&path)?;
        ensure!(
            record["kind"] == "owned-organization-employee-workflow-v1"
                && path.file_name().and_then(|v| v.to_str()) == Some("organization-employee.json"),
            "explicit Employee workflow receipt required"
        );
        let manifest_path = PathBuf::from(string(&record, "sourceManifest")?).canonicalize()?;
        exact_hash(&manifest_path, string(&record, "manifestSha256")?)?;
        let manifest = read(&manifest_path)?;
        let root = PathBuf::from(string(&manifest, "root")?).canonicalize()?;
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace = workspace.ancestors().nth(3).context("workspace required")?;
        let id = string(&manifest, "fixtureId")?;
        ensure!(
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && root.parent() == Some(workspace.join(".codex-tmp").canonicalize()?.as_path())
                && root.file_name().and_then(|v| v.to_str())
                    == Some(format!("controls-fixture-{id}").as_str()),
            "exact owned fixture root required"
        );
        ensure!(
            manifest["kind"] == "owned-local-controls-fixture-v1"
                && manifest["host"] == "127.0.0.1"
                && manifest["user"] == "controls_fixture"
                && manifest["port"] == 52735
                && manifest_path == root.join("manifest.json")
                && PathBuf::from(string(&manifest, "data")?).canonicalize()?
                    == root.join("data").canonicalize()?
                && path.parent().and_then(Path::parent) == Some(root.as_path()),
            "fixture manifest/path mismatch"
        );
        let load_part = |field: &str, hash: &str| -> Result<Value> {
            let part_path = PathBuf::from(string(&record, field)?).canonicalize()?;
            exact_hash(&part_path, string(&record, hash)?)?;
            ensure!(
                part_path.file_name().and_then(|v| v.to_str()) == Some("receipt.json")
                    && part_path.parent().and_then(Path::parent) == Some(root.as_path()),
                "fullchain path outside exact fixture"
            );
            let directory = part_path.parent().context("fullchain directory required")?;
            let name = directory
                .file_name()
                .and_then(|v| v.to_str())
                .context("fullchain directory name required")?;
            let suffix = name
                .strip_prefix("fullchain-")
                .context("actual fullchain directory required")?;
            ensure!(
                suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit()),
                "fullchain directory mismatch"
            );
            let part = read(&part_path)?;
            let schema = Self::schema(&part)?;
            let number = schema
                .strip_prefix("controls_chain_")
                .context("exact actual-chain schema required")?;
            ensure!(
                (10..=25).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()),
                "invalid fixture schema"
            );
            ensure!(
                part["kind"] == "owned-controls-fullchain-v1"
                    && part["domain"] == "migration"
                    && part["database"] == format!("hrms_controls_migration_{}", &id[..12])
                    && part["database"] == manifest["databases"]["migration"]
                    && part["tenantReceipts"]
                        .as_u64()
                        .is_some_and(|count| count > 0)
                    && PathBuf::from(string(&part, "sourceManifest")?).canonicalize()?
                        == manifest_path
                    && PathBuf::from(string(&part, "directory")?).canonicalize()? == directory
                    && !Self::tenant(&part)?.is_nil(),
                "fullchain record mismatch"
            );
            Ok(part)
        };
        let source = load_part("sourceReceipt", "sourceReceiptSha256")?;
        let target = load_part("targetReceipt", "targetReceiptSha256")?;
        ensure!(
            source["tenant"] != target["tenant"]
                && source["schema"] != target["schema"]
                && source["tenantReceipts"] == target["tenantReceipts"]
                && PathBuf::from(string(&record, "targetReceipt")?)
                    .canonicalize()?
                    .parent()
                    == path.parent(),
            "distinct new source/target required"
        );
        let target_dir = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            .context("target directory required")?;
        let suffix = target_dir
            .strip_prefix("fullchain-")
            .context("fullchain target required")?;
        ensure!(
            record["runtimeRole"] == format!("org_employee_native_{}", &suffix[..16])
                && record["sourceMigrationSha256"] == source["migrationReceiptSha256"]
                && record["targetMigrationSha256"] == target["migrationReceiptSha256"],
            "runtime/migration binding mismatch"
        );
        exact_hash(
            &path
                .parent()
                .context("setup directory required")?
                .join("organization-employee-seed.sql"),
            string(&record, "runtimeContractSha256")?,
        )?;
        for field in [
            "sourceUser",
            "sourceRole",
            "organization",
            "principal",
            "sourceLink",
            "sourceMembership",
            "targetMembership",
            "organizationRole",
            "binding",
            "policyAdmin",
            "policyRole",
            "workflow",
            "workflowStep",
        ] {
            ensure!(
                !Uuid::parse_str(string(&record, field)?)?.is_nil(),
                "non-nil setup identity required"
            );
        }
        Ok(Self {
            record,
            manifest,
            source,
            target,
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
            user == "controls_fixture" || Some(user) == self.record["runtimeRole"].as_str(),
            "unexpected fixture login"
        );
        Ok(format!(
            "postgres://{user}@127.0.0.1:52735/{}?sslmode=disable",
            string(part, "database")?
        ))
    }
    async fn raw(&self, part: &Value, user: &str) -> Result<DatabaseConnection> {
        let mut options = ConnectOptions::new(self.url(part, user)?);
        options
            .set_schema_search_path(format!("{},public", Self::schema(part)?))
            .max_connections(2)
            .sqlx_logging(false);
        let db = Database::connect(options).await?;
        let row = db.query_one(Statement::from_string(DbBackend::Postgres, "SELECT current_database() AS db,current_user::text AS actor,current_schema() AS schema,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port")).await?.context("live fixture identity required")?;
        ensure!(
            row.try_get::<String>("", "db")? == string(part, "database")?
                && row.try_get::<String>("", "actor")? == user
                && row.try_get::<String>("", "schema")? == Self::schema(part)?
                && row.try_get::<String>("", "host")? == "127.0.0.1"
                && row.try_get::<i64>("", "port")? == 52735,
            "live fixture identity mismatch"
        );
        Ok(db)
    }
    pub async fn connect(&self, part: &Value, user: &str) -> Result<DatabaseConnection> {
        let owner = self.raw(part, "controls_fixture").await?;
        let row = owner
            .query_one(Statement::from_string(
                DbBackend::Postgres,
                "SELECT current_setting('data_directory') AS data",
            ))
            .await?
            .context("owned cluster path required")?;
        ensure!(
            PathBuf::from(row.try_get::<String>("", "data")?).canonicalize()?
                == PathBuf::from(string(&self.manifest, "data")?).canonicalize()?,
            "live data directory mismatch"
        );
        let tenants = owner
            .query_all(Statement::from_string(
                DbBackend::Postgres,
                "SELECT tenant_id FROM tenant_email_settings LIMIT 2",
            ))
            .await?;
        ensure!(
            tenants.len() == 1
                && tenants[0].try_get::<Uuid>("", "tenant_id")? == Self::tenant(part)?,
            "live owning tenant mismatch"
        );
        let row = owner.query_one(Statement::from_string(DbBackend::Postgres, "SELECT count(*)::bigint AS count,jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS chain FROM databasechangelog")).await?.context("actual migration receipts required")?;
        ensure!(
            Some(row.try_get::<i64>("", "count")?) == part["tenantReceipts"].as_i64()
                && digest(&serde_json::to_vec(&row.try_get::<Value>("", "chain")?)?)
                    == string(part, "migrationReceiptSha256")?,
            "live fullchain digest mismatch"
        );
        let admission = owner.query_one(Statement::from_string(DbBackend::Postgres,
            "SELECT count(*)::bigint AS count FROM databasechangelog WHERE id='0157-001-probation-applicability'"))
            .await?.context("registered final admission migration required")?;
        ensure!(
            admission.try_get::<i64>("", "count")? == 1,
            "live admission migration missing"
        );
        let role = string(&self.record, "runtimeRole")?;
        let profile = owner.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT rolcanlogin AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE r.oid IN(m.roleid,m.member)) AS restricted FROM pg_roles r WHERE rolname=$1", [role.into()])).await?.context("restricted Employee login missing")?;
        ensure!(
            profile.try_get::<bool>("", "restricted")?,
            "Employee runtime is elevated or inherited"
        );
        if user == "controls_fixture" {
            return Ok(owner);
        }
        owner.close().await?;
        self.raw(part, user).await
    }
}
