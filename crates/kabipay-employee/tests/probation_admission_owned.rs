//! Move to Employee tests only after the current compiler source freeze releases.
//! One explicitly reserved actual final-chain schema; no environment URL fallback.
use anyhow::{ensure, Context, Result};
use chrono::{Duration, NaiveDate};
use kabipay_common::{context::ScopeType, entitlements::Entitlements, KabiPayResult};
use kabipay_employee::services::{
    employee_create::{self, EmployeeCreateCommand},
    employee_service::{self, NewEmployee, NewLoginAccount},
    prejoining, probation_admission, probation_decision, probation_facts, probation_policy,
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[path = "support/probation_admission_continuation.rs"]
mod continuation;
#[path = "../examples/support/owned_organization_employee.rs"]
mod owned;

fn text<'a>(record: &'a Value, key: &str) -> Result<&'a str> {
    record[key]
        .as_str()
        .context("explicit receipt field required")
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(
        std::fs::read_to_string(path)?.trim_start_matches('\u{feff}'),
    )?)
}
fn sql(source: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, source, values)
}
fn foreign_key_name(error: &sea_orm::DbErr) -> Result<&str> {
    let runtime = match error {
        sea_orm::DbErr::Exec(value) | sea_orm::DbErr::Query(value) => value,
        _ => anyhow::bail!("foreign-key driver error required"),
    };
    let sea_orm::RuntimeErr::SqlxError(sea_orm::SqlxError::Database(database)) = runtime else {
        anyhow::bail!("actual PostgreSQL driver error required")
    };
    ensure!(
        database.code().as_deref() == Some("23503"),
        "expected actual PostgreSQL foreign-key SQLSTATE"
    );
    kabipay_common::db_constraint::constraint_name(error)
        .context("actual FK constraint name required")
}

fn exact_postgres_guard(error: &sea_orm::DbErr, code: &str, message: &str) -> Result<()> {
    let runtime = match error {
        sea_orm::DbErr::Exec(value) | sea_orm::DbErr::Query(value) => value,
        _ => anyhow::bail!("actual PostgreSQL guard error required"),
    };
    let sea_orm::RuntimeErr::SqlxError(sea_orm::SqlxError::Database(database)) = runtime else {
        anyhow::bail!("actual PostgreSQL driver guard required")
    };
    ensure!(
        database.code().as_deref() == Some(code) && database.message() == message,
        "expected exact PostgreSQL guard {code}/{message}, got {error}"
    );
    Ok(())
}

struct Fixture {
    binding: owned::OwnedEmployee,
    directory: PathBuf,
    receipt: PathBuf,
}
impl Fixture {
    fn load() -> Result<Self> {
        let receipt =
            PathBuf::from(std::env::var("KABIPAY_PROBATION_ADMISSION_FIXTURE")?).canonicalize()?;
        let record = read(&receipt)?;
        ensure!(
            receipt.file_name().and_then(|v| v.to_str()) == Some("probation-admission.json")
                && record["kind"] == "owned-probation-admission-native-v1",
            "exact native admission receipt required"
        );
        let manifest_path = PathBuf::from(text(&record, "sourceManifest")?).canonicalize()?;
        ensure!(
            hash(&std::fs::read(&manifest_path)?) == text(&record, "manifestSha256")?,
            "manifest hash changed"
        );
        let manifest = read(&manifest_path)?;
        let root = PathBuf::from(text(&manifest, "root")?).canonicalize()?;
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .context("workspace required")?
            .to_path_buf();
        let id = text(&manifest, "fixtureId")?;
        ensure!(
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "fixture id invalid"
        );
        ensure!(
            root == workspace
                .join(".codex-tmp")
                .join(format!("controls-fixture-{id}"))
                .canonicalize()?
                && manifest_path == root.join("manifest.json"),
            "fixture path changed"
        );
        ensure!(
            manifest["kind"] == "owned-local-controls-fixture-v1"
                && manifest["host"] == "127.0.0.1"
                && manifest["port"] == 52735
                && manifest["user"] == "controls_fixture"
                && PathBuf::from(text(&manifest, "data")?).canonicalize()?
                    == root.join("data").canonicalize()?,
            "owned cluster identity changed"
        );
        let target_path = PathBuf::from(text(&record, "targetReceipt")?).canonicalize()?;
        ensure!(
            hash(&std::fs::read(&target_path)?) == text(&record, "targetReceiptSha256")?,
            "fullchain receipt changed"
        );
        let directory = target_path
            .parent()
            .context("fullchain directory required")?
            .to_path_buf();
        let name = directory
            .file_name()
            .and_then(|v| v.to_str())
            .context("directory name required")?;
        let suffix = name
            .strip_prefix("fullchain-")
            .context("actual fullchain path required")?;
        ensure!(
            suffix.len() == 32
                && suffix.bytes().all(|b| b.is_ascii_hexdigit())
                && directory.parent() == Some(root.as_path())
                && receipt.parent() == Some(directory.as_path())
                && target_path.file_name().and_then(|v| v.to_str()) == Some("receipt.json"),
            "target path invalid"
        );
        let target = read(&target_path)?;
        let schema = text(&target, "schema")?
            .strip_prefix("controls_chain_")
            .context("actual chain schema required")?;
        ensure!(
            (10..=25).contains(&schema.len()) && schema.bytes().all(|b| b.is_ascii_digit()),
            "target schema invalid"
        );
        ensure!(
            target["kind"] == "owned-controls-fullchain-v1"
                && target["domain"] == "migration"
                && target["database"] == format!("hrms_controls_migration_{}", &id[..12])
                && target["database"] == manifest["databases"]["migration"]
                && target["tenantReceipts"].as_u64().is_some_and(|v| v > 0)
                && !Uuid::parse_str(text(&target, "tenant")?)?.is_nil(),
            "fullchain identity invalid"
        );
        ensure!(
            PathBuf::from(text(&target, "sourceManifest")?).canonicalize()? == manifest_path
                && PathBuf::from(text(&target, "directory")?).canonicalize()? == directory
                && record["targetMigrationSha256"] == target["migrationReceiptSha256"]
                && record["runtimeRole"] == format!("probation_admission_native_{}", &suffix[..16]),
            "native runtime binding changed"
        );
        ensure!(
            hash(&std::fs::read(
                directory.join("probation-admission-seed.sql")
            )?) == text(&record, "runtimeContractSha256")?,
            "reviewed setup changed"
        );
        let mut identities = std::collections::BTreeSet::new();
        for key in [
            "admin",
            "adminRole",
            "writer",
            "writerRole",
            "reviewer",
            "reviewerRole",
            "hr",
            "hrRole",
            "importer",
            "importerRole",
            "overrideImporter",
            "overrideImporterRole",
            "denied",
            "deniedRole",
            "workflow",
            "workflowStep",
            "candidate",
        ] {
            let id = Uuid::parse_str(text(&record, key)?)?;
            ensure!(
                !id.is_nil() && identities.insert(id),
                "native synthetic identities must be distinct and non-nil"
            );
        }
        let binding = owned::OwnedEmployee {
            record,
            manifest,
            source: target.clone(),
            target,
        };
        Ok(Self {
            binding,
            directory,
            receipt,
        })
    }
    fn tenant(&self) -> Result<Uuid> {
        owned::OwnedEmployee::tenant(&self.binding.target)
    }
    fn id(&self, key: &str) -> Result<Uuid> {
        Ok(Uuid::parse_str(text(&self.binding.record, key)?)?)
    }
    async fn facts(&self, owner: &DatabaseConnection, employee: Uuid) -> Result<Value> {
        Ok(owner.query_one(sql("SELECT jsonb_build_object('employee',to_jsonb(e),'admission',to_jsonb(a),'cases',COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY revision) FROM probation_case_revision c WHERE c.tenant_id=e.tenant_id AND c.employee_id=e.id),'[]'::jsonb)) AS value FROM employee e JOIN probation_admission a ON a.tenant_id=e.tenant_id AND a.employee_id=e.id WHERE e.tenant_id=$1 AND e.id=$2", vec![self.tenant()?.into(),employee.into()])).await?.context("actual employee/admission evidence missing")?.try_get("", "value")?)
    }
}
async fn counts(owner: &DatabaseConnection) -> Result<Value> {
    Ok(owner.query_one(sql("SELECT jsonb_build_object('employees',(SELECT count(*) FROM employee),'users',(SELECT count(*) FROM \"user\"),'policies',(SELECT count(*) FROM probation_policy_version),'admissions',(SELECT count(*) FROM probation_admission),'cases',(SELECT count(*) FROM probation_case_revision),'reviews',(SELECT count(*) FROM probation_admission_review),'receipts',(SELECT count(*) FROM employee_create_receipt),'audits',(SELECT count(*) FROM employee_code_audit),'events',(SELECT count(*) FROM prejoining_event),'highWater',(SELECT high_water FROM employee_code_policy LIMIT 1)) AS value", vec![])).await?.context("counts unavailable")?.try_get("", "value")?)
}

