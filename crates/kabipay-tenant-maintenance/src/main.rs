//! Source-owned business maintenance, independently deployed from transport delivery.
mod migrate_legacy;
mod notification_failure;
mod notification_schedule;
mod schedule;
mod schedule_policy;
mod schedule_store;
use anyhow::Context;
use kabipay_common::db::{
    connect_ops_db, resolve_required_tenant_db, TenantDbCache, TenantDbConfig,
};
use kabipay_common::load_dotenv;
use kabipay_common::subgraph::{ops_dsn_from_env, tenant_db_config_from_env};
use kabipay_common::telemetry::init_tracing;
use kabipay_db_entities::ops::tenant_database;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, QueryFilter,
    Statement,
};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use tokio::task::JoinSet;
use uuid::Uuid;

fn poll_interval() -> anyhow::Result<Duration> {
    let raw = std::env::var("KABIPAY_TENANT_MAINTENANCE_POLL_MS").unwrap_or_else(|_| "1000".into());
    let milliseconds = raw
        .parse::<u64>()
        .context("invalid KABIPAY_TENANT_MAINTENANCE_POLL_MS")?;
    anyhow::ensure!(
        (250..=5000).contains(&milliseconds),
        "KABIPAY_TENANT_MAINTENANCE_POLL_MS must be 250..5000"
    );
    Ok(Duration::from_millis(milliseconds))
}

async fn active_tenant_ids(
    ops: &DatabaseConnection,
    cache: &TenantDbCache,
) -> anyhow::Result<Vec<Uuid>> {
    let rows = tenant_database::Entity::find()
        .filter(tenant_database::Column::IsActive.eq(true))
        .filter(tenant_database::Column::TenantId.is_in(cache.configured_tenant_ids()))
        .all(ops)
        .await
        .context("list tenant_database")?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        if seen.insert(row.tenant_id) {
            out.push(row.tenant_id);
        }
    }
    out.sort_unstable();
    Ok(out)
}

