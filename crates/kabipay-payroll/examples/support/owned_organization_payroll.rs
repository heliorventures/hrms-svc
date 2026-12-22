//! Receipt-gated native controller; all authorization and business handlers are production code.
#[path = "../../../kabipay-loans/tests/support/fixture.rs"]
#[allow(dead_code)]
mod loan_fixture;
#[path = "../../../../scripts/tests/support/organization_owned_fixture.rs"]
mod owned;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use kabipay_common::{
    context::{ClientClaims, ScopeType},
    entitlements::Entitlements,
    KabiPayError, KabiPayResult,
};
use kabipay_loans::{CommandMeta, LoanActorScope, LoanCommand};
use owned::OwnedWorkflow;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone)]
struct FixtureState {
    db: DatabaseConnection,
    ops: DatabaseConnection,
    tenant: Uuid,
    target: serde_json::Value,
}
fn failure(error: KabiPayError) -> (StatusCode, String) {
    (StatusCode::CONFLICT, error.code().into())
}
fn claims(headers: &HeaderMap, tenant: Uuid) -> KabiPayResult<ClientClaims> {
    if std::env::var("KABIPAY_CLIENT_JWT_MODE").as_deref() != Ok("rs256") {
        return Err(KabiPayError::Unauthorised);
    }
    let header = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .ok_or(KabiPayError::Unauthorised)?;
    let actor = kabipay_common::client_jwt::verify_client_token(
        kabipay_common::jwt::extract_bearer(header)?,
        b"unused-rs256-fixture",
    )?;
    if actor.tenant_id != tenant || actor.sub.is_nil() {
        return Err(KabiPayError::Unauthorised);
    }
    Ok(actor)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewInput {
    cycle: Uuid,
    revision: i32,
    fingerprint: String,
    action: String,
    reason: String,
    #[serde(default)]
    acknowledgement: kabipay_payroll::services::payroll_draft::FinalizeAcknowledgement,
}
async fn review(
    State(f): State<Arc<FixtureState>>,
    headers: HeaderMap,
    Json(input): Json<ReviewInput>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let actor = claims(&headers, f.tenant).map_err(failure)?;
    let context = Entitlements::load(&f.ops, f.tenant)
        .await
        .map_err(failure)?;
    let result = kabipay_payroll::services::payroll_approval::change(
        &f.db,
        f.tenant,
        &actor,
        &context,
        input.cycle,
        input.revision,
        &input.fingerprint,
        &input.action,
        &input.reason,
        input.acknowledgement,
    )
    .await
    .map_err(failure)?;
    Ok(Json(serde_json::to_value(result).map_err(|_| {
        failure(KabiPayError::Internal(
            "fixture review serialization failed".into(),
        ))
    })?))
}
async fn loan_command(
    f: &FixtureState,
    actor: &ClientClaims,
    command: LoanCommand,
    key: &str,
    version: i64,
) -> KabiPayResult<kabipay_loans::LoanCommandResult> {
    let context = Entitlements::load(&f.ops, f.tenant).await?;
    let permission = command.permission();
    let tx = f.db.begin().await?;
    kabipay_payables::lock_current_identity(&tx, f.tenant, actor.sub).await?;
    if kabipay_common::important_email::current_email_permission_scope(
        &tx,
        f.tenant,
        actor.sub,
        permission.wire(),
    )
    .await?
        != Some(ScopeType::All)
    {
        return Err(KabiPayError::Unauthorised);
    }
    let scope = LoanActorScope::from_verified_claims(actor, f.tenant, permission)
        .and_then(|a| a.with_tenant_entitlements(context))
        .map_err(|_| KabiPayError::Unauthorised)?;
    let result = kabipay_loans::execute_command(
        &tx,
        &scope,
        &CommandMeta {
            idempotency_key: key.into(),
            expected_version: version,
        },
        &command,
    )
    .await
    .map_err(|_| KabiPayError::Validation("native loan setup command rejected".into()))?;
    tx.commit().await?;
    Ok(result)
}
async fn prepare_financial(
    State(f): State<Arc<FixtureState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let actor = claims(&headers, f.tenant).map_err(failure)?;
    let mut employee_headers = HeaderMap::new();
    employee_headers.insert(
        "authorization",
        headers
            .get("x-employee-authorization")
            .ok_or_else(|| failure(KabiPayError::Unauthorised))?
            .clone(),
    );
    let employee_actor = claims(&employee_headers, f.tenant).map_err(failure)?;
    let id = |key: &str| Uuid::parse_str(f.target[key].as_str().unwrap()).unwrap();
    if actor.sub != id("manager")
        || employee_actor.sub != id("user")
        || employee_actor.employee_id != Some(id("employee"))
        || actor.sub == employee_actor.sub
    {
        return Err(failure(KabiPayError::Unauthorised));
    }
    let context = Entitlements::load(&f.ops, f.tenant)
        .await
        .map_err(failure)?;
    let today = context.business_date();
    let mut fixture = loan_fixture::Fixture {
        db: f.db.clone(),
        entitlements: Some(context.clone()),
        tenant: f.tenant,
        employee: id("employee"),
        user: id("user"),
        other: id("employee"),
        other_user: id("user"),
        manager: actor.sub,
        workflow: id("workflow"),
        step: id("step"),
        policy: Uuid::nil(),
        today,
    };
    let policy = loan_command(
        &f,
        &actor,
        LoanCommand::PublishPolicy {
            key: "organization-native".into(),
            currency: fixture.currency(),
            effective_from: today,
            effective_to: None,
            rules: loan_fixture::fixture_policy_rules(fixture.workflow, 100000),
        },
        "org-native-policy",
        1,
    )
    .await
    .map_err(failure)?;
    fixture.policy = policy.record_id;
    let request = loan_command(
        &f,
        &employee_actor,
        LoanCommand::SubmitRequest {
            request_id: None,
            employee_id: None,
            policy_id: fixture.policy,
            amount: 10000.into(),
            purpose: "Synthetic organization recovery".into(),
            notes: None,
            preferences: serde_json::json!({}),
        },
        "org-native-request",
        1,
    )
    .await
    .map_err(failure)?;
    let mut decision = fixture.approval(
        request.record_id,
        kabipay_loans_domain::InterestMethod::InterestFree,
    );
    if let LoanCommand::DecideRequest { first_due_date, .. } = &mut decision {
        *first_due_date = Some(today);
    }
    let loan = loan_command(&f, &actor, decision, "org-native-approval", request.version)
        .await
        .map_err(failure)?
        .loan_id
        .ok_or_else(|| failure(KabiPayError::Unauthorised))?;
    loan_command(
        &f,
        &actor,
        LoanCommand::RecordDisbursement {
            loan_id: loan,
            payment: fixture.payment(10000),
        },
        "org-native-funding",
        1,
    )
    .await
    .map_err(failure)?;
    let tx = f.db.begin().await.map_err(|e| failure(e.into()))?;
    let authority = kabipay_payables::PayableAuthority::local(
        &actor,
        f.tenant,
        kabipay_payables::Action::PayrollPrepare,
    )
    .map_err(failure)?;
    use chrono::Datelike;
    let prepayment = kabipay_payables::salary::record_prepayment(
        &tx,
        &authority,
        fixture.employee,
        today.year(),
        today.month() as i32,
        500000,
        today,
        "SYNTHETIC:DEBIT",
        "ORGANIZATION-SALARY-PREPAYMENT",
        serde_json::json!({"evidence_reference":"synthetic observed salary payment"}),
        "org-native-prepayment",
    )
    .await
    .map_err(failure)?;
    tx.commit().await.map_err(|e| failure(e.into()))?;
    Ok(Json(
        serde_json::json!({"loan_id":loan,"prepayment_id":prepayment}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EscapedProofInput {
    job_id: Uuid,
}

async fn escaped_proof(
    State(f): State<Arc<FixtureState>>,
    headers: HeaderMap,
    Json(input): Json<EscapedProofInput>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let actor = claims(&headers, f.tenant).map_err(failure)?;
    if actor.sub.to_string() != f.target["manager"].as_str().unwrap_or_default() {
        return Err(failure(KabiPayError::Unauthorised));
    }
    let tx = f.db.begin().await.map_err(|e| failure(e.into()))?;
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT request_body,authority_reference FROM organization_payroll_job WHERE tenant_id=$1 AND id=$2 AND state='QUEUED'",
        [f.tenant.into(),input.job_id.into()])).await.map_err(|e|failure(e.into()))?.ok_or_else(||failure(KabiPayError::Unauthorised))?;
    let body = row
        .try_get::<Vec<u8>>("", "request_body")
        .map_err(|e| failure(e.into()))?;
    let reference = serde_json::from_value(
        row.try_get::<serde_json::Value>("", "authority_reference")
            .map_err(|e| failure(e.into()))?,
    )
    .map_err(|_| failure(KabiPayError::Unauthorised))?;
    // The production authenticated refresh mints this proof inside this exact
    // business transaction; no test constructor or caller snapshot is involved.
    let proof = kabipay_organization_tenant::refresh_payroll_job_authority(
        &tx, &f.ops, f.tenant, &body, &reference,
    )
    .await
    .map_err(failure)?;
    let authority = kabipay_payables::PayableAuthority::organization(
        &proof.payroll_authority().map_err(failure)?,
    );
    authority.revalidate(&tx).await.map_err(failure)?;
    let escaped = proof.clone();
    tx.commit().await.map_err(|e| failure(e.into()))?;
    let next = f.db.begin().await.map_err(|e| failure(e.into()))?;
    let escaped_authority = kabipay_payables::PayableAuthority::organization(
        &escaped.payroll_authority().map_err(failure)?,
    );
    let denied = matches!(
        escaped_authority.revalidate(&next).await,
        Err(KabiPayError::Forbidden(_))
    );
    next.rollback().await.map_err(|e| failure(e.into()))?;
    if !denied {
        return Err(failure(KabiPayError::Validation(
            "escaped signed proof crossed a transaction boundary".into(),
        )));
    }
    Ok(Json(
        serde_json::json!({"original_transaction_valid":true,"escaped_clone_denied":true}),
    ))
}
pub async fn run() -> anyhow::Result<()> {
    let owned = OwnedWorkflow::load()?;
    let tenant = OwnedWorkflow::tenant(&owned.target)?;
    let runtime = owned.target["runtimeRole"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("restricted runtime role required"))?;
    anyhow::ensure!(
        runtime.starts_with("financial_native_") && runtime != "controls_fixture",
        "restricted payroll runtime required"
    );
    let f = Arc::new(FixtureState {
        db: owned.connect(&owned.target, runtime).await?,
        ops: owned.connect(&owned.target, "controls_fixture").await?,
        tenant,
        target: owned.target.clone(),
    });
    let command = post(
        |State(f): State<Arc<FixtureState>>, headers: HeaderMap, body: Bytes| async move {
            kabipay_organization_tenant::handle(
                kabipay_payroll::organization::PayrollAdapter,
                f.tenant,
                f.db.clone(),
                &f.ops,
                headers,
                body,
            )
            .await
        },
    );
    let run = post(|State(f): State<Arc<FixtureState>>| async move {
        kabipay_payroll::organization_job_worker::run_one(&f.db, &f.ops, f.tenant)
            .await
            .map(|worked| Json(serde_json::json!({"worked":worked})))
            .map_err(failure)
    });
    let router = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/internal/organization/command", command)
        .route("/fixture/run-one", run)
        .route("/fixture/review", post(review))
        .route("/fixture/prepare-financial", post(prepare_financial))
        .route("/fixture/escaped-proof", post(escaped_proof))
        .with_state(f);
    let port: u16 = std::env::var("KABIPAY_FIXTURE_PORT")?.parse()?;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    axum::serve(listener, router).await?;
    Ok(())
}