fn check_attempt_history(f: &Fixture) -> Result<()> {
    let fixture_hash = hash(&std::fs::read(&f.receipt)?);
    for entry in std::fs::read_dir(&f.directory)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let canonical = name == "probation-admission-acceptance.json";
        let attempt = name
            .strip_prefix("probation-admission-attempt-")
            .and_then(|name| name.strip_suffix(".json"));
        if !canonical && attempt.is_none() {
            continue;
        }
        if let Some(id) = attempt {
            ensure!(
                Uuid::parse_str(id)?.to_string() == id,
                "invalid attempt name"
            );
        }
        let artifact = read(&path)?;
        ensure!(
            artifact["kind"] == "owned-probation-admission-acceptance-v1"
                && PathBuf::from(text(&artifact, "fixture")?).canonicalize()? == f.receipt
                && artifact["fixtureSha256"] == fixture_hash
                && artifact["target"] == f.binding.target
                && artifact["result"] == "FAILED",
            "a prior attempt is successful, incomplete, or has a different fixture binding"
        );
        if let Some(id) = attempt {
            ensure!(artifact["attemptId"] == id, "attempt UUID binding changed");
        }
    }
    Ok(())
}

fn actor_lock_delta(f: &Fixture) -> Result<Option<Value>> {
    let path = f.directory.join("probation-admission-actor-lock.json");
    if !path.exists() {
        return Ok(None);
    }
    let delta = read(&path)?;
    ensure!(
        delta["kind"] == "owned-probation-actor-lock-delta-v1"
            && PathBuf::from(text(&delta, "sourceReceipt")?).canonicalize()? == f.receipt
            && delta["sourceReceiptSha256"] == hash(&std::fs::read(&f.receipt)?)
            && delta["sourceSeedSha256"] == f.binding.record["runtimeContractSha256"]
            && delta["targetReceiptSha256"] == f.binding.record["targetReceiptSha256"]
            && delta["migrationReceiptSha256"] == f.binding.target["migrationReceiptSha256"]
            && delta["schema"] == f.binding.target["schema"]
            && delta["tenant"] == f.binding.target["tenant"]
            && delta["runtimeRole"] == f.binding.record["runtimeRole"]
            && delta["delta"] == json!({"role":{"update":["id"]}}),
        "actor-lock delta provenance changed"
    );
    let sql = f.directory.join("probation-admission-actor-lock.sql");
    ensure!(
        PathBuf::from(text(&delta, "sql")?).canonicalize()? == sql.canonicalize()?
            && delta["sqlSha256"] == hash(&std::fs::read(sql)?),
        "actor-lock SQL changed"
    );
    Ok(Some(
        json!({"path":path,"sha256":hash(&std::fs::read(&path)?)}),
    ))
}

