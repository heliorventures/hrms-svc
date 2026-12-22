//! Actual bank commands against separately provisioned full Liquibase tables.
#[path = "bank_owned_fixture.rs"]
mod owned;
use crate::services::{
    bank_authority::{BankActor, BankPermission},
    bank_batch_finish, bank_batch_prepare, bank_batch_read, bank_templates,
    bank_types::{PrepareBatch, ReconcileBatch, SaveTemplate},
};
use kabipay_payables::{Action, GeneratedKind, PayableAuthority};
use sea_orm::TransactionTrait;
use serde_json::{json, Value};
use uuid::Uuid;

fn id(value: &Value) -> Uuid {
    Uuid::parse_str(value.as_str().unwrap()).unwrap()
}
fn template() -> SaveTemplate {
    serde_json::from_value(json!({"requestId":Uuid::new_v4(),"templateId":null,"expectedRevision":0,"name":"Reviewed salary CSV","enabled":true,
        "definition":{"columns":[{"field":"beneficiaryName","heading":"Beneficiary"},{"field":"accountNumber","heading":"Account"},{"field":"ifsc","heading":"IFSC"},{"field":"amount","heading":"Amount"},{"field":"reference","heading":"Reference"}],"delimiter":",","header":true,"bom":false,"debitAccount":""},"reason":"Synthetic reviewed bank mapping"})).unwrap()
}
fn outcome(batch: Uuid, item: Uuid, kind: &str, amount: Option<&str>) -> ReconcileBatch {
    ReconcileBatch {
        request_id: Uuid::new_v4(),
        batch_id: batch,
        item_id: item,
        outcome: kind.into(),
        amount: amount.map(str::to_owned),
        external_reference: amount.map(|_| format!("TXN-{}", Uuid::new_v4())),
        account_reference: amount.map(|_| "Synthetic paying account".into()),
        reason: "Verified synthetic bank outcome".into(),
        evidence: json!({"statementReference":"Synthetic bank reconciliation evidence"}),
    }
}

