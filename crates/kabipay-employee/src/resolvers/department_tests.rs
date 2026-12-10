use std::collections::HashMap;

use async_graphql::{EmptySubscription, Schema};
use kabipay_common::{
    context::{ClientClaims, CLIENT_JWT_ISSUER},
    subgraph::TenantId,
};
use uuid::Uuid;

use super::{MutationRoot, QueryRoot};

fn claims(permission: &str, scope: Option<&str>) -> ClientClaims {
    ClientClaims {
        sub: Uuid::new_v4(),
        iss: CLIENT_JWT_ISSUER.into(),
        exp: 0,
        iat: 0,
        tenant_id: Uuid::new_v4(),
        email: String::new(),
        employee_id: None,
        must_change_password: false,
        roles: vec!["ADMIN".into()],
        permissions: vec![permission.into()],
        permission_scopes: scope
            .map(|scope| HashMap::from([(permission.into(), scope.into())]))
            .unwrap_or_default(),
        resource_scopes: HashMap::from([("employee".into(), "ALL".into())]),
    }
}

const LIST: &str = "{ companyDepartments { nodes { id } pageInfo { totalCount } } }";
const CREATE: &str = "mutation { createDepartment(input: {name: \"HR\", code: \"HR\"}) { id } }";

#[tokio::test]
async fn department_employee_reference_search_requires_authentication() {
    let schema = Schema::build(QueryRoot, MutationRoot, EmptySubscription).finish();
    let response = schema.execute("{ employeeDepartmentReferences(page: {page: 1, perPage: 25}, search: \"HR\") { nodes { id } pageInfo { totalCount } } }").await;
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].extensions.as_ref().and_then(|e| e.get("code")), Some(&async_graphql::Value::from("UNAUTHENTICATED")));
}

#[tokio::test]
async fn department_management_rejects_unrelated_and_non_all_scoped_permissions_before_db() {
    for (permission, scope) in [
        ("employee:read", Some("ALL")),
        ("role:manage", Some("ALL")),
        ("employee:write", Some("SELF")),
        ("employee:write", Some("TEAM")),
        ("employee:manage", Some("DEPARTMENT")),
        ("employee:manage", None),
    ] {
        for operation in [LIST, CREATE] {
            let claims = claims(permission, scope);
            let schema = Schema::build(QueryRoot, MutationRoot, EmptySubscription)
                .data(TenantId(claims.tenant_id))
                .data(claims)
                .finish();
            let response = schema.execute(operation).await;
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert_eq!(
                response.errors[0].extensions.as_ref().unwrap().get("code"),
                Some(&async_graphql::Value::from("FORBIDDEN"))
            );
        }
    }
}

#[tokio::test]
async fn department_management_fails_closed_without_entitlement_snapshot() {
    for permission in ["employee:write", "employee:manage"] {
        for operation in [LIST, CREATE] {
            let claims = claims(permission, Some("ALL"));
            let schema = Schema::build(QueryRoot, MutationRoot, EmptySubscription)
                .data(TenantId(claims.tenant_id))
                .data(claims)
                .finish();
            let response = schema.execute(operation).await;
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert_eq!(response.errors[0].message, "internal server error");
        }
    }
}

#[tokio::test]
async fn department_management_rejects_unauthenticated_calls() {
    let schema = Schema::build(QueryRoot, MutationRoot, EmptySubscription).finish();
    for operation in [LIST, CREATE] {
        let response = schema.execute(operation).await;
        assert_eq!(response.errors.len(), 1);
        assert_eq!(
            response.errors[0].extensions.as_ref().unwrap().get("code"),
            Some(&async_graphql::Value::from("UNAUTHENTICATED"))
        );
    }
}
