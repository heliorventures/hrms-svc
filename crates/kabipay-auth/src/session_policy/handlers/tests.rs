use super::*;
use kabipay_common::db::{BoundTenantDatabase, TenantDbCache, TenantDbConfig};

#[tokio::test]
async fn session_policy_rejects_foreign_company_before_database_lookup() {
    let secret = b"synthetic-session-policy-auth-test";
    let state = AppState {
        ops_db: DatabaseConnection::Disconnected,
        tenant_cache: TenantDbCache::with_binding(
            BoundTenantDatabase::from_values(
                Some(&Uuid::from_u128(1).to_string()),
                Some("postgres://fixture@127.0.0.1:1/fixture"),
                Some("tenant_fixture"),
            )
            .unwrap()
            .unwrap(),
        ),
        tenant_fallback: TenantDbConfig {
            db_host: "unused".into(),
            db_port: 1,
            db_name: "unused".into(),
            db_user: "unused".into(),
            db_password: "unused".into(),
            schema_name: "unused".into(),
        },
        jwt: crate::jwt::JwtConfig {
            secret: secret.to_vec(),
            ops_access_ttl_secs: 60,
            client_access_ttl_secs: 60,
            refresh_ttl_secs: 60,
        },
    };
    let claims = serde_json::from_value(serde_json::json!({"sub":Uuid::from_u128(3),"tenant_id":Uuid::from_u128(2),"iss":"kabipay-client","iat":chrono::Utc::now().timestamp(),"exp":chrono::Utc::now().timestamp()+60})).unwrap();
    let token = kabipay_common::jwt::encode_client_jwt(&claims, secret).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    assert!(matches!(
        get(State(state), headers).await,
        Err(KabiPayError::Forbidden(_))
    ));
}
