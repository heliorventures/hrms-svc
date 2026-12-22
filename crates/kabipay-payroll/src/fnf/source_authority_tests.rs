use super::*;
use sea_orm::entity::prelude::async_trait;
use sea_orm::{
    Database, DbBackend, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow, Statement,
    TransactionTrait,
};
use std::sync::Arc;

#[derive(Debug)]
struct NoApprovedSource;
#[async_trait::async_trait]
impl ProxyDatabaseTrait for NoApprovedSource {
    async fn query(&self, _statement: Statement) -> Result<Vec<ProxyRow>, DbErr> {
        Ok(vec![])
    }
    async fn execute(&self, _statement: Statement) -> Result<ProxyExecResult, DbErr> {
        Ok(ProxyExecResult {
            last_insert_id: 0,
            rows_affected: 0,
        })
    }
}

#[tokio::test]
async fn fabricated_benefit_uuid_and_approval_text_do_not_authorize_a_payment() {
    let db = Database::connect_proxy(DbBackend::Postgres, Arc::new(Box::new(NoApprovedSource)))
        .await
        .unwrap();
    let tx = db.begin().await.unwrap();
    let input: FinancialInput = serde_json::from_value(serde_json::json!({
        "separationId":Uuid::new_v4(),"valueDate":"2026-12-17",
        "currency":{"code":"INR","minorUnits":2},"exitReviewId":null,
        "financialApprovalReference":"invented approval text",
        "sources":[{"kind":"BONUS","sourceId":Uuid::new_v4(),"amount":"1000.00",
            "alreadyPaid":"0","otherRecovery":"0","eligibleForLoan":true,
            "approvalReference":"a UUID and text are not an approved valuation"}],
        "loanDecision":{"reason":"No loan exposure","loans":[]},"legacyReview":null
    }))
    .unwrap();
    assert!(
        verify_sources(&tx, Uuid::new_v4(), Uuid::new_v4(), &input)
            .await
            .is_err()
    );
}
