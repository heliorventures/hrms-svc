//! Guard for one additive controls continuation and an explicitly passed witness.
use anyhow::{ensure, Context, Result};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[path = "owned_organization_employee.rs"]
mod organization;
use organization::{string, OwnedEmployee};

const TARGET: &str = "fullchain-bc6f8c5d15164ab0be5a93b3fe92f352";
const ENCODING_ATTESTATION_SHA: &str =
    "4c319f29db15c94e578398970d04383ebff530a7045cd8db3b6b96f7b7d2504b";
const ENCODING_POINTERS: [&str; 7] = [
    "/employee/3/employment_type",
    "/employee/4/employment_type",
    "/employee/6/employment_type",
    "/probation_admission/5/employment_type",
    "/probation_admission/6/employment_type",
    "/probation_admission/7/employment_type",
    "/probation_policy_version/1/employment_types/1",
];

fn hash(path: &Path) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(std::fs::read(path)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires exact owned controls files; performs no database connection"]
    fn approved_encoding_attestation_matches_full_snapshot_hashes() {
        let mut fixture = OwnedControls::load().unwrap();
        let corrected = fixture.expected_witness().unwrap();
        let mut differences = Vec::new();
        witness_differences(
            &fixture.record["witnessSnapshot"],
            &corrected,
            "",
            &mut differences,
        );
        assert_eq!(differences.len(), 7);
        let pointers: std::collections::BTreeSet<_> = differences
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect();
        assert_eq!(pointers, ENCODING_POINTERS.into_iter().collect());
        fixture.record["witnessSnapshot"]["employee"][0]["first_name"] =
            json!("unreviewed unrelated change");
        assert!(fixture.expected_witness().is_err());
    }
}
fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(
        std::fs::read_to_string(path)?.trim_start_matches('\u{feff}'),
    )?)
}
fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
fn witness_differences(expected: &Value, actual: &Value, path: &str, output: &mut Vec<Value>) {
    if expected == actual {
        return;
    }
    match (expected, actual) {
        (Value::Object(left), Value::Object(right)) => {
            let keys: std::collections::BTreeSet<_> = left.keys().chain(right.keys()).collect();
            for key in keys {
                let next = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
                match (left.get(key), right.get(key)) {
                    (Some(left), Some(right)) => witness_differences(left, right, &next, output),
                    (left, right) => output.push(json!({"path":next,"expected":left,"actual":right,"expectedPresent":left.is_some(),"actualPresent":right.is_some()})),
                }
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                witness_differences(left, right, &format!("{path}/{index}"), output);
            }
        }
        _ => output.push(json!({"path":path,"expected":expected,"actual":actual,"expectedKind":value_kind(expected),"actualKind":value_kind(actual)})),
    }
}
fn bound_path(record: &Value, key: &str, expected: &Path) -> Result<PathBuf> {
    let path = PathBuf::from(string(record, key)?).canonicalize()?;
    ensure!(path == expected.canonicalize()?, "unexpected {key} path");
    let digest_key = if key == "sourceManifest" {
        "manifestSha256".to_owned()
    } else {
        format!("{key}Sha256")
    };
    ensure!(
        hash(&path)? == string(record, &digest_key)?,
        "changed {key} bytes"
    );
    Ok(path)
}

pub struct OwnedControls {
    pub record: Value,
    pub directory: PathBuf,
    pub receipt: PathBuf,
    binding: OwnedEmployee,
}
impl OwnedControls {
    fn expected_witness(&self) -> Result<Value> {
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .context("workspace required")?
            .to_path_buf();
        let path = workspace.join(".superpowers/sdd/configurable-controls-20261217/employee-controls-encoding-attestation-review.json");
        ensure!(
            hash(&path)? == ENCODING_ATTESTATION_SHA,
            "unapproved encoding attestation"
        );
        let proof = read(&path)?;
        ensure!(
            proof["kind"] == "owned-employee-controls-encoding-attestation-v1"
                && proof["controlsReceiptSha256"] == hash(&self.receipt)?
                && PathBuf::from(string(&proof, "controlsReceipt")?).canonicalize()?
                    == self.receipt,
            "encoding attestation receipt changed"
        );
        let original = &self.record["witnessSnapshot"];
        ensure!(
            format!("{:x}", Sha256::digest(serde_json::to_vec(original)?))
                == string(&proof, "originalSnapshotSha256")?,
            "full original witness snapshot changed"
        );
        let replacements = proof["replacements"]
            .as_array()
            .context("exact replacements required")?;
        ensure!(
            replacements.len() == ENCODING_POINTERS.len(),
            "exact seven replacements required"
        );
        let mut pointers = std::collections::BTreeSet::new();
        let mut expected = original.clone();
        // Reversibility is established by the approved immutable attestation.
        // Apply only its seven exact strings, with no general text normalization.
        for entry in replacements {
            let pointer = string(entry, "pointer")?;
            ensure!(
                ENCODING_POINTERS.contains(&pointer)
                    && pointers.insert(pointer)
                    && entry.as_object().is_some_and(|entry| entry.len() == 3)
                    && entry["original"].is_string()
                    && entry["utf8"].is_string()
                    && entry["original"] != entry["utf8"],
                "unreviewed encoding replacement"
            );
            let value = expected
                .pointer_mut(pointer)
                .context("original pointer required")?;
            ensure!(
                *value == entry["original"],
                "original encoding value changed"
            );
            *value = entry["utf8"].clone();
        }
        ensure!(
            format!("{:x}", Sha256::digest(serde_json::to_vec(&expected)?))
                == string(&proof, "canonicalSnapshotSha256")?,
            "full corrected witness snapshot changed"
        );
        Ok(expected)
    }

