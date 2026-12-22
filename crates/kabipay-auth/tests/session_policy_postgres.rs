//! Actual policy service against the explicitly guarded owned local Auth fixture.
use kabipay_auth::{
    client_sessions::start_client_session,
    jwt::JwtConfig,
    session_policy::{read_policy, update_policy, PolicyUpdate},
};
use kabipay_common::KabiPayError;
use kabipay_db_entities::tenant::d0005_auth_rbac::user;
use sea_orm::{ConnectionTrait, DatabaseConnection, EntityTrait};
use uuid::Uuid;
mod support;
use support::{execute, owned_fixture, scalar};

async fn actor(db: &DatabaseConnection, tenant: Uuid) -> (Uuid, Uuid) {
    let actor = Uuid::new_v4();
    let role = Uuid::new_v4();
    execute(db,"INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES($1,$2,'policy-admin','fixture-hash')",vec![actor.into(),tenant.into()]).await;
    execute(
        db,
        "INSERT INTO role(id,tenant_id,name) VALUES($1,$2,'Session policy operator')",
        vec![role.into(), tenant.into()],
    )
    .await;
    execute(
        db,
        "INSERT INTO user_role(user_id,role_id) VALUES($1,$2)",
        vec![actor.into(), role.into()],
    )
    .await;
    execute(db,"INSERT INTO role_permission(role_id,permission_id) SELECT $1,id FROM permission WHERE resource='session_policy' AND action='configure'",vec![role.into()]).await;
    execute(db,"INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES($1,$2,$3,'session_policy','configure','ALL')",vec![Uuid::new_v4().into(),tenant.into(),role.into()]).await;
    (actor, role)
}

fn change(version: i64) -> PolicyUpdate {
    PolicyUpdate {
        expected_version: version,
        request_id: Uuid::new_v4(),
        reason: "Reviewed company security policy".into(),
        absolute_ttl_seconds: 86_400,
        idle_ttl_seconds: Some(3600),
        access_ttl_seconds: 300,
    }
}

