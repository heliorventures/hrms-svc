use async_graphql::{EmptySubscription, Schema};

#[tokio::test]
async fn salary_correction_requires_authentication_before_input_or_database_access() {
    let schema = Schema::build(
        crate::resolvers::QueryRoot::default(),
        crate::resolvers::MutationRoot::default(),
        EmptySubscription,
    )
    .finish();
    let response = schema
        .execute("mutation { correctSalaryPrepayment(input: {}) }")
        .await;
    assert_eq!(response.errors.len(), 1, "{response:?}");
    assert_eq!(
        response.errors[0]
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.get("code")),
        Some(&async_graphql::Value::from("UNAUTHENTICATED")),
        "{response:?}"
    );
}

#[tokio::test]
async fn fnf_cash_return_requires_authentication_before_database_access() {
    let schema = Schema::build(
        crate::resolvers::QueryRoot::default(),
        crate::resolvers::MutationRoot::default(),
        EmptySubscription,
    )
    .finish();
    let response = schema
        .execute(async_graphql::Request::new(
            "mutation($input: JSON!) { returnFnfCashSettlement(input: $input) }",
        ).variables(async_graphql::Variables::from_json(serde_json::json!({
            "input": {
                "requestId": "00000000-0000-4000-8000-000000000001",
                "fnfId": "00000000-0000-4000-8000-000000000002",
                "employeeId": "00000000-0000-4000-8000-000000000003",
                "liabilityId": "00000000-0000-4000-8000-000000000004",
                "settlementId": "00000000-0000-4000-8000-000000000005",
                "sourceVersion": "fixture-source", "revision": 1,
                "fingerprint": "a".repeat(64), "amount": "1.00",
                "valueDate": "2026-12-17", "externalReference": "observed-return",
                "reason": "verified returned funds", "evidence": "verified-return-evidence"
            }
        }))))
        .await;
    assert_eq!(response.errors.len(), 1, "{response:?}");
    assert_eq!(
        response.errors[0]
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.get("code")),
        Some(&async_graphql::Value::from("UNAUTHENTICATED")),
        "{response:?}"
    );
}
