use anyhow::{ensure, Context, Result};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn string<'a>(record: &'a Value, key: &str) -> Result<&'a str> { record[key].as_str().context("fixture field required") }
fn read(path: &Path) -> Result<Value> { Ok(serde_json::from_str(std::fs::read_to_string(path)?.trim_start_matches('\u{feff}'))?) }
fn digest(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }
pub struct OwnedEmployee { pub target: Value, manifest: Value }
impl OwnedEmployee {
    pub fn load() -> Result<Self> {
        let target_path = PathBuf::from(std::env::var("KABIPAY_REVIEW_ROLE_FRESH_RECEIPT")?).canonicalize()?;
        ensure!(target_path.file_name().and_then(|n| n.to_str()) == Some("receipt.json"), "exact fullchain receipt required");
        let target = read(&target_path)?;
        let manifest_path = PathBuf::from(string(&target, "sourceManifest")?).canonicalize()?;
        let manifest = read(&manifest_path)?;
        let root = PathBuf::from(string(&manifest,"root")?).canonicalize()?;
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).context("workspace")?.canonicalize().context("canonical workspace")?;
        let id = string(&manifest,"fixtureId")?;
        ensure!(id.len()==32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) && root.parent()==Some(workspace.join(".codex-tmp").canonicalize()?.as_path()) && root.file_name().and_then(|n| n.to_str())==Some(format!("controls-fixture-{id}").as_str()), "invalid fixture root");
        let directory = target_path.parent().context("directory")?;
        ensure!(manifest["kind"]=="owned-local-controls-fixture-v1" && manifest["purpose"]=="role-review-fresh-v1" && manifest["host"]=="127.0.0.1" && manifest["user"]=="controls_fixture" && manifest_path==root.join("manifest.json") && PathBuf::from(string(&manifest,"data")?).canonicalize()?==root.join("data").canonicalize()? && directory.parent()==Some(root.as_path()) && directory.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.strip_prefix("role-fullchain-").is_some_and(|s| s.len()==32 && s.bytes().all(|b| b.is_ascii_hexdigit()))), "manifest or directory mismatch");
        let schema=Self::schema(&target)?;
        ensure!(schema.strip_prefix("role_chain_").is_some_and(|n| (10..=25).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())) && target["kind"]=="owned-controls-fullchain-v1" && target["domain"]=="migration" && target["database"]==format!("hrms_controls_migration_{}",&id[..12]) && target["database"]==manifest["databases"]["migration"] && PathBuf::from(string(&target,"directory")?).canonicalize()?==directory && target["tenantReceipts"].as_u64().is_some_and(|n| n>0) && !Self::tenant(&target)?.is_nil(), "fullchain binding mismatch");
        let receipt_path=PathBuf::from(string(&manifest,"reviewedSourceReceipt")?).canonicalize()?;
        let receipt_bytes=std::fs::read(&receipt_path)?;
        ensure!(digest(&receipt_bytes)==string(&manifest,"reviewedSourceReceiptSha256")? && target["reviewedSourceReceiptSha256"]==manifest["reviewedSourceReceiptSha256"] && PathBuf::from(string(&target,"reviewedSourceReceipt")?).canonicalize()?==receipt_path, "source receipt mismatch");
        let receipt=read(&receipt_path)?;
        ensure!(receipt["kind"]=="role-fixture-source-receipt-v1", "role source receipt required");
        for (file, hash) in receipt["sources"].as_object().context("source entries")? {
            let path=workspace.join(file).canonicalize()?;
            ensure!(path.starts_with(&workspace), "source path escapes reviewed workspace: {file}");
            ensure!(digest(&std::fs::read(path)?)==hash.as_str().context("source digest")?, "source hash changed: {file}");
        }
        Ok(Self {target,manifest})
    }
    pub fn tenant(part:&Value)->Result<Uuid> { Ok(Uuid::parse_str(string(part,"tenant")?)?) }
    pub fn schema(part:&Value)->Result<&str> { string(part,"schema") }
    pub async fn connect(&self,part:&Value,user:&str)->Result<DatabaseConnection> {
        ensure!(user=="controls_fixture", "fixture creator only");
        let port=self.manifest["port"].as_u64().context("port")?;
        ensure!((1025..65536).contains(&port), "invalid port");
        let mut options=ConnectOptions::new(format!("postgres://controls_fixture@127.0.0.1:{port}/{}?sslmode=disable",string(part,"database")?));
        options.set_schema_search_path(format!("{},public",Self::schema(part)?)).max_connections(2).sqlx_logging(false);
        let db=Database::connect(options).await?;
        let identity=db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT current_database() AS db,current_user::text AS actor,current_schema() AS schema,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port,current_setting('data_directory') AS data")).await?.context("identity")?;
        ensure!(identity.try_get::<String>("","db")?==string(part,"database")? && identity.try_get::<String>("","actor")?==user && identity.try_get::<String>("","schema")?==Self::schema(part)? && identity.try_get::<String>("","host")?=="127.0.0.1" && identity.try_get::<i64>("","port")?==port as i64 && PathBuf::from(identity.try_get::<String>("","data")?).canonicalize()?==PathBuf::from(string(&self.manifest,"data")?).canonicalize()?, "live target mismatch");
        let row=db.query_one(Statement::from_string(DbBackend::Postgres,"SELECT count(*)::bigint AS count,jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS chain FROM databasechangelog")).await?.context("migration receipt")?;
        ensure!(Some(row.try_get::<i64>("","count")?)==part["tenantReceipts"].as_i64() && digest(&serde_json::to_vec(&row.try_get::<Value>("","chain")?)?)==string(part,"migrationReceiptSha256")?, "live migration receipt mismatch");
        let tenants=db.query_all(Statement::from_string(DbBackend::Postgres,"SELECT tenant_id FROM tenant_email_settings LIMIT 2")).await?;
        ensure!(tenants.len()==1 && tenants[0].try_get::<Uuid>("","tenant_id")?==Self::tenant(part)?, "tenant mismatch");
        let policy_id = Uuid::parse_str(string(part,"probationPolicyId")?)?;
        let policy_actor = Uuid::parse_str(string(part,"probationPolicyActor")?)?;
        let policy = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT count(*)::bigint AS count FROM probation_policy_version p JOIN \"user\" u ON u.tenant_id=p.tenant_id AND u.id=p.created_by WHERE p.tenant_id=$1 AND p.id=$2 AND p.created_by=$3 AND p.version=1 AND p.applicability_mode='NO_NEW_HIRES' AND p.effective_from<=DATE '2020-01-01' AND u.is_active AND NOT u.is_deleted",
            [Self::tenant(part)?.into(),policy_id.into(),policy_actor.into()])).await?.context("synthetic probation policy required")?;
        ensure!(policy.try_get::<i64>("","count")?==1, "synthetic probation policy mismatch");
        Ok(db)
    }
}