#[tokio::test]
#[ignore = "explicit owned full-chain bank fixture only"]
async fn frozen_bank_commands_preserve_outstanding_cash_and_live_authority() {
    let f = owned::Fixture::load().await;
    assert_eq!(
        f.scalar("SELECT count(*)::text AS value FROM bank_payment_batch")
            .await,
        "0"
    );
    let prepare = f.actor(BankPermission::Prepare);
    let export = f.actor(BankPermission::Export);
    let reconcile = f.actor(BankPermission::Reconcile);
    let configure = f.actor(BankPermission::Configure);
    f.sql(&format!(
        "UPDATE \"user\" SET is_active=false WHERE id='{}'",
        f.user
    ))
    .await;
    assert!(bank_templates::list(&f.db, &configure).await.is_err());
    f.sql(&format!(
        "UPDATE \"user\" SET is_active=true WHERE id='{}'",
        f.user
    ))
    .await;
    let mut missing = f.claims.clone();
    missing.permissions.clear();
    missing.permission_scopes.clear();
    missing.roles = vec!["ADMIN".into()];
    assert!(BankActor::new(&missing, f.tenant, BankPermission::Prepare, &f.entitlements).is_err());
    missing = f.claims.clone();
    missing.tenant_id = Uuid::new_v4();
    assert!(BankActor::new(&missing, f.tenant, BankPermission::Prepare, &f.entitlements).is_err());
    assert!(bank_batch_read::list(&f.db, &configure, 12, 2026, None)
        .await
        .is_err());
    let original = template();
    let saved = bank_templates::save(&f.db, &configure, original.clone())
        .await
        .unwrap();
    let mut update = original.clone();
    update.request_id = Uuid::new_v4();
    update.template_id = Some(saved.template.id);
    update.expected_revision = 1;
    update.name = "Updated mapping label".into();
    bank_templates::save(&f.db, &configure, update)
        .await
        .unwrap();
    let replay = bank_templates::save(&f.db, &configure, original)
        .await
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.accepted_revision, 1);
    assert_eq!(replay.template.revision, 2);
    let authority = PayableAuthority::local(&f.claims, f.tenant, Action::PayrollGenerate).unwrap();
    let tx = f.db.begin().await.unwrap();
    let liability = kabipay_payables::create_generated(
        &tx,
        &authority,
        GeneratedKind::Payroll,
        f.slip,
        f.employee,
        10000,
        json!({"reviewedFixture":"real payroll record"}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let selection = f.selection().await;
    assert_eq!(selection.liability_id, liability.id);
    let input = PrepareBatch {
        request_id: Uuid::new_v4(),
        template_id: saved.template.id,
        template_revision: 2,
        month: 12,
        year: 2026,
        value_date: "2026-12-17".parse().unwrap(),
        selections: vec![selection.clone()],
        reason: "Reviewed salary and beneficiary details".into(),
    };
    let mut stale = input.clone();
    stale.selections[0].bank_updated_at -= chrono::Duration::seconds(1);
    assert!(bank_batch_prepare::prepare(&f.db, &prepare, stale)
        .await
        .is_err());
    assert!(bank_batch_prepare::prepare(&f.db, &export, input.clone())
        .await
        .is_err());
    let mut competing = input.clone();
    competing.request_id = Uuid::new_v4();
    let (first, second) = tokio::join!(
        bank_batch_prepare::prepare(&f.db, &prepare, input.clone()),
        bank_batch_prepare::prepare(&f.db, &prepare, competing.clone())
    );
    assert_ne!(first.is_ok(), second.is_ok());
    let (batch, accepted) = if let Ok(batch) = first {
        (batch, input)
    } else {
        (second.unwrap(), competing)
    };
    let batch_id = id(&batch["id"]);
    let item_id = id(&batch["items"][0]["id"]);
    assert_eq!(
        bank_batch_prepare::prepare(&f.db, &prepare, accepted)
            .await
            .unwrap()["id"],
        batch["id"]
    );
    f.sql(&format!(
        "UPDATE employee_bank SET account_number='999999999999' WHERE id='{}'",
        f.bank
    ))
    .await;
    let file = bank_batch_finish::export(&f.db, &export, batch_id, Uuid::new_v4())
        .await
        .unwrap();
    assert!(file["content"].as_str().unwrap().contains("001234567890"));
    assert!(!file["content"].as_str().unwrap().contains("999999999999"));
    assert!(file["content"].as_str().unwrap().contains("100.00"));
    let unknown = outcome(batch_id, item_id, "UNKNOWN", None);
    bank_batch_finish::reconcile(&f.db, &reconcile, unknown.clone())
        .await
        .unwrap();
    assert!(bank_batch_finish::reconcile(&f.db, &reconcile, unknown)
        .await
        .unwrap()["replayed"]
        .as_bool()
        .unwrap());
    assert!(
        bank_batch_finish::export(&f.db, &export, batch_id, Uuid::new_v4())
            .await
            .is_err()
    );
    let remaining = f
        .scalar(&format!(
            "SELECT available_minor::text AS value FROM hrms_payable_balance_v1('{}','{}','{}')",
            f.tenant, f.employee, liability.id
        ))
        .await;
    assert_eq!(remaining, "0");
    assert!(bank_batch_finish::reconcile(
        &f.db,
        &reconcile,
        outcome(batch_id, item_id, "NEVER_SUBMITTED", None)
    )
    .await
    .is_err());
    assert!(bank_batch_finish::reconcile(
        &f.db,
        &reconcile,
        outcome(batch_id, item_id, "PAID", Some("0"))
    )
    .await
    .is_err());
    let paid = bank_batch_finish::reconcile(
        &f.db,
        &reconcile,
        outcome(batch_id, item_id, "PAID", Some("40.00")),
    )
    .await
    .unwrap();
    assert_eq!(paid["batch"]["status"], "RECONCILING");
    assert_eq!(paid["batch"]["items"][0]["settledMinor"], "4000");
    bank_batch_finish::reconcile(
        &f.db,
        &reconcile,
        outcome(batch_id, item_id, "REJECTED", None),
    )
    .await
    .unwrap();
    let replacement = PrepareBatch {
        request_id: Uuid::new_v4(),
        selections: vec![f.selection().await],
        ..competing_template(&saved.template.id)
    };
    assert_eq!(replacement.selections[0].amount, "60.00");
    let replacement = bank_batch_prepare::prepare(&f.db, &prepare, replacement)
        .await
        .unwrap();
    let replacement_id = id(&replacement["id"]);
    let replacement_item = id(&replacement["items"][0]["id"]);
    bank_batch_finish::reconcile(
        &f.db,
        &reconcile,
        outcome(replacement_id, replacement_item, "PAID", Some("60.00")),
    )
    .await
    .unwrap();
    assert_eq!(
        f.scalar(&format!(
            "SELECT outstanding_minor::text AS value FROM hrms_payable_balance_v1('{}','{}','{}')",
            f.tenant, f.employee, liability.id
        ))
        .await,
        "0"
    );
    let mut zero = competing_template(&saved.template.id);
    zero.selections = vec![selection];
    assert!(bank_batch_prepare::prepare(&f.db, &prepare, zero)
        .await
        .is_err());
    f.sql(&format!("DELETE FROM role_permission WHERE role_id='{}' AND permission_id IN(SELECT id FROM permission WHERE resource='payroll' AND action='bank_prepare')",f.role)).await;
    assert!(bank_batch_read::candidates(&f.db, &prepare, 12, 2026, None)
        .await
        .is_err());
}
fn competing_template(template: &Uuid) -> PrepareBatch {
    PrepareBatch {
        request_id: Uuid::new_v4(),
        template_id: *template,
        template_revision: 2,
        month: 12,
        year: 2026,
        value_date: "2026-12-17".parse().unwrap(),
        selections: vec![],
        reason: "Reviewed remaining salary payment".into(),
    }
}