fn require_zero_business(baseline: &Value) -> Result<()> {
    for key in [
        "employees",
        "policies",
        "admissions",
        "cases",
        "reviews",
        "receipts",
        "audits",
        "events",
    ] {
        ensure!(
            baseline[key] == 0,
            "refuse retry after any business write: {key}"
        );
    }
    ensure!(
        baseline["users"] == 7 && baseline["highWater"].is_null(),
        "synthetic setup baseline changed"
    );
    Ok(())
}
fn employee(joining: NaiveDate, kind: Option<&str>) -> NewEmployee {
    NewEmployee {
        employee_code: String::new(),
        first_name: "Native".into(),
        last_name: "Admission".into(),
        date_of_joining: joining,
        department_id: None,
        designation_id: None,
        reporting_manager_id: None,
        employment_type: kind.map(str::to_owned),
        status: "ACTIVE".into(),
        user_id: None,
    }
}
fn login(username: String, role: Uuid) -> NewLoginAccount {
    NewLoginAccount {
        username,
        email: None,
        password_hash: "synthetic-unused".into(),
        role_ids: vec![role],
    }
}
async fn create(
    db: &DatabaseConnection,
    f: &Fixture,
    entitlements: &Entitlements,
    request: Uuid,
    actor: Uuid,
    joining: NaiveDate,
    kind: Option<&str>,
) -> KabiPayResult<kabipay_db_entities::tenant::d0007_employee_core::employee::Model> {
    employee_create::create_for_actor(
        db,
        f.tenant().expect("validated tenant"),
        actor,
        employee(joining, kind),
        None,
        EmployeeCreateCommand {
            request_id: Some(request),
            override_reason: None,
            override_authorized: false,
        },
        entitlements,
    )
    .await
}
fn bounded_denial(error: &kabipay_common::KabiPayError) -> String {
    if let kabipay_common::KabiPayError::Database(
        sea_orm::DbErr::Exec(sea_orm::RuntimeErr::SqlxError(sea_orm::SqlxError::Database(
            database,
        )))
        | sea_orm::DbErr::Query(sea_orm::RuntimeErr::SqlxError(sea_orm::SqlxError::Database(
            database,
        ))),
    ) = error
    {
        let message: String = database
            .message()
            .chars()
            .filter(|character| !character.is_control())
            .take(300)
            .collect();
        return format!(
            "SQLSTATE {}: {message}",
            database.code().unwrap_or_default()
        );
    }
    error.to_string().chars().take(300).collect()
}

#[track_caller]
fn refused<T>(result: KabiPayResult<T>, code: &str) -> Result<()> {
    let stage = std::panic::Location::caller();
    match result {
        Err(error) => ensure!(
            error.code() == code,
            "denial stage {}:{} expected {code}, got {}: {}",
            stage.file(),
            stage.line(),
            error.code(),
            bounded_denial(&error)
        ),
        Ok(_) => anyhow::bail!(
            "denial stage {}:{} expected {code}",
            stage.file(),
            stage.line()
        ),
    }
    Ok(())
}
async fn snapshot(
    db: &DatabaseConnection,
    f: &Fixture,
    subject: Uuid,
) -> Result<probation_facts::Snapshot> {
    let tx = db.begin().await?;
    let result = probation_facts::load(&tx, f.tenant()?, f.id("admin")?, subject)
        .await?
        .context("review snapshot missing")?;
    tx.commit().await?;
    Ok(result)
}
fn review_input<'a>(
    s: &probation_facts::Snapshot,
    joining: NaiveDate,
    kind: Option<&'a str>,
    retained: bool,
) -> probation_facts::ReviewInput<'a> {
    probation_facts::ReviewInput {
        employee: s.employee_id,
        expected_admission: s.admission_id,
        expected_employee_revision: s.employee_revision,
        expected_facts_revision: s.facts_revision,
        expected_case_revision: s.case_revision,
        joining,
        employment_type: kind,
        reason: "Actual owned review of hiring facts",
        acknowledge_retained: retained,
    }
}
async fn configure(
    db: &DatabaseConnection,
    f: &Fixture,
    version: i32,
    mode: &str,
    types: &[String],
    today: NaiveDate,
) -> Result<probation_policy::Policy> {
    Ok(probation_policy::configure(
        db,
        f.tenant()?,
        f.id("admin")?,
        version,
        3,
        "HR_ONLY",
        if mode == "NO_NEW_HIRES" {
            None
        } else {
            Some(f.id("workflow")?)
        },
        mode,
        types,
        today,
        "Actual owned admission acceptance",
    )
    .await?)
}

