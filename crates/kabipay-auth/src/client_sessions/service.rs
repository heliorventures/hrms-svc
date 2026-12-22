use super::{
    policy::SessionWindow,
    repository::{self as repo, Family},
    rotation, TokenPair,
};
use crate::{jwt::JwtConfig, rbac, tokens};
use chrono::{DateTime, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::{
    d0005_auth_rbac::{user, user_session},
    d0007_employee_core::employee,
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QuerySelect,
    TransactionTrait,
};
use uuid::Uuid;

async fn current_user<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    id: Uuid,
) -> KabiPayResult<user::Model> {
    let row = user::Entity::find_by_id(id)
        .filter(user::Column::TenantId.eq(tenant))
        .lock_shared()
        .one(db)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    if !row.is_active || row.is_deleted {
        return Err(KabiPayError::Unauthorised);
    }
    Ok(row)
}

fn family_from_window(
    tenant: Uuid,
    user: Uuid,
    window: SessionWindow,
    last_refreshed_at: DateTime<Utc>,
) -> Family {
    Family {
        id: Uuid::new_v4(),
        tenant_id: tenant,
        user_id: user,
        created_at: window.created_at,
        absolute_expires_at: window.absolute_expires_at,
        last_refreshed_at,
        last_activity_at: last_refreshed_at,
        idle_ttl_seconds: window.policy.idle_ttl_seconds,
        access_ttl_seconds: window.policy.access_ttl_seconds,
        policy_version: window.policy.version,
        revoked_at: None,
    }
}

async fn pair<C: ConnectionTrait>(
    db: &C,
    family: &Family,
    user: &user::Model,
    raw: String,
    jwt: &JwtConfig,
) -> KabiPayResult<TokenPair> {
    let employee_id = employee::Entity::find()
        .select_only()
        .column(employee::Column::Id)
        .filter(employee::Column::TenantId.eq(family.tenant_id))
        .filter(employee::Column::UserId.eq(user.id))
        .filter(employee::Column::IsDeleted.eq(false))
        .into_tuple::<Uuid>()
        .one(db)
        .await?;
    let auth = rbac::load_client_authorization(db, family.tenant_id, user.id).await?;
    let now = Utc::now();
    let expires =
        family
            .window()
            .access_expiry(now, family.last_activity_at, jwt.client_access_ttl_secs)?;
    let email = user.email.as_deref().unwrap_or(&user.username);
    let access = jwt.issue_client_access_until(
        user.id,
        family.tenant_id,
        email,
        employee_id,
        user.must_change_password,
        auth.roles,
        auth.permissions,
        auth.permission_scopes,
        auth.resource_scopes,
        now,
        expires,
    )?;
    Ok(TokenPair {
        access,
        refresh: raw,
        token_type: "Bearer",
        expires_in: expires.timestamp() - now.timestamp(),
        tenant_id: Some(family.tenant_id),
        username: Some(user.username.clone()),
        email: email.into(),
        user_id: user.id,
        must_change_password: user.must_change_password,
        session_expires_at: Some(family.absolute_expires_at.timestamp()),
    })
}

