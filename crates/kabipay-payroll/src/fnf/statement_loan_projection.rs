//! Frozen reviewed debt, actual recovery postings and residual debt on one statement.
use super::model::FinancialReview;
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_loans::{LoanExitExposure, RecoveryQuote};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

fn invalid() -> KabiPayError {
    KabiPayError::Conflict(
        "FNF Loan statement does not reconcile with its reviewed debt and actual postings".into(),
    )
}

pub fn project(
    exposure: &LoanExitExposure,
    quote: Option<&RecoveryQuote>,
    postings: &BTreeMap<Uuid, Vec<Uuid>>,
) -> KabiPayResult<Vec<Value>> {
    exposure.loans.iter().map(|loan| {
        let line=quote.and_then(|quote|quote.lines().iter().find(|line|line.loan_id==loan.loan_id));
        let principal=line.map_or(Decimal::ZERO,|line|line.principal);
        let interest=line.map_or(Decimal::ZERO,|line|line.interest);
        let total=principal.checked_add(interest).ok_or_else(invalid)?;
        let opening=loan.forecast_payoff;
        let closing=opening.checked_sub(total).filter(|v|*v>=Decimal::ZERO).ok_or_else(invalid)?;
        if loan.currency.code!="INR" || loan.currency.minor_units!=2
            || [opening,principal,interest,total,closing,loan.unapplied_credit].iter().any(|value|value.round_dp(2)!=*value) {
            return Err(invalid());
        }
        if principal<Decimal::ZERO || interest<Decimal::ZERO || loan.unapplied_credit<Decimal::ZERO {
            return Err(invalid());
        }
        if let Some(line)=line {
            let quoted_opening=line.principal_before.checked_add(line.interest_before)
                .and_then(|v|v.checked_add(line.accrued_interest)).ok_or_else(invalid)?;
            if quoted_opening!=opening {return Err(invalid());}
        }
        Ok(json!({"loanId":loan.loan_id,"loanNumber":loan.loan_number,"currency":loan.currency.code,
            "opening":format!("{opening:.2}"),"principalRecovered":format!("{principal:.2}"),
            "interestRecovered":format!("{interest:.2}"),"totalRecovered":format!("{total:.2}"),
            "closing":format!("{closing:.2}"),"unappliedCredit":format!("{:.2}",loan.unapplied_credit),
            "postingIds":postings.get(&loan.loan_id).cloned().unwrap_or_default()}))
    }).collect()
}

