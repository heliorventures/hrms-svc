//! Actual Auth handlers in an exact receipt-bound synthetic source or target.
#[path = "../../../scripts/tests/support/organization_owned_fixture.rs"]
#[allow(dead_code)]
mod owned;
use axum::{
    routing::{get, post},
    Extension, Router,
};
use kabipay_auth::{
    account_eligibility::account_eligibility, organization_identity::organization_identity,
    state::AppState,
};
use kabipay_common::db::{BoundTenantDatabase, TenantDbCache, TenantDbConfig};
use owned::OwnedWorkflow;
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let fixture = OwnedWorkflow::load()?;
    let part = match std::env::var("KABIPAY_ORGANIZATION_FIXTURE_COMPANY")?.as_str() {
        "source" => &fixture.source,
        "target" => &fixture.target,
        _ => anyhow::bail!("explicit source or target fixture required"),
    };
    let company = OwnedWorkflow::tenant(part)?;
    fixture.connect(part, "controls_fixture").await?;
    let ops = fixture.connect(&fixture.target, "controls_fixture").await?;
    let url = fixture.url(part, "controls_fixture")?;
    let schema = OwnedWorkflow::schema(part)?;
    let binding =
        BoundTenantDatabase::from_values(Some(&company.to_string()), Some(&url), Some(schema))?
            .ok_or_else(|| anyhow::anyhow!("fixed fixture binding required"))?;
    let state = AppState {
        ops_db: ops,
        tenant_cache: TenantDbCache::with_binding(binding),
        tenant_fallback: TenantDbConfig {
            db_host: "unused".into(),
            db_port: 1,
            db_name: "unused".into(),
            db_user: "unused".into(),
            db_password: "unused".into(),
            schema_name: "unused".into(),
        },
        jwt: kabipay_auth::jwt::JwtConfig {
            secret: b"unused-rs256-fixture".to_vec(),
            ops_access_ttl_secs: 60,
            client_access_ttl_secs: 60,
            refresh_ttl_secs: 60,
        },
    };
    let verifier = Arc::new(
        kabipay_organization_security::service_verifier_from_env("kabipay-auth")
            .map_err(|_| anyhow::anyhow!("explicit fixture service trust required"))?,
    );
    let router = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route(
            "/auth/client/organization-identity",
            post(organization_identity),
        )
        .route(
            "/auth/internal/account-eligibility",
            post(account_eligibility),
        )
        .layer(Extension(verifier))
        .with_state(state);
    let port: u16 = std::env::var("KABIPAY_FIXTURE_PORT")?.parse()?;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    axum::serve(listener, router).await?;
    Ok(())
}
