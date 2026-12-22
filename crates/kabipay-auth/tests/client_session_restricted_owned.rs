//! Explicitly guarded synthetic Auth fixture; creates and retains a restricted NOLOGIN role.
mod support;

use kabipay_auth::{
    client_sessions::{record_client_activity, revoke_client_family, rotate_client_session, start_client_session},
    jwt::JwtConfig,
    tokens::hash_refresh,
};
use kabipay_db_entities::tenant::d0005_auth_rbac::user;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DbBackend, EntityTrait, Statement};
use support::{execute, owned_fixture};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires reviewed owned local Auth role fixture"]
async fn restricted_auth_session_activity_and_audit_denials() {
    let (admin, owner, schema) = owned_fixture().await;
    let tenant = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    execute(&owner, "INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES($1,$2,'restricted-session','fixture')", vec![user_id.into(), tenant.into()]).await;
    execute(&owner, "INSERT INTO client_session_policy(tenant_id,version,idle_ttl_seconds) VALUES($1,2,120)", vec![tenant.into()]).await;
    execute(&owner, "INSERT INTO client_session_policy_revision(id,tenant_id,version,actor_user_id,request_id,reason,before_policy,after_policy) VALUES($1,$2,2,$3,$4,'fixture','{}','{}')", vec![Uuid::new_v4().into(), tenant.into(), user_id.into(), Uuid::new_v4().into()]).await;
    let account = user::Entity::find_by_id(user_id).one(&owner).await.unwrap().unwrap();
    let role = format!("auth_fixture_{}", Uuid::new_v4().simple());
    eprintln!("restricted Auth fixture planned schema={schema} role={role}");
    // Baseline read and row-lock privileges are separate from the session grant template.
    let grants = format!(r#"
CREATE ROLE "{role}" NOLOGIN NOINHERIT NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
GRANT "{role}" TO controls_fixture;
GRANT USAGE ON SCHEMA "{schema}" TO "{role}";
GRANT SELECT ON "{schema}"."user", "{schema}".employee, "{schema}".user_role, "{schema}".role, "{schema}".role_permission, "{schema}".permission, "{schema}".permission_scope, "{schema}".user_session TO "{role}";
GRANT UPDATE(id) ON "{schema}"."user" TO "{role}";
GRANT SELECT ON "{schema}".client_session_policy, "{schema}".client_session_policy_revision, "{schema}".client_session_family, "{schema}".client_session_token TO "{role}";
GRANT INSERT(tenant_id,version,absolute_ttl_seconds,idle_ttl_seconds,access_ttl_seconds),UPDATE(version,absolute_ttl_seconds,idle_ttl_seconds,access_ttl_seconds,updated_at) ON "{schema}".client_session_policy TO "{role}";
GRANT INSERT(id,tenant_id,version,actor_user_id,request_id,reason,before_policy,after_policy) ON "{schema}".client_session_policy_revision TO "{role}";
GRANT INSERT(id,tenant_id,user_id,created_at,absolute_expires_at,last_refreshed_at,last_activity_at,idle_ttl_seconds,access_ttl_seconds,policy_version),UPDATE(last_refreshed_at,last_activity_at,revoked_at) ON "{schema}".client_session_family TO "{role}";
GRANT INSERT(id,family_id,token_hash,created_at,expires_at),UPDATE(consumed_at,replacement_token_id,expires_at) ON "{schema}".client_session_token TO "{role}";
GRANT UPDATE(id) ON "{schema}".employee TO "{role}";
"#);
    admin.execute_unprepared(&grants).await.unwrap();
    let bytes = std::fs::read(std::env::var("KABIPAY_CLIENT_SESSION_FIXTURE_MANIFEST").unwrap()).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes)).unwrap();
    assert_eq!(manifest["kind"], "owned-local-controls-fixture-v1");
    assert_eq!(manifest["host"], "127.0.0.1");
    assert_eq!(manifest["user"], "controls_fixture");
    assert_eq!(manifest["port"], 52735);
    let database = manifest["databases"]["auth"].as_str().unwrap();
    assert!(database.starts_with("hrms_controls_auth_") && database.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let port = manifest["port"].as_u64().unwrap();
    let mut options = ConnectOptions::new(format!("postgres://controls_fixture@127.0.0.1:{port}/{database}"));
    options.max_connections(1).set_schema_search_path(schema.clone()).sqlx_logging(false);
    let restricted = Database::connect(options).await.unwrap();
    restricted.execute_unprepared(&format!("SET ROLE \"{role}\"")).await.unwrap();
    let identity = restricted.query_one(Statement::from_string(DbBackend::Postgres, "SELECT current_user AS current_role,current_database() AS database,current_schema() AS schema,host(inet_server_addr()) AS host,inet_server_port()::bigint AS port".to_owned())).await.unwrap().unwrap();
    assert_eq!(identity.try_get::<String>("", "current_role").unwrap(), role);
    assert_eq!(identity.try_get::<String>("", "database").unwrap(), database);
    assert_eq!(identity.try_get::<String>("", "schema").unwrap(), schema);
    assert_eq!(identity.try_get::<String>("", "host").unwrap(), "127.0.0.1");
    assert_eq!(identity.try_get::<i64>("", "port").unwrap(), 52735);
    let profile = admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT NOT rolcanlogin AND NOT rolinherit AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AS restricted FROM pg_roles WHERE rolname=$1", vec![role.clone().into()])).await.unwrap().unwrap();
    assert!(profile.try_get::<bool>("", "restricted").unwrap());
    let ownership = admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT NOT EXISTS(SELECT 1 FROM pg_namespace n JOIN pg_roles r ON r.oid=n.nspowner WHERE n.nspname=$1 AND r.rolname=$2) AND NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace JOIN pg_roles r ON r.oid=c.relowner WHERE n.nspname=$1 AND r.rolname=$2) AS no_ownership", vec![schema.clone().into(),role.clone().into()])).await.unwrap().unwrap();
    assert!(ownership.try_get::<bool>("", "no_ownership").unwrap());
    let audit_rights = restricted.query_one(Statement::from_string(DbBackend::Postgres, "SELECT has_table_privilege(current_user,'client_session_policy_revision','UPDATE') AS can_update,has_table_privilege(current_user,'client_session_policy_revision','DELETE') AS can_delete,has_table_privilege(current_user,'client_session_family','DELETE') AS family_delete,has_table_privilege(current_user,'client_session_token','DELETE') AS token_delete".to_owned())).await.unwrap().unwrap();
    assert!(!audit_rights.try_get::<bool>("", "can_update").unwrap());
    assert!(!audit_rights.try_get::<bool>("", "can_delete").unwrap());
    assert!(!audit_rights.try_get::<bool>("", "family_delete").unwrap());
    assert!(!audit_rights.try_get::<bool>("", "token_delete").unwrap());
    let jwt = JwtConfig { secret: b"restricted-fixture-key".to_vec(), ops_access_ttl_secs: 60, client_access_ttl_secs: 60, refresh_ttl_secs: 120 };
    let first = start_client_session(&restricted, tenant, &account, &jwt).await.unwrap();
    let next = rotate_client_session(&restricted, tenant, &first.refresh, &jwt).await.unwrap();
    assert!(record_client_activity(&restricted, Uuid::new_v4(), &next.refresh, &first.refresh).await.is_err());
    let other = start_client_session(&restricted, tenant, &account, &jwt).await.unwrap();
    assert!(record_client_activity(&restricted, tenant, &next.refresh, &other.refresh).await.is_err());
    execute(&owner, "UPDATE client_session_token SET expires_at=now()+interval '10 seconds' WHERE token_hash=$1", vec![hash_refresh(&next.refresh).into()]).await;
    record_client_activity(&restricted, tenant, &next.refresh, &first.refresh).await.unwrap();
    assert!(restricted.execute_unprepared("UPDATE client_session_policy_revision SET reason='forbidden'").await.is_err());
    assert!(restricted.execute_unprepared("DELETE FROM client_session_policy_revision").await.is_err());
    revoke_client_family(&restricted, tenant, &next.refresh).await.unwrap();
    assert!(record_client_activity(&restricted, tenant, &next.refresh, &next.refresh).await.is_err());
    let expired = start_client_session(&restricted, tenant, &account, &jwt).await.unwrap();
    execute(&owner, "UPDATE client_session_family SET created_at=created_at-interval '180 seconds',absolute_expires_at=absolute_expires_at-interval '180 seconds',last_refreshed_at=now()-interval '121 seconds',last_activity_at=now()-interval '121 seconds' WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&expired.refresh).into()]).await;
    assert!(record_client_activity(&restricted, tenant, &expired.refresh, &expired.refresh).await.is_err());
    assert!(rotate_client_session(&restricted, tenant, &expired.refresh, &jwt).await.is_err());
    let absolute = start_client_session(&restricted, tenant, &account, &jwt).await.unwrap();
    execute(&owner, "UPDATE client_session_family SET created_at=now()-interval '5 days',absolute_expires_at=now()-interval '1 second',last_refreshed_at=now()-interval '2 seconds',last_activity_at=now()-interval '2 seconds' WHERE id=(SELECT family_id FROM client_session_token WHERE token_hash=$1)", vec![hash_refresh(&absolute.refresh).into()]).await;
    assert!(record_client_activity(&restricted, tenant, &absolute.refresh, &absolute.refresh).await.is_err());
    assert!(rotate_client_session(&restricted, tenant, &absolute.refresh, &jwt).await.is_err());
    restricted.close().await.unwrap();
    owner.close().await.unwrap();
    admin.close().await.unwrap();
    eprintln!("restricted Auth fixture retained schema={schema} role={role}");
}
