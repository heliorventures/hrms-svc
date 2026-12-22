//! Owning-Payroll-only current identity comparison, never a caller snapshot.
use crate::{execution::Execution, policy_endpoint::service_proof, store::*};
use axum::{Json, body::Bytes, extract::State, http::HeaderMap};
use kabipay_common::KabiPayResult;
use kabipay_organization_protocol::{PayrollReviewIdentityRequest, PayrollReviewIdentityResponse};
use sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use uuid::Uuid;

pub async fn compare(State(engine): State<Execution>, headers: HeaderMap, body: Bytes) -> KabiPayResult<Json<PayrollReviewIdentityResponse>> {
    let (tenant, service) = service_proof(&engine, &headers, "/internal/organization/payroll-review/identity", &body)?;
    let request: PayrollReviewIdentityRequest = serde_json::from_slice(&body)?;
    if service != "kabipay-payroll" || request.tenant_id != tenant
        || [tenant, request.principal_id, request.checker_user_id, request.nonce].iter().any(Uuid::is_nil) {
        return Err(denied());
    }
    engine.identities.require_eligible(tenant, request.checker_user_id, &engine.service_issuer).await?;
    let tx = engine.store.db.begin().await?;
    let checker = checker_principal(&tx, tenant, request.checker_user_id).await?;
    require_current_maker(&engine, &tx, tenant, request.principal_id).await?;
    tx.commit().await?;
    Ok(Json(PayrollReviewIdentityResponse { tenant_id:tenant, principal_id:request.principal_id,
        checker_user_id:request.checker_user_id, nonce:request.nonce, same_identity:checker==request.principal_id }))
}

async fn checker_principal(tx: &DatabaseTransaction, tenant: Uuid, user: Uuid) -> KabiPayResult<Uuid> {
    let rows = tx.query_all(sql("SELECT p.id FROM kabipay_ops.principal_login_link l JOIN kabipay_ops.principal p ON p.id=l.principal_id JOIN kabipay_ops.tenant t ON t.id=l.source_tenant_id WHERE l.source_tenant_id=$1 AND l.source_user_id=$2 AND l.issuer='kabipay-client' AND l.status='VERIFIED' AND p.status='ACTIVE' AND t.status='ACTIVE' AND NOT t.is_deleted ORDER BY l.id LIMIT 2 FOR SHARE OF l,p,t", vec![tenant.into(),user.into()])).await?;
    if rows.len()!=1 { return Err(denied()); }
    Ok(rows[0].try_get("", "id")?)
}

async fn require_current_maker(engine: &Execution, tx: &DatabaseTransaction, tenant: Uuid, principal: Uuid) -> KabiPayResult<()> {
    // An eligible current login must belong to an active source membership in
    // the same organization as an active installed owning-company membership.
    // Bounded enumeration supports genuine identities with multiple logins.
    let rows=tx.query_all(sql("SELECT l.source_tenant_id,l.source_user_id FROM kabipay_ops.principal p JOIN kabipay_ops.principal_login_link l ON l.principal_id=p.id JOIN kabipay_ops.tenant t ON t.id=l.source_tenant_id WHERE p.id=$1 AND p.status='ACTIVE' AND l.issuer='kabipay-client' AND l.status='VERIFIED' AND t.status='ACTIVE' AND NOT t.is_deleted AND EXISTS(SELECT 1 FROM kabipay_ops.organization_company target JOIN kabipay_ops.organization o ON o.id=target.organization_id JOIN kabipay_ops.organization_company source ON source.organization_id=target.organization_id JOIN kabipay_ops.tenant target_tenant ON target_tenant.id=target.tenant_id WHERE target.tenant_id=$2 AND source.tenant_id=l.source_tenant_id AND o.status='ACTIVE' AND target_tenant.status='ACTIVE' AND NOT target_tenant.is_deleted AND target.status='ACTIVE' AND target.installed_version=target.version AND target.runtime_status='ACTIVE' AND target.effective_from<=clock_timestamp() AND (target.effective_to IS NULL OR target.effective_to>clock_timestamp()) AND source.status='ACTIVE' AND source.effective_from<=clock_timestamp() AND (source.effective_to IS NULL OR source.effective_to>clock_timestamp())) ORDER BY l.id LIMIT 33 FOR SHARE OF p,l,t",vec![principal.into(),tenant.into()])).await?;
    if rows.is_empty() || rows.len()>32 { return Err(denied()); }
    let mut unavailable_identity = None;
    for row in rows {
        let source = row.try_get("", "source_tenant_id")?;
        let user = row.try_get("", "source_user_id")?;
        match engine.identities.require_eligible(source, user, &engine.service_issuer).await {
            Ok(()) => return Ok(()),
            Err(error @ kabipay_common::KabiPayError::Internal(_)) => unavailable_identity = Some(error),
            Err(_) => {},
        }
    }
    Err(unavailable_identity.unwrap_or_else(denied))
}
