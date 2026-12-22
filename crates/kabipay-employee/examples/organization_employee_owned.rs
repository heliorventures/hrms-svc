//! Loopback-only owned fixture; all identity, delegation and Employee business code is production.
#[path = "support/owned_organization_employee.rs"]
mod owned;
use anyhow::Context;
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Extension, Json, Router,
};
use kabipay_common::db::{BoundTenantDatabase, TenantDbCache, TenantDbConfig};
use owned::{string, OwnedEmployee};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

struct PolicyFixture {
    db: DatabaseConnection,
    ops: DatabaseConnection,
    tenant: Uuid,
    admin: Uuid,
    workflow: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PolicyInput {
    expected_version: i32,
    mode: String,
}
async fn configure_policy(
    State(f): State<Arc<PolicyFixture>>,
    headers: HeaderMap,
    Json(input): Json<PolicyInput>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let run = async {
        use kabipay_common::KabiPayError;
        if std::env::var("KABIPAY_CLIENT_JWT_MODE").as_deref() != Ok("rs256") {
            return Err(KabiPayError::Unauthorised);
        }
        let bearer = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .ok_or(KabiPayError::Unauthorised)?;
        let actor = kabipay_common::client_jwt::verify_client_token(
            kabipay_common::jwt::extract_bearer(bearer)?,
            b"unused-rs256-fixture",
        )?;
        if actor.tenant_id != f.tenant || actor.sub != f.admin || actor.must_change_password {
            return Err(KabiPayError::Unauthorised);
        }
        let workflow = match (input.expected_version, input.mode.as_str()) {
            (0 | 2, "NO_NEW_HIRES") => None,
            (1 | 3, "ALL_NEW_HIRES") => Some(f.workflow),
            _ => {
                return Err(KabiPayError::Validation(
                    "only the four exact owned policy steps are allowed".into(),
                ))
            }
        };
        let context = kabipay_common::entitlements::Entitlements::load(&f.ops, f.tenant).await?;
        context.require("EMPLOYEE")?;
        let policy = kabipay_employee::services::probation_policy::configure(
            &f.db,
            f.tenant,
            actor.sub,
            input.expected_version,
            3,
            "HR_ONLY",
            workflow,
            &input.mode,
            &[],
            context.business_date(),
            "Owned signed new-hire admission acceptance",
        )
        .await?;
        Ok::<_, KabiPayError>(Json(
            serde_json::json!({"id":policy.id,"version":policy.version,
            "mode":policy.applicability_mode,"workflowId":policy.workflow_id,
            "effectiveFrom":policy.effective_from}),
        ))
    };
    run.await
        .map_err(|error| (StatusCode::CONFLICT, error.code().to_owned()))
}

fn fallback() -> TenantDbConfig {
    TenantDbConfig {
        db_host: "unused".into(),
        db_port: 1,
        db_name: "unused".into(),
        db_user: "unused".into(),
        db_password: "unused".into(),
        schema_name: "unused".into(),
    }
}
fn cache(
    fixture: &OwnedEmployee,
    part: &serde_json::Value,
    user: &str,
) -> anyhow::Result<TenantDbCache> {
    let tenant = OwnedEmployee::tenant(part)?.to_string();
    let url = fixture.url(part, user)?;
    let binding = BoundTenantDatabase::from_values(
        Some(&tenant),
        Some(&url),
        Some(OwnedEmployee::schema(part)?),
    )?
    .context("exact fixed company binding required")?;
    Ok(TenantDbCache::with_binding(binding))
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let fixture = OwnedEmployee::load()?;
    let ops = fixture.connect(&fixture.target, "controls_fixture").await?;
    let router = match std::env::var("KABIPAY_EMPLOYEE_FIXTURE_MODE")?.as_str() {
        "source-auth" => {
            anyhow::ensure!(
                std::env::var("KABIPAY_CLIENT_JWT_MODE").as_deref() == Ok("rs256"),
                "real company-bound RS256 verification required"
            );
            fixture
                .connect(&fixture.source, "controls_fixture")
                .await?
                .close()
                .await?;
            let state = kabipay_auth::state::AppState {
                ops_db: ops,
                tenant_cache: cache(&fixture, &fixture.source, "controls_fixture")?,
                tenant_fallback: fallback(),
                jwt: kabipay_auth::jwt::JwtConfig {
                    secret: b"unused-rs256-fixture".to_vec(),
                    ops_access_ttl_secs: 60,
                    client_access_ttl_secs: 60,
                    refresh_ttl_secs: 60,
                },
            };
            let verifier = Arc::new(kabipay_organization_security::service_verifier_from_env(
                "kabipay-auth",
            )?);
            Router::new()
                .route(
                    "/auth/client/organization-identity",
                    post(kabipay_auth::organization_identity::organization_identity),
                )
                .route(
                    "/auth/internal/account-eligibility",
                    post(kabipay_auth::account_eligibility::account_eligibility),
                )
                .layer(Extension(verifier))
                .with_state(state)
        }
        "employee" => {
            let role = string(&fixture.record, "runtimeRole")?;
            let db = fixture.connect(&fixture.target, role).await?;
            let cache = cache(&fixture, &fixture.target, role)?;
            let policy_state = Arc::new(PolicyFixture {
                db,
                ops: ops.clone(),
                tenant: OwnedEmployee::tenant(&fixture.target)?,
                admin: string(&fixture.record, "policyAdmin")?.parse()?,
                workflow: string(&fixture.record, "workflow")?.parse()?,
            });
            let policy = Router::new()
                .route("/fixture/probation-policy", post(configure_policy))
                .with_state(policy_state);
            Router::new().merge(policy).route(
                "/internal/organization/command",
                post(move |headers: HeaderMap, body: Bytes| {
                    let (cache, ops) = (cache.clone(), ops.clone());
                    async move {
                        let (tenant, db) = kabipay_organization_tenant::command_database(
                            "kabipay-employee",
                            &headers,
                            &body,
                            &cache,
                            &ops,
                            &fallback(),
                        )
                        .await
                        .map_err(|_| {
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                "Employee company routing unavailable".to_owned(),
                            )
                        })?;
                        kabipay_organization_tenant::handle(
                            kabipay_employee::organization::EmployeeAdapter,
                            tenant,
                            db,
                            &ops,
                            headers,
                            body,
                        )
                        .await
                    }
                }),
            )
        }
        _ => anyhow::bail!("explicit source-auth or employee mode required"),
    };
    let port: u16 = std::env::var("KABIPAY_FIXTURE_PORT")?.parse()?;
    anyhow::ensure!(
        port > 1024 && port != 5432 && port != 52735,
        "dedicated loopback HTTP port required"
    );
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    axum::serve(
        listener,
        router
            .route("/health", get(|| async { "ok" }))
            .layer(DefaultBodyLimit::max(65536)),
    )
    .await?;
    Ok(())
}
