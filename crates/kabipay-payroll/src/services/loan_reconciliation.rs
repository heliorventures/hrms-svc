//! Payroll/FNF verify their issued evidence; Loans alone owns its ledger and audit storage.
mod sources;
use kabipay_common::KabiPayResult;
use kabipay_loans::{FinancialIssue, LoanFinancialReport};
use sea_orm::{DatabaseConnection, DatabaseTransaction, TransactionTrait};
use uuid::Uuid;

pub async fn reconcile_account(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    loan: Uuid,
    actor: Option<Uuid>,
) -> KabiPayResult<LoanFinancialReport> {
    reconcile_account_inner(tx, tenant, loan, actor, None).await
}

async fn reconcile_account_inner(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    loan: Uuid,
    actor: Option<Uuid>,
    claim: Option<Uuid>,
) -> KabiPayResult<LoanFinancialReport> {
    let facts = kabipay_loans::inspect_loan_financials(tx, tenant, loan)
        .await
        .map_err(crate::fnf::coordination::financial_error)?;
    let (expected, mut issues) = sources::read(tx, tenant, &facts).await?;
    let mut verified = 0;
    for fact in &facts.recoveries {
        let matches: Vec<_> = expected
            .iter()
            .filter(|source| source.matches(fact))
            .collect();
        if matches.len() == 1
            && facts
                .recoveries
                .iter()
                .filter(|other| matches[0].matches(other))
                .count()
                == 1
        {
            verified += 1;
        } else {
            issues.push(FinancialIssue::new(
                "ISSUED_SOURCE_MISMATCH",
                Some(fact.posting_id),
            ));
        }
    }
    for source in &expected {
        if facts
            .recoveries
            .iter()
            .filter(|fact| source.matches(fact))
            .count()
            != 1
        {
            issues.push(FinancialIssue::new(
                "ISSUED_ALLOCATION_MISMATCH",
                Some(source.id),
            ));
        }
    }
    match claim {
        Some(token) => {
            kabipay_loans::persist_claimed_loan_audit(tx, tenant, facts, issues, verified, token)
                .await
        }
        None => kabipay_loans::persist_loan_audit(tx, tenant, facts, issues, verified, actor).await,
    }
    .map_err(crate::fnf::coordination::financial_error)
}

#[derive(Default)]
struct AuditBatchResult {
    succeeded: usize,
    failed: usize,
    deferred: usize,
}

/// Each account commits independently; failed work is recorded in a new transaction.
pub async fn reconcile_due(db: &DatabaseConnection, tenant: Uuid) -> KabiPayResult<()> {
    let tx = db.begin().await?;
    let loans = kabipay_loans::due_financial_audits(&tx, tenant, 10)
        .await
        .map_err(crate::fnf::coordination::financial_error)?;
    tx.commit().await?;
    let mut batch = AuditBatchResult::default();
    for loan in loans {
        let claim = db.begin().await?;
        let claimed = kabipay_loans::claim_financial_audit(&claim, tenant, loan)
            .await
            .map_err(crate::fnf::coordination::financial_error)?;
        claim.commit().await?;
        let Some(token) = claimed else {
            batch.deferred += 1;
            continue;
        };
        let tx = db.begin().await?;
        if !kabipay_loans::financial_audit_claim_current(&tx, tenant, loan, token)
            .await
            .map_err(crate::fnf::coordination::financial_error)?
        {
            tx.commit().await?;
            batch.deferred += 1;
            continue;
        }
        match reconcile_account_inner(&tx, tenant, loan, None, Some(token)).await {
            Ok(_) => {
                tx.commit().await?;
                batch.succeeded += 1;
            }
            Err(_) => {
                tx.rollback().await?;
                let failure = db.begin().await?;
                let recorded =
                    kabipay_loans::record_financial_audit_failure(&failure, tenant, loan, token)
                        .await
                        .map_err(crate::fnf::coordination::financial_error)?;
                failure.commit().await?;
                if recorded {
                    batch.failed += 1;
                    tracing::warn!(tenant_id = %tenant, loan_id = %loan, "Loan financial audit failed; retry scheduled");
                } else {
                    batch.deferred += 1;
                }
            }
        }
    }
    let tx = db.begin().await?;
    kabipay_loans::acknowledge_financial_events(&tx, tenant, 100)
        .await
        .map_err(crate::fnf::coordination::financial_error)?;
    let backlog = kabipay_loans::financial_audit_backlog(&tx, tenant)
        .await
        .map_err(crate::fnf::coordination::financial_error)?;
    tx.commit().await?;
    tracing::info!(tenant_id = %tenant, succeeded = batch.succeeded, failed = batch.failed, batch_deferred = batch.deferred, retry_deferred = backlog.deferred, due_accounts = backlog.due, oldest_due_seconds = backlog.oldest_due_seconds, attempts = backlog.attempts, oldest_failure_seconds = backlog.oldest_failure_seconds, "Loan financial reconciliation sweep completed");
    Ok(())
}