fn operator_tenants(
    args: &[String],
    bound: Option<Uuid>,
    configured: Vec<Uuid>,
) -> anyhow::Result<Vec<Uuid>> {
    if args.len() == 1 && args[0] == "--verify-maintenance-schedules" {
        anyhow::ensure!(
            !configured.is_empty(),
            "Maintenance verification requires configured companies"
        );
        return Ok(configured);
    }
    Ok(vec![bound.context(
        "Operator maintenance requires an explicit fixed company binding",
    )?])
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    load_dotenv();
    init_tracing("kabipay-tenant-maintenance");
    let cache = TenantDbCache::from_env()?;
    anyhow::ensure!(
        cache.is_company_runtime(),
        "Tenant maintenance requires configured company sources"
    );
    let dsn = ops_dsn_from_env();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let lifecycle = kabipay_common::service_lifecycle::LifecycleConfig::from_env()?;
    let ops_db = if args.is_empty() {
        kabipay_common::db::availability::connect_validated(&dsn, &cache, &lifecycle).await?
    } else {
        let db = connect_ops_db(&dsn).await?;
        cache.validate_binding_registration(&db).await?;
        db
    };
    let fallback: TenantDbConfig = tenant_db_config_from_env();
    if !args.is_empty() {
        let companies = operator_tenants(
            &args,
            cache.bound_tenant_id(),
            cache.configured_tenant_ids(),
        )?;
        if args.len() == 1 && args[0] == "--verify-maintenance-schedules" {
            let active = active_tenant_ids(&ops_db, &cache).await?;
            anyhow::ensure!(companies.iter().all(|tid|active.contains(tid)),"Maintenance verification requires every configured company to have an active mapping");
            for tid in companies {
                let db = resolve_required_tenant_db(tid, &ops_db, &cache, &fallback).await?;
                schedule_store::verify(&db, tid).await.with_context(|| {
                    format!(
                        "maintenance capability verification failed for configured company {tid}"
                    )
                })?;
            }
            tracing::info!("configured company maintenance schedule capabilities verified");
            return Ok(());
        }
        let tid = companies[0];
        let db = resolve_required_tenant_db(tid, &ops_db, &cache, &fallback).await?;
        match args.as_slice() {
            [mode, path] if mode == "--migrate-delivery" => {
                migrate_legacy::run(&db, tid, path, false).await?
            }
            [mode, path, execute] if mode == "--migrate-delivery" && execute == "--execute" => {
                migrate_legacy::run(&db, tid, path, true).await?
            }
            [mode] if mode == "--verify-delivery-ownership" => {
                migrate_legacy::verify_ownership(&db, tid).await?
            }
            _ => anyhow::bail!("Unsupported maintenance operator arguments"),
        }
        return Ok(());
    }
    let interval = poll_interval()?;
    let notification_interval = notification_schedule::interval(
        std::env::var("KABIPAY_NOTIFICATION_SWEEP_SECONDS")
            .ok()
            .as_deref(),
    )
    .map_err(anyhow::Error::msg)?;
    tracing::info!(
        poll_ms = interval.as_millis(),
        offboarding_reconcile_seconds = 5,
        survey_reconcile_seconds = 5,
        attendance_reconcile_seconds = 60,
        performance_upload_reconcile_seconds = 300,
        "durable tenant maintenance started; migration 0133 required"
    );
    let check = kabipay_common::db::availability::database_check(ops_db.clone(), cache.clone());
    let mut last_probe: Option<Instant> = None;
    let mut handles = HashMap::<Uuid, DatabaseConnection>::new();
    let mut order = Vec::new();
    let mut running = HashMap::<Uuid, usize>::new();
    let mut tasks = JoinSet::<(Uuid, kabipay_common::KabiPayResult<()>)>::new();
    loop {
        while let Some(result) = tasks.try_join_next() {
            match result {
                Ok((tid, result)) => {
                    if let Some(count) = running.get_mut(&tid) {
                        *count = count.saturating_sub(1);
                    }
                    if let Err(error) = result {
                        tracing::error!(%tid,code=error.code(),"maintenance scheduling database operation failed");
                    }
                }
                Err(_) => {
                    anyhow::bail!(
                        "maintenance task terminated unexpectedly; durable leases retained"
                    );
                }
            }
        }
        if last_probe.is_none_or(|at| at.elapsed() >= lifecycle.probe_interval) {
            match tokio::time::timeout(lifecycle.operation_timeout, check()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) if !error.retryable() => return Err(error.into()),
                _ => {
                    tokio::time::sleep(lifecycle.probe_interval).await;
                    continue;
                }
            }
            // Cached handles serve indexed discovery only. Every actual claim
            // rechecks source binding and admission through the normal resolver.
            let tenants = active_tenant_ids(&ops_db, &cache).await?;
            handles.retain(|tid, _| tenants.contains(tid));
            order.retain(|tid| tenants.contains(tid));
            for tid in tenants {
                if !handles.contains_key(&tid) {
                    let db = resolve_required_tenant_db(tid, &ops_db, &cache, &fallback).await?;
                    schedule_store::enroll(&db, tid).await.with_context(|| {
                        format!("0133 maintenance enrollment required for configured company {tid}")
                    })?;
                    schedule_store::verify(&db, tid).await.with_context(|| {
                        format!("maintenance capability verification failed for configured company {tid}")
                    })?;
                    // Re-derive hints on startup/reactivation. Preserve holds,
                    // active leases, wake generations and previous outcomes.
                    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                        "UPDATE maintenance_schedule SET next_due_at=LEAST(next_due_at,clock_timestamp()) WHERE tenant_id=$1",[tid.into()])).await?;
                    handles.insert(tid, db);
                    order.push(tid);
                }
            }
            last_probe = Some(Instant::now());
        }
        schedule_policy::rotate(&mut order);
        for tid in &order {
            if tasks.len() >= 4 {
                break;
            }
            if running.get(tid).copied().unwrap_or(0) >= 2 {
                continue;
            }
            let Some(db) = handles.get(tid) else {
                continue;
            };
            let tid = *tid;
            let db = db.clone();
            let ops = ops_db.clone();
            let cache = cache.clone();
            let fallback = fallback.clone();
            *running.entry(tid).or_default() += 1;
            tasks.spawn(async move {
                (
                    tid,
                    schedule::run_company(tid, db, ops, cache, fallback, notification_interval)
                        .await,
                )
            });
        }
        tokio::select! {
            _=tokio::time::sleep(interval)=>{},
            result=tokio::signal::ctrl_c()=>{result?;while tasks.join_next().await.is_some() {}break;},
        }
    }
    Ok(())
}

#[cfg(test)]
mod command_tests {
    use super::*;
    #[test]
    fn unbound_shared_verification_uses_exact_allowlist_and_destructive_modes_stay_bound() {
        let companies = vec![Uuid::from_u128(1), Uuid::from_u128(2)];
        assert_eq!(
            operator_tenants(
                &["--verify-maintenance-schedules".into()],
                None,
                companies.clone()
            )
            .unwrap(),
            companies
        );
        assert!(
            operator_tenants(&["--verify-maintenance-schedules".into()], None, vec![]).is_err()
        );
        assert!(operator_tenants(
            &["--migrate-delivery".into(), "unused".into()],
            None,
            companies.clone()
        )
        .is_err());
        assert_eq!(
            operator_tenants(
                &["--migrate-delivery".into(), "unused".into()],
                Some(companies[0]),
                companies.clone()
            )
            .unwrap(),
            vec![companies[0]]
        );
    }
}