async fn local_matrix(
    f: &Fixture,
    db: &DatabaseConnection,
    owner: &DatabaseConnection,
    events: &mut Vec<Value>,
) -> Result<()> {
    let tenant = f.tenant()?;
    let entitlements = Entitlements::load(owner, tenant).await?;
    let today = entitlements.business_date();
    let joining = today - Duration::days(200);
    let before = counts(owner).await?;
    ensure!(
        before["employees"] == 0
            && before["admissions"] == 0
            && before["cases"] == 0
            && before["receipts"] == 0,
        "native target consumed"
    );
    refused(
        create(
            db,
            f,
            &entitlements,
            Uuid::new_v4(),
            f.id("writer")?,
            joining,
            None,
        )
        .await,
        "VALIDATION_ERROR",
    )?;
    ensure!(
        counts(owner).await? == before,
        "missing-policy creation leaked state"
    );
    refused(
        probation_policy::configure(
            db,
            tenant,
            f.id("denied")?,
            0,
            3,
            "HR_ONLY",
            None,
            "NO_NEW_HIRES",
            &[],
            today,
            "Denied actor",
        )
        .await,
        "FORBIDDEN",
    )
    .context("unprivileged actor policy configuration must be denied")?;
    let no = configure(db, f, 0, "NO_NEW_HIRES", &[], today)
        .await
        .context("authorized initial NO_NEW_HIRES policy configuration")?;
    let tx = db.begin().await?;
    refused(
        probation_admission::decide(&tx, tenant, today - Duration::days(1), None).await,
        "VALIDATION_ERROR",
    )?;
    tx.rollback().await?;
    let request = Uuid::new_v4();
    let excluded_no = create(
        db,
        f,
        &entitlements,
        request,
        f.id("writer")?,
        joining,
        None,
    )
    .await?;
    let frozen_no = f.facts(owner, excluded_no.id).await?;
    ensure!(
        frozen_no["admission"]["policy_id"] == no.id.to_string()
            && frozen_no["admission"]["result"] == "NOT_APPLICABLE"
            && frozen_no["employee"]["status"] == "ACTIVE"
            && frozen_no["cases"] == json!([]),
        "NO policy not frozen"
    );
    let before_replay = counts(owner).await?;
    ensure!(
        create(
            db,
            f,
            &entitlements,
            request,
            f.id("writer")?,
            joining,
            None
        )
        .await?
        .id == excluded_no.id
            && counts(owner).await? == before_replay,
        "local retry changed evidence"
    );
    owner
        .execute(sql(
            "UPDATE \"user\" SET is_active=false WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), f.id("writer")?.into()],
        ))
        .await?;
    refused(
        create(
            db,
            f,
            &entitlements,
            Uuid::new_v4(),
            f.id("writer")?,
            joining,
            None,
        )
        .await,
        "FORBIDDEN",
    )?;
    ensure!(
        counts(owner).await? == before_replay,
        "inactive creator leaked state"
    );
    owner
        .execute(sql(
            "UPDATE \"user\" SET is_active=true WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), f.id("writer")?.into()],
        ))
        .await?;
    events.push(json!({"scenario":"no-policy/future-policy-denial + NO service create/replay + current creator denial","employee":excluded_no.id,"facts":frozen_no}));

    let all = configure(db, f, 1, "ALL_NEW_HIRES", &[], today).await?;
    let required = create(
        db,
        f,
        &entitlements,
        Uuid::new_v4(),
        f.id("writer")?,
        joining,
        None,
    )
    .await?;
    let required_facts = f.facts(owner, required.id).await?;
    ensure!(
        required_facts["employee"]["status"] == "PROBATION"
            && required_facts["admission"]["result"] == "REQUIRED"
            && required_facts["admission"]["policy_id"] == all.id.to_string()
            && required_facts["cases"]
                .as_array()
                .is_some_and(|v| v.len() == 1),
        "ALL did not open case"
    );
    let case = &required_facts["cases"][0];
    ensure!(
        case["state"] == "HR_REVIEW"
            && case["created_by"] == f.id("writer")?.to_string()
            && case["admission_id"] == required_facts["admission"]["id"],
        "automatic local case provenance wrong"
    );
    ensure!(
        f.facts(owner, excluded_no.id).await? == frozen_no,
        "new policy rewrote old NO evidence"
    );
    events.push(json!({"scenario":"ALL service create freezes case and prior NO remains immutable","facts":required_facts}));

    let types = configure(
        db,
        f,
        2,
        "EMPLOYMENT_TYPES",
        &[" full_time ".into(), " élan ".into()],
        today,
    )
    .await?;
    let before_missing = counts(owner).await?;
    refused(
        create(
            db,
            f,
            &entitlements,
            Uuid::new_v4(),
            f.id("writer")?,
            joining,
            None,
        )
        .await,
        "VALIDATION_ERROR",
    )?;
    ensure!(
        counts(owner).await? == before_missing,
        "missing type leaked state"
    );
    let included = create(
        db,
        f,
        &entitlements,
        Uuid::new_v4(),
        f.id("writer")?,
        joining,
        Some(" full_time "),
    )
    .await?;
    let unicode = create(
        db,
        f,
        &entitlements,
        Uuid::new_v4(),
        f.id("writer")?,
        joining,
        Some(" éLAN "),
    )
    .await?;
    let excluded = create(
        db,
        f,
        &entitlements,
        Uuid::new_v4(),
        f.id("writer")?,
        joining,
        Some("contractor"),
    )
    .await?;
    let unicode_excluded = create(
        db,
        f,
        &entitlements,
        Uuid::new_v4(),
        f.id("writer")?,
        joining,
        Some("élève"),
    )
    .await?;
    let db_normalizes_accent_case: bool = owner
        .query_one(sql(
            "SELECT upper(btrim($1::text))=upper(btrim($2::text)) AS equal",
            vec![" élan ".into(), " Élan ".into()],
        ))
        .await?
        .context("actual company normalization comparison unavailable")?
        .try_get("", "equal")?;
    let unicode_variant = create(
        db,
        f,
        &entitlements,
        Uuid::new_v4(),
        f.id("writer")?,
        joining,
        Some(" Élan "),
    )
    .await?;
    ensure!(
        f.facts(owner, unicode_variant.id).await?["admission"]["result"]
            == if db_normalizes_accent_case {
                "REQUIRED"
            } else {
                "NOT_APPLICABLE"
            },
        "accented-case behavior diverges from the company database"
    );
    for id in [included.id, unicode.id] {
        let facts = f.facts(owner, id).await?;
        ensure!(
            facts["admission"]["result"] == "REQUIRED"
                && facts["admission"]["policy_id"] == types.id.to_string(),
            "included DB-normalized type was excluded"
        );
    }
    for id in [excluded.id, unicode_excluded.id] {
        ensure!(
            f.facts(owner, id).await?["admission"]["result"] == "NOT_APPLICABLE",
            "excluded type was admitted"
        );
    }
    events.push(json!({"scenario":"type policy DB normalization: ASCII + nonASCII included/excluded and missing refusal","policy":types.id,"included":[included.id,unicode.id],"excluded":[excluded.id,unicode_excluded.id],"accentCase":{"employee":unicode_variant.id,"databaseEquivalent":db_normalizes_accent_case}}));

    corrections(
        f,
        db,
        owner,
        excluded.id,
        included.id,
        required.id,
        today,
        events,
    )
    .await?;
    import_modes(f, db, owner, joining, today, events).await?;
    prejoining_conversion(f, db, owner, joining, today, events).await?;
    storage_guards(f, db, owner, included.id, joining, events).await?;
    ensure!(
        f.facts(owner, excluded_no.id).await? == frozen_no,
        "later operations rewrote frozen NO evidence"
    );
    Ok(())
}