    pub fn load() -> Result<Self> {
        let receipt = PathBuf::from(std::env::var("HRMS_CONTROLS_EMPLOYEE_CURRENT_RECEIPT")?)
            .canonicalize()?;
        let directory = receipt
            .parent()
            .context("controls directory required")?
            .to_path_buf();
        ensure!(
            receipt.file_name().and_then(|value| value.to_str()) == Some("employee-controls.json")
                && directory.file_name().and_then(|value| value.to_str()) == Some(TARGET),
            "exact controls continuation required"
        );
        let record = read(&receipt)?;
        ensure!(
            record["kind"] == "owned-employee-controls-current-v1",
            "controls receipt kind invalid"
        );
        let root = directory.parent().context("owned root required")?;
        let manifest_path = bound_path(&record, "sourceManifest", &root.join("manifest.json"))?;
        let manifest = read(&manifest_path)?;
        let id = string(&manifest, "fixtureId")?;
        ensure!(
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "fixture id invalid"
        );
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .context("workspace required")?
            .to_path_buf();
        ensure!(
            root == workspace
                .join(".codex-tmp")
                .join(format!("controls-fixture-{id}"))
                .canonicalize()?
                && PathBuf::from(string(&manifest, "root")?).canonicalize()? == root
                && manifest["kind"] == "owned-local-controls-fixture-v1"
                && manifest["host"] == "127.0.0.1"
                && manifest["port"] == 52735
                && manifest["user"] == "controls_fixture"
                && PathBuf::from(string(&manifest, "data")?).canonicalize()?
                    == root.join("data").canonicalize()?,
            "owned cluster identity changed"
        );
        let target_path = bound_path(&record, "targetReceipt", &directory.join("receipt.json"))?;
        let target = read(&target_path)?;
        let original_path = bound_path(
            &record,
            "originalReceipt",
            &directory.join("probation-admission.json"),
        )?;
        let original = read(&original_path)?;
        let attestation_path = bound_path(
            &record,
            "originalAttestation",
            &directory.join("employee-controls-original-attestation.json"),
        )?;
        let attestation = read(&attestation_path)?;
        let original_seed = directory.join("probation-admission-seed.sql");
        let bytes = std::fs::read(&original_seed)?;
        let normalized = String::from_utf8(bytes.clone())?.replace("\r\n", "\n");
        ensure!(
            attestation["kind"] == "owned-controls-original-attestation-v1"
                && attestation["normalization"] == "CRLF_TO_LF_ONLY"
                && attestation["actualSha256"] == format!("{:x}", Sha256::digest(&bytes))
                && attestation["normalizedSha256"]
                    == format!("{:x}", Sha256::digest(normalized.as_bytes()))
                && attestation["normalizedSha256"] == original["runtimeContractSha256"]
                && attestation["originalExpectedSha256"] == original["runtimeContractSha256"]
                && attestation["originalReceiptSha256"] == record["originalReceiptSha256"]
                && attestation["targetReceiptSha256"] == record["targetReceiptSha256"]
                && PathBuf::from(string(&attestation, "originalReceipt")?).canonicalize()?
                    == original_path
                && PathBuf::from(string(&attestation, "targetReceipt")?).canonicalize()?
                    == target_path
                && PathBuf::from(string(&attestation, "originalSeed")?).canonicalize()?
                    == original_seed.canonicalize()?,
            "original setup attestation changed"
        );
        bound_path(
            &record,
            "seed",
            &directory.join("employee-controls-seed.sql"),
        )?;
        let witness_path = PathBuf::from(string(&record, "witnessReceipt")?).canonicalize()?;
        ensure!(
            witness_path.parent().and_then(Path::parent) == Some(root)
                && witness_path.file_name().and_then(|value| value.to_str())
                    == Some("probation-admission.json")
                && witness_path.parent() != Some(directory.as_path()),
            "witness must be a separate actual chain"
        );
        bound_path(&record, "witnessReceipt", &witness_path)?;
        let witness_target_path = bound_path(
            &record,
            "witnessTargetReceipt",
            &witness_path
                .parent()
                .context("witness directory required")?
                .join("receipt.json"),
        )?;
        let witness = read(&witness_target_path)?;
        let witness_receipt = read(&witness_path)?;
        let acceptance_path =
            PathBuf::from(string(&record, "witnessAcceptance")?).canonicalize()?;
        ensure!(
            acceptance_path.parent() == witness_path.parent(),
            "witness attempt outside exact directory"
        );
        bound_path(&record, "witnessAcceptance", &acceptance_path)?;
        let name = acceptance_path
            .file_name()
            .and_then(|value| value.to_str())
            .context("attempt name required")?;
        let attempt = name
            .strip_prefix("probation-admission-attempt-")
            .and_then(|name| name.strip_suffix(".json"))
            .context("explicit UUID attempt required")?;
        ensure!(
            Uuid::parse_str(attempt)?.to_string() == attempt,
            "attempt UUID invalid"
        );
        let acceptance = read(&acceptance_path)?;
        ensure!(
            acceptance["kind"] == "owned-probation-admission-acceptance-v1"
                && acceptance["result"] == "GREEN"
                && acceptance["attemptId"] == attempt
                && acceptance["fixtureSha256"] == record["witnessReceiptSha256"]
                && PathBuf::from(string(&acceptance, "fixture")?).canonicalize()? == witness_path
                && acceptance["target"] == witness,
            "witness lacks exact successful acceptance"
        );
        for (path, part, native) in [
            (&target_path, &target, &original),
            (&witness_target_path, &witness, &witness_receipt),
        ] {
            let schema = string(part, "schema")?
                .strip_prefix("controls_chain_")
                .context("actual schema required")?;
            ensure!(
                (10..=25).contains(&schema.len())
                    && schema.bytes().all(|byte| byte.is_ascii_digit()),
                "invalid actual schema"
            );
            ensure!(
                part["kind"] == "owned-controls-fullchain-v1"
                    && part["domain"] == "migration"
                    && part["database"] == format!("hrms_controls_migration_{}", &id[..12])
                    && part["database"] == manifest["databases"]["migration"]
                    && part["tenantReceipts"]
                        .as_u64()
                        .is_some_and(|count| count > 0)
                    && !Uuid::parse_str(string(part, "tenant")?)?.is_nil()
                    && PathBuf::from(string(part, "sourceManifest")?).canonicalize()?
                        == manifest_path
                    && PathBuf::from(string(part, "directory")?).canonicalize()?
                        == path.parent().context("chain directory required")?
                    && native["kind"] == "owned-probation-admission-native-v1"
                    && native["manifestSha256"] == record["manifestSha256"]
                    && native["targetReceiptSha256"] == hash(path)?
                    && native["targetMigrationSha256"] == part["migrationReceiptSha256"],
                "chain/native identity changed"
            );
        }
        ensure!(
            target["tenant"] != witness["tenant"]
                && target["schema"] != witness["schema"]
                && target["tenantReceipts"] == witness["tenantReceipts"]
                && record["runtimeRole"] == format!("employee_controls_native_{}", &TARGET[10..26]),
            "distinct current target/runtime required"
        );
        let mut identities = std::collections::BTreeSet::new();
        for key in [
            "reviewer",
            "reviewerRole",
            "policyAdmin",
            "importer",
            "auxiliaryRole",
            "builtinRole",
            "foreignPermission",
            "targetUser",
            "secondAdmin",
        ] {
            let id = Uuid::parse_str(string(&record, key)?)?;
            ensure!(
                !id.is_nil() && identities.insert(id),
                "distinct synthetic controls identities required"
            );
        }
        ensure!(
            record["reviewer"] == original["reviewer"]
                && record["reviewerRole"] == original["reviewerRole"]
                && record["policyAdmin"] == original["admin"]
                && record["importer"] == original["importer"],
            "original actor references changed"
        );
        let binding = OwnedEmployee {
            record: record.clone(),
            manifest,
            source: witness,
            target,
        };
        Ok(Self {
            record,
            directory,
            receipt,
            binding,
        })
    }
    pub fn tenant(&self) -> Result<Uuid> {
        OwnedEmployee::tenant(&self.binding.target)
    }
    pub fn id(&self, key: &str) -> Result<Uuid> {
        Ok(Uuid::parse_str(string(&self.record, key)?)?)
    }
    pub async fn connect(&self, runtime: bool) -> Result<DatabaseConnection> {
        self.binding
            .connect(
                &self.binding.target,
                if runtime {
                    string(&self.record, "runtimeRole")?
                } else {
                    "controls_fixture"
                },
            )
            .await
    }
    pub async fn verify_witness(&self) -> Result<()> {
        let expected = self.expected_witness()?;
        let db = self
            .binding
            .connect(&self.binding.source, "controls_fixture")
            .await?;
        let schema = OwnedEmployee::schema(&self.binding.source)?;
        let mut parts = Vec::new();
        for table in [
            "employee",
            "employee_code_policy",
            "employee_code_audit",
            "employee_create_receipt",
            "probation_policy_version",
            "probation_admission",
            "probation_admission_review",
            "probation_case_revision",
            "probation_outcome_event",
            "prejoining_event",
        ] {
            parts.push(format!("'{table}',(SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text),'[]'::jsonb) FROM \"{schema}\".\"{table}\" t)"));
        }
        // The preserved synthetic receipt was captured in Asia/Calcutta, while
        // SQLx starts sessions in UTC. Compare the complete immutable JSON in
        // one explicit read-only transaction with that same fixed representation.
        let snapshot = db.begin().await?;
        snapshot
            .execute(Statement::from_string(
                DbBackend::Postgres,
                "SET TRANSACTION READ ONLY",
            ))
            .await?;
        snapshot
            .execute(Statement::from_string(
                DbBackend::Postgres,
                "SET LOCAL TIME ZONE 'Asia/Calcutta'",
            ))
            .await?;
        let actual: Value = snapshot
            .query_one(Statement::from_string(
                DbBackend::Postgres,
                format!("SELECT jsonb_build_object({}) AS snapshot", parts.join(",")),
            ))
            .await?
            .context("witness snapshot required")?
            .try_get("", "snapshot")?;
        let session = snapshot
            .query_one(Statement::from_string(
                DbBackend::Postgres,
                "SELECT current_setting('TimeZone') AS zone,current_setting('transaction_read_only') AS read_only",
            ))
            .await?
            .context("witness session required")?;
        let zone: String = session.try_get("", "zone")?;
        let read_only: String = session.try_get("", "read_only")?;
        snapshot.rollback().await?;
        let mut differences = Vec::new();
        witness_differences(&expected, &actual, "", &mut differences);
        let diagnostic = self.directory.join(format!(
            "employee-controls-witness-diff-{}.json",
            Uuid::new_v4()
        ));
        use std::io::Write;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&diagnostic)?;
        output.write_all(&serde_json::to_vec_pretty(&json!({
            "kind":"owned-employee-controls-witness-comparison-v1",
            "controlsReceipt":self.receipt,"controlsReceiptSha256":hash(&self.receipt)?,
            "witnessSchema":schema,"sessionTimezone":zone,"transactionReadOnly":read_only,
            "originalExpected":self.record["witnessSnapshot"],"expected":expected,"actual":actual,
            "encodingAttestationSha256":ENCODING_ATTESTATION_SHA,
            "differenceCount":differences.len(),"differences":differences
        }))?)?;
        output.sync_all()?;
        db.close().await?;
        ensure!(
            actual == expected,
            "accepted witness business evidence changed; exact comparison: {}",
            diagnostic.display()
        );
        Ok(())
    }
    pub fn seal(&self, evidence: Value) -> Result<()> {
        use std::io::Write;
        let output = self.directory.join("employee-controls-acceptance.json");
        let artifact = json!({"kind":"owned-employee-controls-acceptance-v1","result":"GREEN","fixture":self.receipt,"fixtureSha256":hash(&self.receipt)?,"evidence":evidence,"limits":["Restricted service/runtime acceptance on exact synthetic tenant","Witness is read-only; no financial/browser/production acceptance","Full importer business run remains separate"]});
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?;
        file.write_all(&serde_json::to_vec_pretty(&artifact)?)?;
        file.sync_all()?;
        Ok(())
    }
}