pub async fn issued(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    review: &FinancialReview,
    posted_ids: &[Uuid],
) -> KabiPayResult<Vec<Value>> {
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT id,loan_id,kind,principal_delta,interest_delta FROM loan_posting WHERE tenant_id=$1 AND source_id=$2 AND source_revision=$3 AND source_kind IN ('FNF','ACCRUAL') ORDER BY loan_id,created_at,id",
        [tenant.into(),review.fnf_id.into(),review.revision.into()])).await?;
    let expected = posted_ids.iter().copied().collect::<BTreeSet<_>>();
    if expected.len() != posted_ids.len() {
        return Err(invalid());
    }
    let mut observed = BTreeSet::new();
    let mut references = BTreeMap::<Uuid, Vec<Uuid>>::new();
    let mut recovered = BTreeMap::<Uuid, (Decimal, Decimal)>::new();
    for row in rows {
        let id: Uuid = row.try_get("", "id")?;
        let loan: Uuid = row.try_get("", "loan_id")?;
        if !observed.insert(id)
            || !review
                .snapshot
                .exposure
                .loans
                .iter()
                .any(|line| line.loan_id == loan)
        {
            return Err(invalid());
        }
        references.entry(loan).or_default().push(id);
        if row.try_get::<String>("", "kind")? == "REPAYMENT" {
            let principal: Decimal = row.try_get("", "principal_delta")?;
            let interest: Decimal = row.try_get("", "interest_delta")?;
            let amount = recovered.entry(loan).or_default();
            amount.0 = amount.0.checked_sub(principal).ok_or_else(invalid)?;
            amount.1 = amount.1.checked_sub(interest).ok_or_else(invalid)?;
        }
    }
    if observed != expected {
        return Err(invalid());
    }
    for loan in &review.snapshot.exposure.loans {
        let line = review.snapshot.recovery_quote.as_ref().and_then(|quote| {
            quote
                .lines()
                .iter()
                .find(|line| line.loan_id == loan.loan_id)
        });
        let expected = (
            line.map_or(Decimal::ZERO, |line| line.principal),
            line.map_or(Decimal::ZERO, |line| line.interest),
        );
        if recovered.get(&loan.loan_id).copied().unwrap_or_default() != expected {
            return Err(invalid());
        }
    }
    project(
        &review.snapshot.exposure,
        review.snapshot.recovery_quote.as_ref(),
        &references,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exposure() -> LoanExitExposure {
        serde_json::from_value(json!({"employeeId":Uuid::from_u128(1),"asOf":"2026-12-18","settlementDate":"2026-12-18","employeeRevision":3,"fingerprint":"frozen-loans","loans":[{
            "loanId":Uuid::from_u128(2),"loanNumber":"LN-FROZEN","currency":{"code":"INR","minorUnits":2},"accountVersion":4,"termsVersionId":Uuid::from_u128(3),"policyVersionId":Uuid::from_u128(4),"principal":"100","postedInterest":"10","earnedUnpostedInterest":"2","forecastInterest":"2","forecastPayoff":"112","unfundedCommitment":"0","unappliedCredit":"3","fnfAllowed":true,"continuingAllowed":true,"policyReviewReference":"Reviewed exit policy"
        }]})).unwrap()
    }

    fn quote() -> RecoveryQuote {
        serde_json::from_value(json!({"input":{"employee_id":Uuid::from_u128(1),"source":"Fnf","source_id":Uuid::from_u128(5),"source_revision":1,"period_start":"2026-12-01","value_date":"2026-12-18","eligible_net":"22","available_net":"22","currency":{"code":"INR","minorUnits":2}},"employee_revision":3,"lines":[{
            "loan_id":Uuid::from_u128(2),"terms_version_id":Uuid::from_u128(3),"policy_version_id":Uuid::from_u128(4),"schedule_version_id":null,"calculator_version":"owned-v1","account_version":4,"currency":"INR","principal_before":"100","interest_before":"10","accrued_interest":"2","principal":"20","interest":"2","requested":"22","deferred":"0"
        }],"total":"22","fingerprint":"frozen-recovery"})).unwrap()
    }

    #[test]
    fn projection_preserves_frozen_debt_split_residual_credit_and_posting_identity() {
        let loan = Uuid::from_u128(2);
        let posting = Uuid::from_u128(9);
        let rows = project(
            &exposure(),
            Some(&quote()),
            &BTreeMap::from([(loan, vec![posting])]),
        )
        .unwrap();
        assert_eq!(rows[0]["opening"], "112.00");
        assert_eq!(rows[0]["principalRecovered"], "20.00");
        assert_eq!(rows[0]["interestRecovered"], "2.00");
        assert_eq!(rows[0]["totalRecovered"], "22.00");
        assert_eq!(rows[0]["closing"], "90.00");
        assert_eq!(rows[0]["unappliedCredit"], "3.00");
        assert_eq!(rows[0]["postingIds"], json!([posting]));
        let prepared = project(&exposure(), Some(&quote()), &BTreeMap::new()).unwrap();
        assert_eq!(prepared[0]["closing"], rows[0]["closing"]);
        assert_eq!(prepared[0]["postingIds"], json!([]));
    }

    #[test]
    fn frozen_opening_mismatch_cannot_be_presented_as_a_reconciled_statement() {
        let mut inconsistent = exposure();
        inconsistent.loans[0].forecast_payoff = Decimal::from(111);
        assert!(project(&inconsistent, Some(&quote()), &BTreeMap::new()).is_err());
    }
}
