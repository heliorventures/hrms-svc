//! Salary batch read authorization must be checked before touching the database.
use super::*;

async fn actor(tenant: Uuid, permission: BankPermission) -> BankActor {
    let context = crate::metadata_test_support::payroll_metadata(tenant).await;
    let mut claims = crate::metadata_test_support::claims(tenant);
    let wire = permission.wire().to_owned();
    claims.permissions = vec![wire.clone()];
    claims.permission_scopes.clear();
    claims.permission_scopes.insert(wire, "ALL".into());
    BankActor::new(&claims, tenant, permission, &context).unwrap()
}

#[tokio::test]
async fn bank_rejection_requires_document_reference() {
    let tenant = Uuid::new_v4();
    let actor = actor(tenant, BankPermission::Reconcile).await;
    for outcome in ["REJECTED", "CANCELLED"] {
        for evidence in [
            serde_json::json!({"documentReference": "  "}),
            serde_json::json!({"other": "unrelated"}),
            serde_json::json!({"documentReference": 42}),
            serde_json::json!({"documentReference": "valid\ninvalid"}),
            serde_json::json!({"documentReference": "x".repeat(501)}),
        ] {
            let input = super::super::bank_types::ReconcileBatch {
                request_id: Uuid::new_v4(),
                batch_id: Uuid::new_v4(),
                item_id: Uuid::new_v4(),
                outcome: outcome.into(),
                amount: None,
                external_reference: None,
                account_reference: None,
                reason: "Verified bank rejection".into(),
                evidence,
            };
            let error = super::super::bank_batch_finish::reconcile(
                &DatabaseConnection::Disconnected,
                &actor,
                input,
            )
            .await
            .unwrap_err();
            assert!(matches!(error, KabiPayError::Validation(_)), "{error:?}");
        }
    }
}

#[tokio::test]
async fn salary_batch_list_requires_salary_bank_read_authority() {
    let tenant = Uuid::new_v4();
    for permission in [BankPermission::FnfCash, BankPermission::Configure] {
        let actor = actor(tenant, permission).await;
        let error = list(&DatabaseConnection::Disconnected, &actor, 11, 2026, None)
            .await
            .unwrap_err();
        assert!(
            matches!(error, KabiPayError::Forbidden(_)),
            "{permission:?}: {error:?}"
        );
    }
    for permission in [
        BankPermission::Prepare,
        BankPermission::Export,
        BankPermission::Reconcile,
    ] {
        let actor = actor(tenant, permission).await;
        let error = list(&DatabaseConnection::Disconnected, &actor, 11, 2026, None)
            .await
            .unwrap_err();
        assert!(
            matches!(error, KabiPayError::Database(_)),
            "{permission:?}: {error:?}"
        );
    }
}

#[tokio::test]
async fn salary_batch_detail_requires_salary_bank_read_authority() {
    let tenant = Uuid::new_v4();
    for permission in [BankPermission::FnfCash, BankPermission::Configure] {
        let actor = actor(tenant, permission).await;
        let error = read(&DatabaseConnection::Disconnected, &actor, Uuid::new_v4())
            .await
            .unwrap_err();
        assert!(
            matches!(error, KabiPayError::Forbidden(_)),
            "{permission:?}: {error:?}"
        );
    }
    for permission in [
        BankPermission::Prepare,
        BankPermission::Export,
        BankPermission::Reconcile,
    ] {
        let actor = actor(tenant, permission).await;
        let error = read(&DatabaseConnection::Disconnected, &actor, Uuid::new_v4())
            .await
            .unwrap_err();
        assert!(
            matches!(error, KabiPayError::Database(_)),
            "{permission:?}: {error:?}"
        );
    }
}
