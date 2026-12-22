//! Exercise the actual executable with no company configuration or database.
use std::{
    path::Path,
    process::{Command, Output},
};
use uuid::Uuid;

fn inventory(directory: &Path, policy: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kabipay-tenant-maintenance"));
    command
        .current_dir(directory)
        .env_clear()
        .arg("--list-maintenance-jobs");
    if let Some(system_root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }
    command.env(
        "DATABASE_URL",
        "postgresql://synthetic-secret-that-must-not-appear@invalid.example/database",
    );
    if let Some(policy) = policy {
        command.env("KABIPAY_MAINTENANCE_POLICY_FILE", policy);
    }
    command.output().unwrap()
}

#[test]
fn inventory_runs_before_company_or_database_configuration_and_redacts_invalid_policy() {
    let directory = std::env::temp_dir().join(format!("maintenance-inventory-{}", Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let result = std::panic::catch_unwind(|| {
        let output = inventory(&directory, None);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["jobs"].as_array().unwrap().len(), 12);
        assert_eq!(value["timezone"], "UTC");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("synthetic-secret"));
        let policy = directory.join("owner-policy.json");
        std::fs::write(&policy, r#"{"version":1,"jobs":{"surveys":{"enabled":false,"reconciliationCron":"*/5 * * * *"}}}"#).unwrap();
        let output = inventory(&directory, Some(&policy));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["jobs"][2]["enabled"], false);
        assert_eq!(value["jobs"][2]["reconciliationCron"], "*/5 * * * *");
        std::fs::write(
            &policy,
            r#"{"version":1,"jobs":{},"accidentalSecret":"synthetic-secret-that-must-not-appear"}"#,
        )
        .unwrap();
        let output = inventory(&directory, Some(&policy));
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("invalid maintenance policy"));
        assert!(!stderr.contains("synthetic-secret"));
        assert!(!stderr.contains("configured company"));
    });
    let _ = std::fs::remove_file(directory.join("owner-policy.json"));
    std::fs::remove_dir(&directory).unwrap();
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}
