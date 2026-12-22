//! Startup-only operator controls for the fixed maintenance job inventory.
use crate::reconciliation_cron::ReconciliationCron;
use chrono::{DateTime, Utc};
use serde::{
    de::{self, MapAccess, Visitor},
    Deserialize, Deserializer,
};
use std::{collections::BTreeMap, fmt, io::Read};

pub(crate) const NONURGENT_RECONCILE_SECONDS: i64 = 900;

pub(crate) const JOBS: [(&str, u64); 12] = [
    ("offboarding", 5),
    ("attendance", 60),
    ("surveys", 5),
    ("celebrations", 60),
    ("probation_reminders", NONURGENT_RECONCILE_SECONDS as u64),
    ("leave_accrual", NONURGENT_RECONCILE_SECONDS as u64),
    ("comp_off_automatic", NONURGENT_RECONCILE_SECONDS as u64),
    ("performance_cycles", NONURGENT_RECONCILE_SECONDS as u64),
    ("performance_deadlines", NONURGENT_RECONCILE_SECONDS as u64),
    ("company_upload_expiry", NONURGENT_RECONCILE_SECONDS as u64),
    ("video_upload_expiry", NONURGENT_RECONCILE_SECONDS as u64),
    ("private_file_cleanup", 60),
];

#[derive(Clone, Default)]
pub(crate) struct MaintenancePolicy {
    jobs: BTreeMap<String, JobPolicy>,
}

#[derive(Clone)]
struct JobPolicy {
    enabled: bool,
    expression: Option<String>,
    cron: Option<ReconciliationCron>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPolicy {
    version: u8,
    jobs: KnownJobs,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawJob {
    enabled: bool,
    #[serde(default, deserialize_with = "non_null_cron")]
    reconciliation_cron: Option<String>,
}

fn non_null_cron<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

struct KnownJobs(BTreeMap<String, RawJob>);

impl<'de> Deserialize<'de> for KnownJobs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KnownJobsVisitor;
        impl<'de> Visitor<'de> for KnownJobsVisitor {
            type Value = KnownJobs;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object of unique known maintenance jobs")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut jobs = BTreeMap::new();
                while let Some(job) = map.next_key::<String>()? {
                    if !JOBS.iter().any(|(known, _)| *known == job) || jobs.contains_key(&job) {
                        return Err(de::Error::custom("unknown or duplicate maintenance job"));
                    }
                    jobs.insert(job, map.next_value::<RawJob>()?);
                }
                Ok(KnownJobs(jobs))
            }
        }
        deserializer.deserialize_map(KnownJobsVisitor)
    }
}

impl MaintenancePolicy {
    pub(crate) fn from_env() -> Result<Self, String> {
        let Some(path) = std::env::var_os("KABIPAY_MAINTENANCE_POLICY_FILE") else {
            return Ok(Self::default());
        };
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|_| "cannot inspect maintenance policy file")?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err("maintenance policy must be a regular non-symlink file".into());
        }
        let file = std::fs::File::open(path).map_err(|_| "cannot open maintenance policy file")?;
        let metadata = file
            .metadata()
            .map_err(|_| "cannot inspect opened maintenance policy file")?;
        if !metadata.is_file() || metadata.len() > 65_536 {
            return Err("maintenance policy must be a regular file of at most 65536 bytes".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o022 != 0 {
                return Err("maintenance policy must not be group or world writable".into());
            }
        }
        let mut raw = String::new();
        file.take(65_537)
            .read_to_string(&mut raw)
            .map_err(|_| "cannot read maintenance policy as UTF-8")?;
        Self::parse(&raw)
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        if raw.len() > 65_536 {
            return Err("maintenance policy exceeds 65536 bytes".into());
        }
        // Do not include parser source excerpts in errors: the operator file may
        // contain accidental secrets, even though no secret fields are accepted.
        let raw: RawPolicy =
            serde_json::from_str(raw).map_err(|_| "invalid maintenance policy JSON or fields")?;
        if raw.version != 1 {
            return Err("unsupported maintenance policy version".into());
        }
        let mut jobs = BTreeMap::new();
        for (name, raw) in raw.jobs.0 {
            let cron = raw
                .reconciliation_cron
                .as_deref()
                .map(ReconciliationCron::parse)
                .transpose()?;
            jobs.insert(
                name,
                JobPolicy {
                    enabled: raw.enabled,
                    expression: raw.reconciliation_cron,
                    cron,
                },
            );
        }
        Ok(Self { jobs })
    }

    pub(crate) fn enabled_jobs(&self) -> Vec<String> {
        JOBS.iter()
            .filter(|(job, _)| self.jobs.get(*job).is_none_or(|rule| rule.enabled))
            .map(|(job, _)| (*job).to_owned())
            .collect()
    }

    pub(crate) fn next_reconciliation(
        &self,
        job: &str,
        after: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, String> {
        self.jobs
            .get(job)
            .and_then(|rule| rule.cron.as_ref())
            .map(|cron| {
                cron.next_after(after)
                    .ok_or_else(|| "maintenance cron exceeds supported UTC calendar".into())
            })
            .transpose()
    }

    pub(crate) fn inventory(&self, notification_seconds: u64, poll_ms: u128) -> serde_json::Value {
        let jobs: Vec<_> = JOBS.iter().map(|(name, seconds)| {
            let rule = self.jobs.get(*name);
            let expression = rule.and_then(|rule| rule.expression.as_deref());
            serde_json::json!({ "job": name, "enabled": rule.is_none_or(|rule| rule.enabled),
                "reconciliationCron": expression, "reconciliationSeconds": if expression.is_some() { None } else {
                    Some(if *name == "celebrations" { notification_seconds } else { *seconds })
                } })
        }).collect();
        serde_json::json!({ "version": 1, "timezone": "UTC", "jobs": jobs,
            "bounds": { "pollMilliseconds": poll_ms, "leaseSeconds": 45, "executionTimeoutSeconds": 35,
                "concurrentGlobal": 4, "concurrentPerCompany": 2, "retryMinimumSeconds": 5,
                "retryMaximumSeconds": 300, "maximumCronBytes": 256, "maximumPolicyBytes": 65536,
                "replaysMissedSlots": false, "sourceWakesAndExactDeadlines": true, "permanentHoldsPreserved": true } })
    }
}

#[cfg(test)]
#[path = "maintenance_policy_tests.rs"]
mod tests;