async fn corrections(
    f: &Fixture,
    db: &DatabaseConnection,
    owner: &DatabaseConnection,
    excluded: Uuid,
    included: Uuid,
    confirm: Uuid,
    today: NaiveDate,
    events: &mut Vec<Value>,
) -> Result<()> {
    let tenant = f.tenant()?;
    let original = f.facts(owner, excluded).await?;
    let old = snapshot(db, f, excluded).await?;
    let before = counts(owner).await?;
    refused(
        probation_facts::review(
            db,
            tenant,
            f.id("denied")?,
            review_input(&old, old.joining, Some("FULL_TIME"), false),
            today,
        )
        .await,
        "FORBIDDEN",
    )?;
    ensure!(
        counts(owner).await? == before,
        "denied correction leaked state"
    );
    probation_facts::review(
        db,
        tenant,
        f.id("admin")?,
        review_input(&old, old.joining, Some("FULL_TIME"), false),
        today,
    )
    .await?;
    let opened = f.facts(owner, excluded).await?;
    ensure!(
        opened["employee"]["probation_classification"] == "REQUIRED"
            && opened["cases"].as_array().is_some_and(|v| v.len() == 1)
            && opened["admission"] == original["admission"],
        "excluded-to-required correction lost frozen admission"
    );
    let after = counts(owner).await?;
    refused(
        probation_facts::review(
            db,
            tenant,
            f.id("admin")?,
            review_input(&old, old.joining, Some("CONTRACTOR"), false),
            today,
        )
        .await,
        "CONFLICT",
    )?;
    ensure!(
        counts(owner).await? == after,
        "stale correction leaked state"
    );
    let retained = snapshot(db, f, included).await?;
    let before = counts(owner).await?;
    refused(
        probation_facts::review(
            db,
            tenant,
            f.id("admin")?,
            review_input(&retained, retained.joining, Some("CONTRACTOR"), false),
            today,
        )
        .await,
        "CONFLICT",
    )?;
    ensure!(
        counts(owner).await? == before,
        "unacknowledged retained-required correction leaked state"
    );
    probation_facts::review(
        db,
        tenant,
        f.id("admin")?,
        review_input(
            &retained,
            retained.joining + Duration::days(1),
            Some("CONTRACTOR"),
            true,
        ),
        today,
    )
    .await?;
    let revised = f.facts(owner, included).await?;
    ensure!(
        revised["employee"]["probation_classification"] == "REQUIRED"
            && revised["cases"].as_array().is_some_and(|v| v.len() == 2)
            && revised["cases"][0]["state"] == "SUPERSEDED",
        "required correction did not preserve case history"
    );
    let facts = f.facts(owner, confirm).await?;
    let case = &facts["cases"][0];
    probation_decision::decide(
        db,
        tenant,
        f.id("hr")?,
        ScopeType::All,
        Uuid::parse_str(text(case, "id")?)?,
        case["revision"].as_i64().context("case revision")? as i32,
        f.id("workflowStep")?,
        "CONFIRM",
        Some(today),
        "Independent actual HR confirmation",
        today,
    )
    .await?;
    let confirmed = snapshot(db, f, confirm).await?;
    let before = counts(owner).await?;
    refused(
        employee_service::update_for_actor(
            db,
            tenant,
            confirm,
            employee_service::EmployeePatch {
                date_of_joining: Some(confirmed.joining + Duration::days(1)),
                ..Default::default()
            },
            Some(f.id("writer")?),
        )
        .await,
        "PROBATION_JOINING_DATE_LOCKED",
    )?;
    ensure!(
        counts(owner).await? == before,
        "generic confirmed joining edit changed state"
    );
    refused(
        probation_facts::review(
            db,
            tenant,
            f.id("admin")?,
            review_input(
                &confirmed,
                confirmed.joining + Duration::days(1),
                None,
                false,
            ),
            today,
        )
        .await,
        "CONFLICT",
    )?;
    ensure!(
        counts(owner).await? == before,
        "confirmed joining correction leaked state"
    );
    probation_facts::review(
        db,
        tenant,
        f.id("admin")?,
        review_input(&confirmed, confirmed.joining, Some("CONTRACTOR"), false),
        today,
    )
    .await?;
    let updated = snapshot(db, f, confirm).await?;
    ensure!(
        updated.facts_revision == confirmed.facts_revision + 1
            && updated.employee_revision == confirmed.employee_revision,
        "confirmed type edit did not advance independent facts revision"
    );
    let before = counts(owner).await?;
    refused(
        probation_facts::review(
            db,
            tenant,
            f.id("admin")?,
            review_input(&confirmed, confirmed.joining, Some("FULL_TIME"), false),
            today,
        )
        .await,
        "CONFLICT",
    )?;
    ensure!(
        counts(owner).await? == before,
        "stale confirmed facts revision leaked state"
    );
    events.push(json!({"scenario":"reviewed correction opens excluded, retains required with acknowledgement, preserves cases, locks confirmed DOJ and rejects stale facts","opened":opened,"retained":revised,"confirmed":f.facts(owner,confirm).await?}));
    Ok(())
}

