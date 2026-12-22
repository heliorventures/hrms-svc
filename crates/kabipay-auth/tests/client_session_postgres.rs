//! Runs only against the root-owned, loopback disposable controls fixture.
use chrono::{Duration, Utc};
use kabipay_auth::{
    client_sessions::{
        record_client_activity, revoke_client_family, revoke_user_families, rotate_client_session,
        start_client_session,
    },
    jwt::JwtConfig,
    tokens::hash_refresh,
};
use kabipay_common::jwt::decode_client_jwt;
use kabipay_db_entities::tenant::d0005_auth_rbac::user;
use sea_orm::{ConnectionTrait, DbBackend, EntityTrait, Statement};
mod support;
use support::{execute, owned_fixture, scalar};

use uuid::Uuid;

#[tokio::test]
#[ignore = "requires explicit owned local controls fixture manifest"]
async fn client_sessions_postgres_acceptance() {
    let (admin, db, schema) = owned_fixture().await;
    let tenant = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    execute(&db, "INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES($1,$2,'fixture-user','fixture-hash')", vec![user_id.into(), tenant.into()]).await;
    let user = user::Entity::find_by_id(user_id)
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    let jwt = JwtConfig {
        secret: b"disposable-session-fixture-key".to_vec(),
        ops_access_ttl_secs: 60,
        client_access_ttl_secs: 432_000,
        refresh_ttl_secs: 2_592_000,
    };
    let initial = start_client_session(&db, tenant, &user, &jwt)
        .await
        .unwrap();
    let family_created = scalar::<chrono::DateTime<Utc>>(
        &db,
        "SELECT created_at AS value FROM client_session_family",
        vec![],
    )
    .await;
    let boundary = initial.session_expires_at.unwrap();
    let xml = include_str!("../../../../hrms-database/changelog/migrations/0144_client_session_families/client_session_families.xml");
    let rollback = xml
        .split("<![CDATA[")
        .nth(2)
        .unwrap()
        .split("]]>")
        .next()
        .unwrap()
        .replace("${schema}", &schema);
    assert!(
        db.execute_unprepared(&rollback).await.is_err(),
        "populated session history forbids destructive rollback"
    );
    assert!(initial.expires_in <= 3600);
    assert!(decode_client_jwt(&initial.access, &jwt.secret).unwrap().exp <= boundary);
    let (a, b) = tokio::join!(
        rotate_client_session(&db, tenant, &initial.refresh, &jwt),
        rotate_client_session(&db, tenant, &initial.refresh, &jwt)
    );
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(
        a.refresh, b.refresh,
        "parallel callers recover the same replacement"
    );
    assert_eq!(a.session_expires_at, initial.session_expires_at);
    assert_eq!(
        scalar::<chrono::DateTime<Utc>>(
            &db,
            "SELECT created_at AS value FROM client_session_family",
            vec![]
        )
        .await,
        family_created
    );
    assert_eq!(
        scalar::<i64>(
            &db,
            "SELECT count(*) AS value FROM client_session_family",
            vec![]
        )
        .await,
        1
    );
    assert_eq!(
        scalar::<i64>(
            &db,
            "SELECT count(*) AS value FROM client_session_token",
            vec![]
        )
        .await,
        2
    );
    assert_eq!(
        scalar::<String>(
            &db,
            "SELECT token_hash AS value FROM client_session_token WHERE consumed_at IS NULL",
            vec![]
        )
        .await,
        hash_refresh(&a.refresh)
    );
    assert!(rotate_client_session(&db, Uuid::new_v4(), &a.refresh, &jwt)
        .await
        .is_err());

    // Replacement insert failure must roll back consumption, preserving the valid old token.
    db.execute_unprepared("CREATE FUNCTION reject_session_replacement() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture replacement rejection'; END $$; CREATE TRIGGER reject_session_replacement BEFORE INSERT ON client_session_token FOR EACH ROW EXECUTE FUNCTION reject_session_replacement();").await.unwrap();
    assert!(rotate_client_session(&db, tenant, &a.refresh, &jwt)
        .await
        .is_err());
    assert_eq!(
        scalar::<String>(
            &db,
            "SELECT token_hash AS value FROM client_session_token WHERE consumed_at IS NULL",
            vec![]
        )
        .await,
        hash_refresh(&a.refresh)
    );
    assert_eq!(
        scalar::<i64>(
            &db,
            "SELECT count(*) AS value FROM client_session_token",
            vec![]
        )
        .await,
        2
    );
    db.execute_unprepared("DROP TRIGGER reject_session_replacement ON client_session_token; DROP FUNCTION reject_session_replacement();").await.unwrap();
    let after_rollback = rotate_client_session(&db, tenant, &a.refresh, &jwt)
        .await
        .unwrap();
    assert!(
        rotate_client_session(&db, tenant, &initial.refresh, &jwt)
            .await
            .is_err(),
        "older generation cannot recover after a second rotation"
    );
    execute(&db, "UPDATE client_session_token SET created_at=now()-interval '60 seconds',consumed_at=now()-interval '31 seconds' WHERE token_hash=$1", vec![hash_refresh(&a.refresh).into()]).await;
    assert!(
        rotate_client_session(&db, tenant, &a.refresh, &jwt)
            .await
            .is_err(),
        "lost-response retry cannot outlive its bounded window"
    );

    // Changes in current authorization are projected into the next access JWT.
    let role = Uuid::new_v4();
    let permission = Uuid::new_v4();
    execute(
        &db,
        "INSERT INTO role(id,tenant_id,name) VALUES($1,$2,'CURRENT_ROLE')",
        vec![role.into(), tenant.into()],
    )
    .await;
    execute(
        &db,
        "INSERT INTO permission(id,resource,action,module_id) VALUES($1,'dashboard','view',$2)",
        vec![permission.into(), Uuid::new_v4().into()],
    )
    .await;
    execute(
        &db,
        "INSERT INTO role_permission(role_id,permission_id) VALUES($1,$2)",
        vec![role.into(), permission.into()],
    )
    .await;
    execute(
        &db,
        "INSERT INTO user_role(user_id,role_id) VALUES($1,$2)",
        vec![user_id.into(), role.into()],
    )
    .await;
    let authorized = rotate_client_session(&db, tenant, &after_rollback.refresh, &jwt)
        .await
        .unwrap();
    let claims = decode_client_jwt(&authorized.access, &jwt.secret).unwrap();
    assert_eq!(claims.roles, vec!["CURRENT_ROLE"]);
    assert_eq!(claims.permissions, vec!["dashboard:view"]);
    execute(
        &db,
        "UPDATE \"user\" SET is_active=false WHERE id=$1",
        vec![user_id.into()],
    )
    .await;
    assert!(
        rotate_client_session(&db, tenant, &authorized.refresh, &jwt)
            .await
            .is_err()
    );
    execute(
        &db,
        "UPDATE \"user\" SET is_active=true WHERE id=$1",
        vec![user_id.into()],
    )
    .await;
    revoke_client_family(&db, tenant, &initial.refresh)
        .await
        .unwrap();
    assert!(record_client_activity(&db, tenant, &authorized.refresh, &authorized.refresh).await.is_err());
    assert!(
        rotate_client_session(&db, tenant, &authorized.refresh, &jwt)
            .await
            .is_err(),
        "logout with historical token revokes family"
    );

    let racing = start_client_session(&db, tenant, &user, &jwt)
        .await
        .unwrap();
    let (rotated, revoked) = tokio::join!(
        rotate_client_session(&db, tenant, &racing.refresh, &jwt),
        revoke_client_family(&db, tenant, &racing.refresh)
    );
    revoked.unwrap();
    if let Ok(rotated) = rotated {
        assert!(rotate_client_session(&db, tenant, &rotated.refresh, &jwt)
            .await
            .is_err());
    }

    // Adoption preserves the legacy recorded issuance time and applies its one-time cap.
    let legacy = format!("{tenant}.fixture-legacy");
    let issued = Utc::now() - Duration::days(4);
    execute(&db, "INSERT INTO user_session(id,user_id,token_hash,created_at,expires_at) VALUES($1,$2,$3,$4,$5)", vec![Uuid::new_v4().into(), user_id.into(), hash_refresh(&legacy).into(), issued.into(), (Utc::now()+Duration::days(30)).into()]).await;
    let adopted = rotate_client_session(&db, tenant, &legacy, &jwt)
        .await
        .unwrap();
    assert_eq!(
        adopted.session_expires_at.unwrap(),
        (issued + Duration::days(5)).timestamp()
    );
    assert_eq!(
        scalar::<i64>(&db, "SELECT count(*) AS value FROM user_session", vec![]).await,
        0
    );
    revoke_user_families(&db, tenant, user_id).await.unwrap();
    assert!(rotate_client_session(&db, tenant, &adopted.refresh, &jwt)
        .await
        .is_err());
    let expired_legacy = format!("{tenant}.fixture-expired-legacy");
    execute(&db, "INSERT INTO user_session(id,user_id,token_hash,created_at,expires_at) VALUES($1,$2,$3,$4,$5)", vec![Uuid::new_v4().into(), user_id.into(), hash_refresh(&expired_legacy).into(), (Utc::now()-Duration::days(6)).into(), (Utc::now()+Duration::days(30)).into()]).await;
    assert!(rotate_client_session(&db, tenant, &expired_legacy, &jwt)
        .await
        .is_err());

    // Real near-boundary JWT cap and exact/after expiry rejection.
    let close = start_client_session(&db, tenant, &user, &jwt)
        .await
        .unwrap();
    execute(&db, "UPDATE client_session_family SET created_at=now()-interval '5 days'+interval '10 seconds',absolute_expires_at=now()+interval '10 seconds',last_refreshed_at=now(),last_activity_at=now() WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&close.refresh).into()]).await;
    let close = rotate_client_session(&db, tenant, &close.refresh, &jwt)
        .await
        .unwrap();
    assert!(close.expires_in <= 10);
    assert!(
        decode_client_jwt(&close.access, &jwt.secret).unwrap().exp
            <= close.session_expires_at.unwrap()
    );
    execute(&db, "UPDATE client_session_family SET created_at=now()-interval '5 days',absolute_expires_at=now()-interval '1 second',last_refreshed_at=now()-interval '2 seconds',last_activity_at=now()-interval '2 seconds' WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&close.refresh).into()]).await;
    assert!(record_client_activity(&db, tenant, &close.refresh, &close.refresh).await.is_err());
    assert!(rotate_client_session(&db, tenant, &close.refresh, &jwt)
        .await
        .is_err());

    assert!(db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO client_session_policy(tenant_id,absolute_ttl_seconds) VALUES($1,432001)",
            vec![tenant.into()]
        ))
        .await
        .is_err());
    execute(
        &db,
        "INSERT INTO client_session_policy(tenant_id,version,idle_ttl_seconds) VALUES($1,2,120)",
        vec![tenant.into()],
    )
    .await;
    let idle = start_client_session(&db, tenant, &user, &jwt)
        .await
        .unwrap();
    assert!(idle.expires_in <= 120);
    let idle_original = idle.refresh.clone();
    // Automatic rotation must not extend the existing idle boundary.
    execute(&db, "UPDATE client_session_family SET created_at=created_at-interval '60 seconds',absolute_expires_at=absolute_expires_at-interval '60 seconds',last_refreshed_at=now()-interval '60 seconds',last_activity_at=now()-interval '60 seconds' WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&idle.refresh).into()]).await;
    let before = scalar::<chrono::DateTime<Utc>>(&db, "SELECT last_activity_at AS value FROM client_session_family WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&idle.refresh).into()]).await;
    let idle = rotate_client_session(&db, tenant, &idle.refresh, &jwt).await.unwrap();
    assert_eq!(scalar::<chrono::DateTime<Utc>>(&db, "SELECT last_activity_at AS value FROM client_session_family WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&idle.refresh).into()]).await, before, "automatic refresh must not count as activity");
    assert!(record_client_activity(&db, tenant, &idle_original, &idle_original).await.is_err(), "consumed credentials cannot authenticate activity");
    assert!(record_client_activity(&db, Uuid::new_v4(), &idle.refresh, &idle.refresh).await.is_err());
    let other_family = start_client_session(&db, tenant, &user, &jwt).await.unwrap();
    assert!(record_client_activity(&db, tenant, &idle.refresh, &other_family.refresh).await.is_err(), "interaction from another family cannot extend this session");
    let concurrent = start_client_session(&db, tenant, &user, &jwt).await.unwrap();
    let (activity, rotated) = tokio::join!(
        record_client_activity(&db, tenant, &concurrent.refresh, &concurrent.refresh),
        rotate_client_session(&db, tenant, &concurrent.refresh, &jwt)
    );
    let rotated = rotated.unwrap();
    if activity.is_err() {
        record_client_activity(&db, tenant, &rotated.refresh, &concurrent.refresh).await.unwrap();
    }
    let absolute = idle.session_expires_at.unwrap();
    execute(&db, "UPDATE client_session_token SET expires_at=now()+interval '10 seconds' WHERE token_hash=$1", vec![hash_refresh(&idle.refresh).into()]).await;
    record_client_activity(&db, tenant, &idle.refresh, &idle_original).await.unwrap();
    assert!(scalar::<chrono::DateTime<Utc>>(&db, "SELECT last_activity_at AS value FROM client_session_family WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&idle.refresh).into()]).await > before);
    assert_eq!(scalar::<chrono::DateTime<Utc>>(&db, "SELECT absolute_expires_at AS value FROM client_session_family WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&idle.refresh).into()]).await.timestamp(), absolute);
    assert_eq!(scalar::<chrono::DateTime<Utc>>(&db, "SELECT expires_at AS value FROM client_session_token WHERE token_hash=$1", vec![hash_refresh(&idle.refresh).into()]).await.timestamp(), absolute);
    execute(&db, "UPDATE client_session_family SET created_at=created_at-interval '180 seconds',absolute_expires_at=absolute_expires_at-interval '180 seconds',last_refreshed_at=now()-interval '121 seconds',last_activity_at=now()-interval '121 seconds' WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&idle.refresh).into()]).await;
    assert!(record_client_activity(&db, tenant, &idle.refresh, &idle.refresh).await.is_err(), "expired idle session cannot be revived");
    assert!(rotate_client_session(&db, tenant, &idle.refresh, &jwt)
        .await
        .is_err());
    db.close().await.unwrap();
    admin.close().await.unwrap();
    eprintln!("client session PostgreSQL acceptance retained schema: {schema}");
}