#[tokio::test]
#[ignore = "requires explicit owned local controls fixture manifest"]
async fn session_policy_postgres_acceptance() {
    let (admin, db, schema) = owned_fixture().await;
    let tenant = Uuid::new_v4();
    let (user_id, role) = actor(&db, tenant).await;
    let original = read_policy(&db, tenant, user_id).await.unwrap();
    assert_eq!(original.source, "DEFAULT");
    assert_eq!(original.policy.version, 1);
    assert_eq!(original.policy.absolute_ttl_seconds, 432_000);
    assert!(original.revisions.is_empty());
    assert!(read_policy(&db, Uuid::new_v4(), user_id).await.is_err());

    execute(
        &db,
        "UPDATE permission_scope SET scope_type='SELF' WHERE role_id=$1",
        vec![role.into()],
    )
    .await;
    assert!(matches!(
        read_policy(&db, tenant, user_id).await,
        Err(KabiPayError::Forbidden(_))
    ));
    assert!(matches!(
        update_policy(&db, tenant, user_id, change(1)).await,
        Err(KabiPayError::Forbidden(_))
    ));
    execute(
        &db,
        "UPDATE permission_scope SET scope_type='ALL' WHERE role_id=$1",
        vec![role.into()],
    )
    .await;
    for column in [
        "is_active=false",
        "is_deleted=true",
        "must_change_password=true",
    ] {
        db.execute_unprepared(&format!(
            "UPDATE \"user\" SET {column} WHERE id='{user_id}'"
        ))
        .await
        .unwrap();
        assert!(matches!(
            read_policy(&db, tenant, user_id).await,
            Err(KabiPayError::Unauthorised)
        ));
        execute(&db,"UPDATE \"user\" SET is_active=true,is_deleted=false,must_change_password=false WHERE id=$1",vec![user_id.into()]).await;
    }
    execute(
        &db,
        "INSERT INTO employee(id,tenant_id,user_id,status) VALUES($1,$2,$3,'TERMINATED')",
        vec![Uuid::new_v4().into(), tenant.into(), user_id.into()],
    )
    .await;
    assert!(matches!(
        read_policy(&db, tenant, user_id).await,
        Err(KabiPayError::Unauthorised)
    ));
    execute(
        &db,
        "UPDATE employee SET status='ACTIVE' WHERE user_id=$1",
        vec![user_id.into()],
    )
    .await;

    let account = user::Entity::find_by_id(user_id)
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    let jwt = JwtConfig {
        secret: b"policy-fixture-key".to_vec(),
        ops_access_ttl_secs: 60,
        client_access_ttl_secs: 3600,
        refresh_ttl_secs: 60,
    };
    start_client_session(&db, tenant, &account, &jwt)
        .await
        .unwrap();
    let old_expiry: chrono::DateTime<chrono::Utc> = scalar(
        &db,
        "SELECT absolute_expires_at AS value FROM client_session_family WHERE tenant_id=$1",
        vec![tenant.into()],
    )
    .await;
    let request = change(1);
    let saved = update_policy(&db, tenant, user_id, request.clone())
        .await
        .unwrap();
    assert_eq!(saved.source, "TENANT");
    assert_eq!(saved.policy.version, 2);
    assert_eq!(saved.revisions.len(), 1);
    assert_eq!(saved.revisions[0].actor_user_id, user_id);
    assert_eq!(saved.revisions[0].request_id, request.request_id);
    assert_eq!(saved.revisions[0].before_policy, original.policy);
    assert_eq!(saved.revisions[0].after_policy, saved.policy);
    assert_eq!(saved.revisions[0].reason, request.reason);
    assert_eq!(
        update_policy(&db, tenant, user_id, request.clone())
            .await
            .unwrap()
            .policy
            .version,
        2
    );
    let mut changed_request = request.clone();
    changed_request.reason = "Different payload".into();
    assert!(matches!(
        update_policy(&db, tenant, user_id, changed_request).await,
        Err(KabiPayError::ConflictRule {
            code: "CLIENT_SESSION_POLICY_REQUEST_CONFLICT",
            ..
        })
    ));
    assert!(matches!(
        update_policy(&db, tenant, user_id, change(1)).await,
        Err(KabiPayError::ConflictRule {
            code: "CLIENT_SESSION_POLICY_VERSION_CONFLICT",
            ..
        })
    ));
    let (other, _) = actor(&db, tenant).await;
    assert!(matches!(
        update_policy(&db, tenant, other, request.clone()).await,
        Err(KabiPayError::ConflictRule {
            code: "CLIENT_SESSION_POLICY_REQUEST_CONFLICT",
            ..
        })
    ));

    // A shared company administration lock makes competing expected-version writes serial.
    let (first, second) = tokio::join!(
        update_policy(&db, tenant, user_id, change(2)),
        update_policy(&db, tenant, user_id, change(2))
    );
    assert_ne!(first.is_ok(), second.is_ok());
    assert!(matches!(
        first.err().or(second.err()).unwrap(),
        KabiPayError::ConflictRule {
            code: "CLIENT_SESSION_POLICY_VERSION_CONFLICT",
            ..
        }
    ));
    let replay = update_policy(&db, tenant, user_id, request.clone())
        .await
        .unwrap();
    assert_eq!(replay.policy.version, 3);
    assert_eq!(replay.accepted_revision.unwrap().version, 2);
    assert_eq!(
        scalar::<i64>(
            &db,
            "SELECT count(*) AS value FROM client_session_policy_revision WHERE tenant_id=$1",
            vec![tenant.into()]
        )
        .await,
        2
    );

    // History cannot be changed even by the disposable table owner.
    assert!(db
        .execute_unprepared("UPDATE client_session_policy_revision SET reason='rewrite'")
        .await
        .is_err());
    assert!(db
        .execute_unprepared("DELETE FROM client_session_policy_revision")
        .await
        .is_err());
    // Failure between policy write and immutable audit insert rolls the policy back.
    db.execute_unprepared("CREATE FUNCTION reject_fixture_policy_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'forced audit insertion failure'; END $$; CREATE TRIGGER reject_fixture_policy_audit BEFORE INSERT ON client_session_policy_revision FOR EACH ROW EXECUTE FUNCTION reject_fixture_policy_audit()").await.unwrap();
    assert!(update_policy(&db, tenant, user_id, change(3))
        .await
        .is_err());
    assert_eq!(
        read_policy(&db, tenant, user_id)
            .await
            .unwrap()
            .policy
            .version,
        3
    );
    db.execute_unprepared("DROP TRIGGER reject_fixture_policy_audit ON client_session_policy_revision; DROP FUNCTION reject_fixture_policy_audit()").await.unwrap();

    // Authorization is reloaded even for a previously successful request ID.
    execute(
        &db,
        "DELETE FROM role_permission WHERE role_id=$1",
        vec![role.into()],
    )
    .await;
    assert!(matches!(
        update_policy(&db, tenant, user_id, request).await,
        Err(KabiPayError::Forbidden(_))
    ));
    let foreign_tenant = Uuid::new_v4();
    let (foreign_actor, _) = actor(&db, foreign_tenant).await;
    assert!(read_policy(&db, foreign_tenant, foreign_actor)
        .await
        .unwrap()
        .revisions
        .is_empty());

    start_client_session(&db, tenant, &account, &jwt)
        .await
        .unwrap();
    assert_eq!(scalar::<i64>(&db,"SELECT count(*) AS value FROM client_session_family WHERE tenant_id=$1 AND policy_version=1 AND absolute_expires_at=$2",vec![tenant.into(),old_expiry.into()]).await,1);
    assert_eq!(scalar::<i64>(&db,"SELECT count(*) AS value FROM client_session_family WHERE tenant_id=$1 AND policy_version=3 AND idle_ttl_seconds=3600 AND access_ttl_seconds=300 AND absolute_expires_at=created_at+interval '1 day'",vec![tenant.into()]).await,1);
    db.close().await.unwrap();
    admin
        .execute_unprepared(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .await
        .unwrap();
    admin.close().await.unwrap();
}