async fn import_modes(
    f: &Fixture,
    db: &DatabaseConnection,
    owner: &DatabaseConnection,
    joining: NaiveDate,
    today: NaiveDate,
    events: &mut Vec<Value>,
) -> Result<()> {
    let tenant = f.tenant()?;
    let before = counts(owner).await?;
    let tx = db.begin().await?;
    refused(
        probation_admission::record_historical_import(
            &tx,
            tenant,
            Uuid::new_v4(),
            f.id("writer")?,
            today,
            Some("FULL_TIME"),
        )
        .await,
        "FORBIDDEN",
    )?;
    tx.rollback().await?;
    ensure!(
        counts(owner).await? == before,
        "unauthorized historical import leaked state"
    );
    let tx = db.begin().await?;
    let historical = Uuid::new_v4();
    probation_admission::record_historical_import(
        &tx,
        tenant,
        historical,
        f.id("importer")?,
        today,
        Some("FULL_TIME"),
    )
    .await?;
    let mut data = employee(joining, Some("FULL_TIME"));
    data.employee_code = "HIST0001".into();
    employee_service::create_with_id(&tx, tenant, historical, data).await?;
    tx.commit().await?;
    let history = f.facts(owner, historical).await?;
    ensure!(
        history["admission"]["result"] == "HISTORICAL_UNKNOWN"
            && history["admission"]["actor_kind"] == "HISTORICAL_IMPORT"
            && history["employee"]["probation_classification"] == "UNKNOWN"
            && history["cases"] == json!([]),
        "historical mode invented current admission"
    );
    let tx = db.begin().await?;
    let mut data = employee(joining, Some("FULL_TIME"));
    data.employee_code = "EMP0500".into();
    let before_override = counts(owner).await?;
    refused(
        probation_admission::create_imported_hire(
            &tx,
            tenant,
            f.id("importer")?,
            today,
            data,
            "Actual reviewed package code preservation",
        )
        .await,
        "FORBIDDEN",
    )?;
    tx.rollback().await?;
    ensure!(
        counts(owner).await? == before_override,
        "missing import override authority leaked state"
    );
    let tx = db.begin().await?;
    let mut data = employee(joining, Some("FULL_TIME"));
    data.employee_code = "EMP0500".into();
    refused(
        probation_admission::create_imported_hire(
            &tx,
            tenant,
            f.id("overrideImporter")?,
            today,
            data,
            "",
        )
        .await,
        "VALIDATION_ERROR",
    )?;
    tx.rollback().await?;
    ensure!(
        counts(owner).await? == before_override,
        "missing import override reason leaked state"
    );
    let tx = db.begin().await?;
    let mut data = employee(joining, Some("FULL_TIME"));
    data.employee_code = "EMP0500".into();
    let imported = probation_admission::create_imported_hire(
        &tx,
        tenant,
        f.id("overrideImporter")?,
        today,
        data,
        "Actual reviewed package code preservation",
    )
    .await?;
    tx.commit().await?;
    ensure!(
        f.facts(owner, imported.id).await?["admission"]["result"] == "REQUIRED",
        "new-hire import did not use current policy"
    );
    ensure!(
        counts(owner).await?["highWater"] == 500,
        "import override did not advance the allocator"
    );
    let audit:Value=owner.query_one(sql("SELECT to_jsonb(a) AS value FROM employee_code_audit a WHERE tenant_id=$1 AND employee_id=$2",vec![tenant.into(),imported.id.into()])).await?.context("import override audit missing")?.try_get("","value")?;
    ensure!(
        audit["actor_id"] == f.id("overrideImporter")?.to_string()
            && audit["operation"] == "OVERRIDE"
            && audit["reason"] == "Actual reviewed package code preservation"
            && audit["snapshot"] == json!({"employeeCode":"EMP0500","source":"new_hire_import"}),
        "new-hire import allocator audit mismatch"
    );
    let before = counts(owner).await?;
    let tx = db.begin().await?;
    let mut data = employee(joining, Some("FULL_TIME"));
    data.employee_code = "EMP0600".into();
    probation_admission::create_imported_hire(
        &tx,
        tenant,
        f.id("overrideImporter")?,
        today,
        data,
        "Actual rollback of reviewed package code",
    )
    .await?;
    tx.rollback().await?;
    ensure!(
        counts(owner).await? == before,
        "new-hire import transaction rollback leaked evidence"
    );
    events.push(json!({"scenario":"production historical/new-hire mode services, current import authority, rollback; excludes full importer CLI","historical":history,"newHire":f.facts(owner,imported.id).await?}));
    Ok(())
}