pub async fn start_client_session(
    db: &DatabaseConnection,
    tenant: Uuid,
    verified_user: &user::Model,
    jwt: &JwtConfig,
) -> KabiPayResult<TokenPair> {
    let tx = db.begin().await?;
    let user = current_user(&tx, tenant, verified_user.id).await?;
    if user.password_hash != verified_user.password_hash {
        return Err(KabiPayError::Unauthorised);
    }
    let policy = repo::policy(&tx, tenant).await?;
    let now = Utc::now();
    let window = SessionWindow::new(now, policy)?;
    let family = family_from_window(tenant, user.id, window, now);
    let (opaque, _) = tokens::generate_refresh();
    let raw = format!("{tenant}.{opaque}");
    let result = pair(&tx, &family, &user, raw.clone(), jwt).await?;
    repo::insert_family(&tx, &family).await?;
    repo::insert_token(
        &tx,
        Uuid::new_v4(),
        family.id,
        &tokens::hash_refresh(&raw),
        now,
        window.absolute_expires_at,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

async fn adopt_legacy<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    hash: &str,
    user_id: Uuid,
) -> KabiPayResult<Family> {
    let legacy = user_session::Entity::find()
        .filter(user_session::Column::TokenHash.eq(hash))
        .filter(user_session::Column::UserId.eq(user_id))
        .lock_exclusive()
        .one(db)
        .await?;
    let Some(legacy) = legacy else {
        let token = repo::token(db, hash, tenant)
            .await?
            .ok_or(KabiPayError::Unauthorised)?;
        return repo::family(db, token.family_id, tenant, true).await;
    };
    // Legacy created_at is the last recorded issuance/rotation, not recoverable original login.
    let policy = repo::policy(db, tenant).await?;
    let mut window = SessionWindow::new(legacy.created_at, policy)?;
    window.absolute_expires_at = window.absolute_expires_at.min(legacy.expires_at);
    window.access_expiry(Utc::now(), legacy.created_at, 1)?;
    let family = family_from_window(tenant, user_id, window, legacy.created_at);
    repo::insert_family(db, &family).await?;
    repo::insert_token(
        db,
        legacy.id,
        family.id,
        hash,
        legacy.created_at,
        window.absolute_expires_at,
    )
    .await?;
    repo::exec(
        db,
        "DELETE FROM user_session WHERE id=$1",
        vec![legacy.id.into()],
    )
    .await?;
    Ok(family)
}

pub async fn rotate_client_session(
    db: &DatabaseConnection,
    tenant: Uuid,
    raw: &str,
    jwt: &JwtConfig,
) -> KabiPayResult<TokenPair> {
    let tx = db.begin().await?;
    let hash = tokens::hash_refresh(raw);
    let existing = repo::token(&tx, &hash, tenant).await?;
    let user_id = match &existing {
        Some(t) => repo::family(&tx, t.family_id, tenant, false).await?.user_id,
        None => {
            user_session::Entity::find()
                .filter(user_session::Column::TokenHash.eq(&hash))
                .one(&tx)
                .await?
                .ok_or(KabiPayError::Unauthorised)?
                .user_id
        }
    };
    // User first, then family: same order as password change avoids lock inversion.
    let user = current_user(&tx, tenant, user_id).await?;
    let mut family = match existing {
        Some(t) => repo::family(&tx, t.family_id, tenant, true).await?,
        None => adopt_legacy(&tx, tenant, &hash, user_id).await?,
    };
    let now = Utc::now();
    if family.revoked_at.is_some() {
        return Err(KabiPayError::Unauthorised);
    }
    family
        .window()
        .access_expiry(now, family.last_activity_at, jwt.client_access_ttl_secs)?;
    let token = repo::token(&tx, &hash, tenant)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    if let Some(consumed_at) = token.consumed_at {
        let replacement_id = token
            .replacement_token_id
            .ok_or(KabiPayError::Unauthorised)?;
        let replacement =
            rotation::retry_refresh_token(&jwt.secret, raw, tenant, family.id, replacement_id)?;
        let next = repo::token(&tx, &tokens::hash_refresh(&replacement), tenant).await?;
        if !rotation::retry_allowed(
            consumed_at,
            now,
            next.is_some_and(|t| {
                t.id == replacement_id && t.consumed_at.is_none() && t.expires_at > now
            }),
        ) {
            return Err(KabiPayError::Unauthorised);
        }
        let result = pair(&tx, &family, &user, replacement, jwt).await?;
        tx.commit().await?;
        return Ok(result);
    }
    if token.expires_at <= now {
        return Err(KabiPayError::Unauthorised);
    }
    let next_id = Uuid::new_v4();
    let replacement = rotation::retry_refresh_token(&jwt.secret, raw, tenant, family.id, next_id)?;
    family.last_refreshed_at = now;
    let result = pair(&tx, &family, &user, replacement.clone(), jwt).await?;
    // Defer the lineage FK until commit so consumption can precede inserting its replacement.
    repo::exec(&tx, "UPDATE client_session_token SET consumed_at=$2,replacement_token_id=$3 WHERE id=$1 AND consumed_at IS NULL", vec![token.id.into(), now.into(), next_id.into()]).await?;
    repo::insert_token(
        &tx,
        next_id,
        family.id,
        &tokens::hash_refresh(&replacement),
        now,
        family.absolute_expires_at,
    )
    .await?;
    repo::exec(
        &tx,
        "UPDATE client_session_family SET last_refreshed_at=$2 WHERE id=$1",
        vec![family.id.into(), now.into()],
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

/// Record a client-reported interaction using server time and the current family credential.
pub async fn record_client_activity(
    db: &DatabaseConnection,
    tenant: Uuid,
    raw: &str,
    observed_raw: &str,
) -> KabiPayResult<()> {
    let tx = db.begin().await?;
    let hash = tokens::hash_refresh(raw);
    let initial = repo::token(&tx, &hash, tenant)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    let observed = repo::token(&tx, &tokens::hash_refresh(observed_raw), tenant)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    if observed.family_id != initial.family_id {
        return Err(KabiPayError::Unauthorised);
    }
    let user_id = repo::family(&tx, initial.family_id, tenant, false).await?.user_id;
    current_user(&tx, tenant, user_id).await?;
    let family = repo::family(&tx, initial.family_id, tenant, true).await?;
    let now = Utc::now();
    if family.revoked_at.is_some() {
        return Err(KabiPayError::Unauthorised);
    }
    family.window().access_expiry(now, family.last_activity_at, 1)?;
    let token = repo::token(&tx, &hash, tenant)
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    if token.family_id != family.id || token.consumed_at.is_some() || token.expires_at <= now {
        return Err(KabiPayError::Unauthorised);
    }
    repo::exec(&tx, "UPDATE client_session_family SET last_activity_at=$2 WHERE id=$1", vec![family.id.into(), now.into()]).await?;
    // Tokens issued before this rollout may have been capped at the old idle boundary.
    repo::exec(&tx, "UPDATE client_session_token SET expires_at=$2 WHERE id=$1 AND expires_at<$2", vec![token.id.into(), family.absolute_expires_at.into()]).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn revoke_client_family(
    db: &DatabaseConnection,
    tenant: Uuid,
    raw: &str,
) -> KabiPayResult<()> {
    let tx = db.begin().await?;
    let hash = tokens::hash_refresh(raw);
    if let Some(token) = repo::token(&tx, &hash, tenant).await? {
        repo::family(&tx, token.family_id, tenant, true).await?;
        repo::exec(
            &tx,
            "UPDATE client_session_family SET revoked_at=COALESCE(revoked_at,$2) WHERE id=$1",
            vec![token.family_id.into(), Utc::now().into()],
        )
        .await?;
    } else {
        repo::exec(&tx, "DELETE FROM user_session s USING \"user\" u WHERE s.user_id=u.id AND u.tenant_id=$1 AND s.token_hash=$2", vec![tenant.into(), hash.into()]).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn revoke_user_families<C: ConnectionTrait>(
    db: &C,
    tenant: Uuid,
    user: Uuid,
) -> KabiPayResult<()> {
    repo::exec(db, "UPDATE client_session_family SET revoked_at=COALESCE(revoked_at,$3) WHERE tenant_id=$1 AND user_id=$2", vec![tenant.into(), user.into(), Utc::now().into()]).await?;
    Ok(())
}
