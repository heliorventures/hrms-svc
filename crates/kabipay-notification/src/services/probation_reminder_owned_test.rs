//! Read-only recipient regression against one sealed, owned E1 acceptance fixture.
use super::recipients;
use anyhow::{ensure, Context, Result};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[path = "../../../kabipay-employee/examples/support/owned_organization_employee.rs"]
mod owned;

fn text<'a>(record: &'a Value, key: &str) -> Result<&'a str> {
    record[key]
        .as_str()
        .context("explicit receipt field required")
}
fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(
        std::fs::read_to_string(path)?.trim_start_matches('\u{feff}'),
    )?)
}
fn hash(path: &Path) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(std::fs::read(path)?)))
}
fn fixture() -> Result<(owned::OwnedEmployee, PathBuf)> {
    let receipt =
        PathBuf::from(std::env::var("KABIPAY_PROBATION_ADMISSION_FIXTURE")?).canonicalize()?;
    let record = read(&receipt)?;
    ensure!(
        receipt.file_name().and_then(|v| v.to_str()) == Some("probation-admission.json")
            && record["kind"] == "owned-probation-admission-native-v1",
        "exact E1 receipt required"
    );
    let manifest_path = PathBuf::from(text(&record, "sourceManifest")?).canonicalize()?;
    ensure!(
        hash(&manifest_path)? == text(&record, "manifestSha256")?,
        "manifest changed"
    );
    let manifest = read(&manifest_path)?;
    let root = PathBuf::from(text(&manifest, "root")?).canonicalize()?;
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace = workspace.ancestors().nth(3).context("workspace required")?;
    let id = text(&manifest, "fixtureId")?;
    ensure!(
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && root
                == workspace
                    .join(".codex-tmp")
                    .join(format!("controls-fixture-{id}"))
                    .canonicalize()?
            && manifest_path == root.join("manifest.json")
            && manifest["kind"] == "owned-local-controls-fixture-v1"
            && manifest["host"] == "127.0.0.1"
            && manifest["port"] == 52735
            && manifest["user"] == "controls_fixture"
            && PathBuf::from(text(&manifest, "data")?).canonicalize()?
                == root.join("data").canonicalize()?,
        "owned cluster identity changed"
    );
    let target_path = PathBuf::from(text(&record, "targetReceipt")?).canonicalize()?;
    ensure!(
        hash(&target_path)? == text(&record, "targetReceiptSha256")?,
        "target receipt changed"
    );
    let directory = target_path.parent().context("target directory required")?;
    let suffix = directory
        .file_name()
        .and_then(|v| v.to_str())
        .and_then(|v| v.strip_prefix("fullchain-"))
        .context("fullchain directory required")?;
    ensure!(
        suffix.len() == 32
            && suffix.bytes().all(|b| b.is_ascii_hexdigit())
            && directory.parent() == Some(root.as_path())
            && receipt.parent() == Some(directory)
            && target_path.file_name().and_then(|v| v.to_str()) == Some("receipt.json"),
        "target path changed"
    );
    let target = read(&target_path)?;
    let schema = text(&target, "schema")?
        .strip_prefix("controls_chain_")
        .context("schema invalid")?;
    ensure!(
        (10..=25).contains(&schema.len())
            && schema.bytes().all(|b| b.is_ascii_digit())
            && target["kind"] == "owned-controls-fullchain-v1"
            && target["domain"] == "migration"
            && target["database"] == format!("hrms_controls_migration_{}", &id[..12])
            && target["database"] == manifest["databases"]["migration"]
            && target["tenantReceipts"].as_u64().is_some_and(|v| v > 0)
            && PathBuf::from(text(&target, "sourceManifest")?).canonicalize()? == manifest_path
            && PathBuf::from(text(&target, "directory")?).canonicalize()? == directory
            && record["targetMigrationSha256"] == target["migrationReceiptSha256"]
            && record["runtimeRole"] == format!("probation_admission_native_{}", &suffix[..16])
            && hash(&directory.join("probation-admission-seed.sql"))?
                == text(&record, "runtimeContractSha256")?
            && !Uuid::parse_str(text(&target, "tenant")?)?.is_nil(),
        "target binding changed"
    );
    Ok((
        owned::OwnedEmployee {
            record,
            manifest,
            source: target.clone(),
            target,
        },
        receipt,
    ))
}
fn verify_parent(binding: &owned::OwnedEmployee, receipt: &Path) -> Result<()> {
    let directory = receipt.parent().context("fixture directory required")?;
    let parent_path =
        PathBuf::from(std::env::var("KABIPAY_PROBATION_PARENT_ATTEMPT")?).canonicalize()?;
    let build_path =
        PathBuf::from(std::env::var("KABIPAY_PROBATION_PARENT_BUILD")?).canonicalize()?;
    ensure!(
        parent_path.parent() == Some(directory) && build_path.parent() == Some(directory),
        "parent path changed"
    );
    let parent_hash = hash(&parent_path)?;
    ensure!(
        parent_hash == std::env::var("KABIPAY_PROBATION_PARENT_SHA256")?,
        "parent hash changed"
    );
    let parent = read(&parent_path)?;
    let attempt = Uuid::parse_str(text(&parent, "attemptId")?)?;
    ensure!(
        parent_path.file_name().and_then(|v| v.to_str())
            == Some(format!("probation-admission-attempt-{attempt}.json").as_str())
            && parent["kind"] == "owned-probation-admission-acceptance-v1"
            && parent["result"] == "GREEN"
            && parent["fixtureSha256"] == hash(receipt)?
            && parent["target"] == binding.target,
        "sealed GREEN E1 parent required"
    );
    ensure!(
        hash(&build_path)? == std::env::var("KABIPAY_PROBATION_PARENT_BUILD_SHA256")?,
        "build observation changed"
    );
    let build = read(&build_path)?;
    let binary = PathBuf::from(text(&build, "binary")?).canonicalize()?;
    ensure!(
        build["kind"] == "owned-native-build-observation-v1"
            && build["attemptSha256"] == parent_hash
            && build["observedCompileExit"] == 0
            && build["observedTestExit"] == 0
            && build["selectedSourceSha256"]
                .as_object()
                .is_some_and(|v| !v.is_empty())
            && binary.parent() == Some(directory)
            && hash(&binary)? == text(&build, "binarySha256")?,
        "parent build observation changed"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires sealed GREEN owned E1 fixture and build observation; read-only"]
async fn reminder_recipients_include_dedicated_probation_roles() -> Result<()> {
    let (binding, receipt) = fixture()?;
    verify_parent(&binding, &receipt)?;
    let db = binding.connect(&binding.target, "controls_fixture").await?;
    let tenant = owned::OwnedEmployee::tenant(&binding.target)?;
    let id = |field: &str| -> Result<Uuid> { Ok(Uuid::parse_str(text(&binding.record, field)?)?) };
    let admin = id("admin")?;
    let hr = id("hr")?;
    let writer = id("writer")?;
    let denied = id("denied")?;
    let tx = db.begin().await?;
    tx.execute(Statement::from_string(
        DbBackend::Postgres,
        "SET TRANSACTION READ ONLY",
    ))
    .await?;
    let subject = tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT e.id FROM employee e WHERE e.tenant_id=$1 AND e.user_id IS NULL AND e.reporting_manager_id IS NULL AND NOT EXISTS (SELECT 1 FROM management_assignment m WHERE m.tenant_id=e.tenant_id AND m.subject_employee_id=e.id AND m.relationship_type='PRIMARY' AND m.status='ACTIVE' AND m.effective_from<=CURRENT_TIMESTAMP AND (m.effective_to IS NULL OR m.effective_to>CURRENT_TIMESTAMP)) ORDER BY e.id LIMIT 1", [tenant.into()]))
        .await?.context("independent employee required")?.try_get::<Uuid>("", "id")?;
    let grants = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT u.id,p.action FROM \"user\" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND p.resource='employee' AND p.action IN ('manage','write','probation_manage','probation_hr') AND ps.scope_type='ALL'", [tenant.into()])).await?;
    let mut allowed = std::collections::BTreeSet::new();
    for row in grants {
        allowed.insert((
            row.try_get::<Uuid>("", "id")?,
            row.try_get::<String>("", "action")?,
        ));
    }
    ensure!(
        allowed.contains(&(admin, "probation_manage".to_owned()))
            && allowed.contains(&(hr, "probation_hr".to_owned()))
            && allowed.contains(&(writer, "write".to_owned()))
            && ![admin, hr].iter().any(|id| ["manage", "write"]
                .iter()
                .any(|action| allowed.contains(&(*id, (*action).to_owned()))))
            && !allowed.iter().any(|(id, _)| *id == denied),
        "fixture actors do not isolate dedicated, legacy and denied grants"
    );
    for lead in [30, 7] {
        let actual = recipients(&tx, tenant, subject, lead).await?;
        ensure!(
            actual.contains(&admin)
                && actual.contains(&hr)
                && actual.contains(&writer)
                && !actual.contains(&denied),
            "lead {lead} recipient set omits an authorized actor or includes the denied actor"
        );
    }
    tx.rollback().await?;
    db.close().await?;
    Ok(())
}