async fn prejoining_conversion(
    f: &Fixture,
    db: &DatabaseConnection,
    owner: &DatabaseConnection,
    joining: NaiveDate,
    today: NaiveDate,
    events: &mut Vec<Value>,
) -> Result<()> {
    let tenant = f.tenant()?;
    let reviewer = f.id("reviewer")?;
    let approved =
        prejoining::review(db, tenant, f.id("candidate")?, 0, reviewer, "APPROVE", None).await?;
    let before = counts(owner).await?;
    let mut supplied = employee(joining, Some("FULL_TIME"));
    supplied.employee_code = "MANUAL".into();
    refused(
        prejoining::confirm(
            db,
            tenant,
            approved.id,
            approved.revision,
            reviewer,
            supplied,
            login("manual-denied".into(), f.id("deniedRole")?),
            today,
        )
        .await,
        "VALIDATION_ERROR",
    )?;
    ensure!(
        counts(owner).await? == before,
        "fresh manual prejoining code changed allocation/admission state"
    );
    refused(
        prejoining::confirm(
            db,
            tenant,
            approved.id,
            approved.revision,
            f.id("writer")?,
            employee(joining, Some("FULL_TIME")),
            login("denied-conversion".into(), f.id("deniedRole")?),
            today,
        )
        .await,
        "FORBIDDEN",
    )?;
    ensure!(
        counts(owner).await? == before,
        "current prejoining review/write authority denial leaked state"
    );
    let bad_username = format!("e1-writer-{}", f.id("writer")?);
    refused(
        prejoining::confirm(
            db,
            tenant,
            approved.id,
            approved.revision,
            reviewer,
            employee(joining, Some("FULL_TIME")),
            login(bad_username, f.id("deniedRole")?),
            today,
        )
        .await,
        "USER_USERNAME_CONFLICT",
    )?;
    ensure!(
        counts(owner).await? == before
            && prejoining::find_for_confirmation(db, tenant, approved.id, reviewer)
                .await?
                .context("candidate missing")?
                .status
                == "APPROVED",
        "failed conversion did not roll back code/admission/candidate"
    );
    let joined = prejoining::confirm(
        db,
        tenant,
        approved.id,
        approved.revision,
        reviewer,
        employee(joining, Some("FULL_TIME")),
        login(format!("joined-{}", approved.id), f.id("deniedRole")?),
        today,
    )
    .await?;
    ensure!(
        joined.status == "JOINED",
        "actual prejoining conversion failed"
    );
    let subject = joined.employee_id.context("joined employee missing")?;
    let evidence = f.facts(owner, subject).await?;
    ensure!(
        evidence["admission"]["result"] == "REQUIRED"
            && evidence["admission"]["actor_user_id"] == reviewer.to_string()
            && evidence["employee"]["user_id"].as_str().is_some(),
        "converted final-chain admission or login missing"
    );
    let initial_high = before["highWater"]
        .as_i64()
        .context("current allocator high-water required")?;
    ensure!(
        counts(owner).await?["highWater"] == initial_high + 1,
        "prejoining did not consume exactly one allocator code"
    );
    let audit:Value=owner.query_one(sql("SELECT to_jsonb(a) AS value FROM employee_code_audit a WHERE tenant_id=$1 AND employee_id=$2",vec![tenant.into(),subject.into()])).await?.context("prejoining allocation audit missing")?.try_get("","value")?;
    ensure!(
        audit["operation"] == "ALLOCATE"
            && audit["actor_id"] == reviewer.to_string()
            && audit["snapshot"]
                == json!({"employeeCode":evidence["employee"]["employee_code"],"source":"prejoining","candidateId":approved.id}),
        "prejoining allocation audit does not match actual conversion"
    );
    let before = counts(owner).await?;
    let replay = prejoining::confirm(
        db,
        tenant,
        approved.id,
        approved.revision,
        reviewer,
        employee(joining, None),
        login(String::new(), Uuid::nil()),
        today,
    )
    .await?;
    ensure!(
        replay.employee_id == Some(subject) && counts(owner).await? == before,
        "joined retry duplicated final-chain evidence"
    );
    owner.execute(sql("UPDATE permission_scope SET scope_type='SELF' WHERE tenant_id=$1 AND role_id=$2 AND resource='employee' AND action='write'",vec![tenant.into(),f.id("reviewerRole")?.into()])).await?;
    refused(
        prejoining::find_for_confirmation(db, tenant, approved.id, reviewer).await,
        "FORBIDDEN",
    )?;
    ensure!(
        counts(owner).await? == before,
        "revoked employee write authority changed conversion evidence"
    );
    owner.execute(sql("UPDATE permission_scope SET scope_type='ALL' WHERE tenant_id=$1 AND role_id=$2 AND resource='employee' AND action='write'",vec![tenant.into(),f.id("reviewerRole")?.into()])).await?;
    owner.execute(sql("UPDATE permission_scope SET scope_type='SELF' WHERE tenant_id=$1 AND role_id=$2 AND resource='prejoining' AND action='review'",vec![tenant.into(),f.id("reviewerRole")?.into()])).await?;
    refused(
        prejoining::find_for_confirmation(db, tenant, approved.id, reviewer).await,
        "FORBIDDEN",
    )?;
    ensure!(
        counts(owner).await? == before,
        "revoked prejoining authority changed evidence"
    );
    events.push(json!({"scenario":"actual final-chain prejoining review/convert/replay + fresh manual code denial + independent current review/write denial + duplicate-login rollback","candidate":approved.id,"facts":evidence,"allocationAudit":audit}));
    Ok(())
}

async fn storage_guards(
    f: &Fixture,
    db: &DatabaseConnection,
    owner: &DatabaseConnection,
    subject: Uuid,
    joining: NaiveDate,
    events: &mut Vec<Value>,
) -> Result<()> {
    let tenant = f.tenant()?;
    let before = counts(owner).await?;
    ensure!(
        f.facts(owner, subject).await?["employee"]["confirmation_provenance"] == "UNKNOWN",
        "ordinary required open case must retain actual non-null UNKNOWN provenance"
    );
    refused(
        employee_service::update_for_actor(
            db,
            tenant,
            subject,
            employee_service::EmployeePatch {
                employment_type: Some("FULL_TIME".into()),
                ..Default::default()
            },
            Some(f.id("writer")?),
        )
        .await,
        "PROBATION_FACTS_REVIEW_REQUIRED",
    )?;
    ensure!(
        counts(owner).await? == before,
        "generic material employment-type edit changed state"
    );
    let mut data = employee(joining, Some("FULL_TIME"));
    data.employee_code = "BYPASS0001".into();
    let failure = employee_service::create(db, tenant, data)
        .await
        .err()
        .context("generic creation bypass unexpectedly succeeded")?;
    let kabipay_common::KabiPayError::Database(database_error) = failure else {
        anyhow::bail!("generic bypass did not reach the admission database guard")
    };
    ensure!(
        database_error
            .to_string()
            .contains("matching probation admission"),
        "generic bypass failed for fixture access instead of admission trigger: {database_error}"
    );
    let failure = db
        .execute(sql(
            "UPDATE employee SET date_of_joining=date_of_joining+1 WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), subject.into()],
        ))
        .await
        .err()
        .context("unreviewed joining edit succeeded")?;
    // 0146's existing open-case trigger is evaluated before the newer 0157
    // baseline guard. This actual subject still has an open required case.
    exact_postgres_guard(
        &failure,
        "PBP01",
        "pending probation case must be superseded before changing approval facts",
    )?;
    let failure = db
        .execute(sql(
            "UPDATE employee SET employment_type='FULL_TIME' WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), subject.into()],
        ))
        .await
        .err()
        .context("unreviewed employment-type edit succeeded")?;
    exact_postgres_guard(
        &failure,
        "PBP01",
        "probation applicability facts require review",
    )?;
    for (query,marker) in [("UPDATE probation_admission SET result=result WHERE tenant_id=$1 AND employee_id=$2","permission denied"),("DELETE FROM probation_admission WHERE tenant_id=$1 AND employee_id=$2","permission denied"),("UPDATE probation_admission_review SET reason=reason WHERE tenant_id=$1 AND employee_id=$2","permission denied")] {
        let failure=db.execute(sql(query,vec![tenant.into(),subject.into()])).await.err().context("immutable evidence mutation succeeded")?;
        ensure!(failure.to_string().contains(marker),"immutable ACL denial was not the expected boundary");
    }
    ensure!(
        counts(owner).await? == before,
        "denied storage bypass changed state"
    );
    events.push(json!({"scenario":"generic insert/unreviewed update trigger denials and immutable evidence ACL denials"}));
    mismatched_admission_references(f, db, owner, subject, events).await?;
    Ok(())
}

