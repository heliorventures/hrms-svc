use super::{read_policy, update_policy, PolicyUpdate};
use crate::state::AppState;
use axum::{
    extract::State,
    http::{header, HeaderMap},
    response::IntoResponse,
    Json,
};
use kabipay_common::{
    db::resolve_required_tenant_db, jwt::extract_bearer, KabiPayError, KabiPayResult,
};
use kabipay_db_entities::ops::tenant;
use sea_orm::{DatabaseConnection, EntityTrait};
use uuid::Uuid;

async fn principal(
    state: &AppState,
    headers: &HeaderMap,
) -> KabiPayResult<(DatabaseConnection, Uuid, Uuid)> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or(KabiPayError::Unauthorised)?;
    let claims = kabipay_common::client_jwt::verify_client_token(
        extract_bearer(bearer)?,
        &state.jwt.secret,
    )?;
    state.tenant_cache.require_tenant(claims.tenant_id)?;
    let company = tenant::Entity::find_by_id(claims.tenant_id)
        .one(&state.ops_db)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    if company.status != "ACTIVE" || company.is_deleted {
        return Err(KabiPayError::Unauthorised);
    }
    let db = resolve_required_tenant_db(
        claims.tenant_id,
        &state.ops_db,
        &state.tenant_cache,
        &state.tenant_fallback,
    )
    .await?;
    Ok((db, claims.tenant_id, claims.sub))
}

pub async fn get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, KabiPayError> {
    let (db, tenant, actor) = principal(&state, &headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(read_policy(&db, tenant, actor).await?),
    ))
}

pub async fn put(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<PolicyUpdate>,
) -> Result<impl IntoResponse, KabiPayError> {
    let (db, tenant, actor) = principal(&state, &headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(update_policy(&db, tenant, actor, input).await?),
    ))
}

#[cfg(test)]
mod tests;