async fn mismatched_admission_references(
    f: &Fixture,
    db: &DatabaseConnection,
    owner: &DatabaseConnection,
    subject: Uuid,
    events: &mut Vec<Value>,
) -> Result<()> {
    let tenant = f.tenant()?;
    let before = counts(owner).await?;
    let other:Uuid=owner.query_one(sql("SELECT id FROM probation_admission WHERE tenant_id=$1 AND employee_id<>$2 ORDER BY id LIMIT 1",vec![tenant.into(),subject.into()])).await?.context("a different actual employee admission is required")?.try_get("","id")?;
    let case_insert="INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,state,created_by,admission_id) SELECT $1,$2,employee_id,revision+1000,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,'CANCELLED',created_by,$3 FROM probation_case_revision WHERE tenant_id=$4 AND employee_id=$5 ORDER BY revision DESC LIMIT 1";
    let failure = db
        .execute(sql(
            case_insert,
            vec![
                Uuid::new_v4().into(),
                tenant.into(),
                other.into(),
                tenant.into(),
                subject.into(),
            ],
        ))
        .await
        .err()
        .context("same-tenant different-employee case provenance was accepted")?;
    let case_constraint = foreign_key_name(&failure)?.to_owned();
    ensure!(
        case_constraint == "fk_probation_case_admission",
        "case mismatch reached unexpected boundary: {case_constraint}"
    );
    let review_fk:String=owner.query_one(sql("SELECT conname::text AS name FROM pg_constraint WHERE conrelid='probation_admission_review'::regclass AND contype='f' AND pg_get_constraintdef(oid) LIKE 'FOREIGN KEY (tenant_id, employee_id, admission_id)%'",vec![])).await?.context("actual composite review FK missing")?.try_get("","name")?;
    let review_insert="INSERT INTO probation_admission_review(id,tenant_id,employee_id,admission_id,employee_revision,facts_revision,case_revision,actor_user_id,reason,old_joining_date,new_joining_date,old_employment_type,new_employment_type,required_retained) SELECT $1,$2,id,$3,probation_revision,probation_fact_revision,NULL,$4,'Direct mismatched provenance attempt',date_of_joining,date_of_joining,employment_type,employment_type,false FROM employee WHERE tenant_id=$5 AND id=$6";
    let failure = db
        .execute(sql(
            review_insert,
            vec![
                Uuid::new_v4().into(),
                tenant.into(),
                other.into(),
                f.id("admin")?.into(),
                tenant.into(),
                subject.into(),
            ],
        ))
        .await
        .err()
        .context("same-tenant different-employee review provenance was accepted")?;
    ensure!(
        foreign_key_name(&failure)? == review_fk.as_str(),
        "review mismatch failed before its actual composite FK: {failure}"
    );
    let non_owning_tenant = Uuid::new_v4();
    let failure = db
        .execute(sql(
            case_insert,
            vec![
                Uuid::new_v4().into(),
                non_owning_tenant.into(),
                other.into(),
                tenant.into(),
                subject.into(),
            ],
        ))
        .await
        .err()
        .context("cross-tenant case provenance was accepted")?;
    let cross_case_constraint = foreign_key_name(&failure)?.to_owned();
    let failure = db
        .execute(sql(
            review_insert,
            vec![
                Uuid::new_v4().into(),
                non_owning_tenant.into(),
                other.into(),
                f.id("admin")?.into(),
                tenant.into(),
                subject.into(),
            ],
        ))
        .await
        .err()
        .context("cross-tenant review provenance was accepted")?;
    ensure!(
        failure
            .to_string()
            .contains("current probation review authority is required"),
        "cross-tenant review failed outside current tenant authority: {failure}"
    );
    ensure!(
        counts(owner).await? == before,
        "denied provenance references changed evidence"
    );
    events.push(json!({"scenario":"actual restricted cross-employee and non-owning-tenant admission reference refusals","sameTenantCaseConstraint":case_constraint,"sameTenantReviewConstraint":review_fk,"crossTenantCaseConstraint":cross_case_constraint,"crossTenantReviewBoundary":"current tenant authority"}));
    Ok(())
}

#[tokio::test]
#[ignore = "requires one explicitly prepared NEW final-chain receipt; never uses default database"]
async fn probation_admission_final_chain_owned() -> Result<()> {
    let f = Fixture::load()?;
    check_attempt_history(&f)?;
    let delta = actor_lock_delta(&f)?;
    let attempt = Uuid::new_v4();
    let output = f
        .directory
        .join(format!("probation-admission-attempt-{attempt}.json"));
    let owner = f
        .binding
        .connect(&f.binding.target, "controls_fixture")
        .await?;
    let db = f
        .binding
        .connect(&f.binding.target, text(&f.binding.record, "runtimeRole")?)
        .await?;
    let baseline = counts(&owner).await?;
    require_zero_business(&baseline)?;
    let mut events = Vec::new();
    let result = local_matrix(&f, &db, &owner, &mut events).await;
    let artifact = json!({"kind":"owned-probation-admission-acceptance-v1","attemptId":attempt,"fixture":f.receipt,"fixtureSha256":hash(&std::fs::read(&f.receipt)?),"actorLockDelta":delta,"target":f.binding.target,"baseline":baseline,"result":if result.is_ok(){"GREEN"}else{"FAILED"},"failure":result.as_ref().err().map(|error|format!("{error:#}").chars().take(1200).collect::<String>()),"observedScenarios":events,"limits":["No browser or production data","Import mode service acceptance excludes complete importer CLI","Foreign signed acceptance and immutable old-chain upgrade have separate receipts"]});
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output)?;
    file.write_all(&serde_json::to_vec_pretty(&artifact)?)?;
    file.sync_all()?;
    println!("Immutable admission attempt: {}", output.display());
    db.close().await?;
    owner.close().await?;
    result
}
