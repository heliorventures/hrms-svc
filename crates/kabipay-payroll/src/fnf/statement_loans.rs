//! Quote and validate debt with the exact financial action; no HR posting authority.
use super::{coordination::financial_error, model::FinancialInput};
use chrono::Datelike;
use kabipay_common::{
    KabiPayError, KabiPayResult, context::ClientClaims, entitlements::Entitlements,
    finance_contract::ExitSubject,
};
use kabipay_loans::{
    LoanActorScope, LoanExitExposure, LoanPermission, RecoveryInput, RecoveryQuote, RecoverySource,
};
use rust_decimal::Decimal;
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

pub fn actor(
    claims: &ClientClaims,
    tenant: Uuid,
    context: &Entitlements,
    permission: LoanPermission,
) -> KabiPayResult<LoanActorScope> {
    LoanActorScope::from_verified_claims(claims, tenant, permission)
        .and_then(|a| a.with_tenant_entitlements(context.clone()))
        .map_err(financial_error)
}
pub struct Quote {
    pub exposure: LoanExitExposure,
    pub recovery: Option<RecoveryQuote>,
    pub fingerprint: String,
    pub actual: FinancialInput,
}
pub async fn quote(
    tx: &DatabaseTransaction,
    actor: &LoanActorScope,
    subject: &ExitSubject,
    fnf: Uuid,
    revision: i64,
    input: &FinancialInput,
    capacity: i64,
) -> KabiPayResult<Quote> {
    let state = kabipay_loans::payroll_loan_state_with_actor(tx, actor)
        .await
        .map_err(financial_error)?;
    if input.currency.code != "INR"
        || input.currency.minor_units != 2
        || state
            .currency
            .as_deref()
            .is_some_and(|currency| currency != "INR")
    {
        return Err(KabiPayError::Validation(
            "FNF requires the configured INR currency and exact two-decimal precision".into(),
        ));
    }
    let exposure =
        kabipay_loans::preview_exit_exposure(tx, actor, subject.employee_id, input.value_date)
            .await
            .map_err(financial_error)?;
    if exposure
        .loans
        .iter()
        .any(|loan| loan.currency != input.currency)
        || input.loan_decision.loans.iter().any(|line| {
            line.proposed_payroll_recovery != Decimal::ZERO || line.final_payroll_cycle_id.is_some()
        })
    {
        return Err(KabiPayError::Validation(
            "finalize pending salary recoveries in Payroll and reconcile Loan currency before FNF"
                .into(),
        ));
    }
    if let Some(id) = input.exit_review_id {
        let review = kabipay_loans::find_exit_review(tx, actor, id)
            .await
            .map_err(financial_error)?;
        if review.separation_id != subject.separation_id
            || review.exposure.employee_id != subject.employee_id
        {
            return Err(KabiPayError::Forbidden(
                "exit review belongs to another employee separation".into(),
            ));
        }
    }
    kabipay_loans::validate_exit_decision(&exposure, &input.loan_decision)
        .map_err(financial_error)?;
    let recovery = if state.enabled {
        let limits = input
            .loan_decision
            .loans
            .iter()
            .map(|line| (line.loan_id, line.proposed_fnf_recovery))
            .collect();
        Some(
            kabipay_loans::prepare_fnf_recovery_quote(
                tx,
                actor,
                &RecoveryInput {
                    employee_id: subject.employee_id,
                    source: RecoverySource::Fnf,
                    source_id: fnf,
                    source_revision: revision,
                    period_start: input.value_date.with_day(1).ok_or_else(|| {
                        KabiPayError::Validation("invalid settlement date".into())
                    })?,
                    value_date: input.value_date,
                    eligible_net: kabipay_payables::amount(capacity),
                    available_net: kabipay_payables::amount(capacity),
                    currency: input.currency.clone(),
                },
                &limits,
            )
            .await
            .map_err(financial_error)?,
        )
    } else {
        None
    };
    let mut actual = input.clone();
    for line in &mut actual.loan_decision.loans {
        line.proposed_fnf_recovery = recovery
            .as_ref()
            .and_then(|quote| quote.lines().iter().find(|r| r.loan_id == line.loan_id))
            .map_or(Decimal::ZERO, |r| r.principal + r.interest);
    }
    kabipay_loans::validate_exit_decision(&exposure, &actual.loan_decision)
        .map_err(financial_error)?;
    let fingerprint = kabipay_loans::payroll_loan_state_with_actor(tx, actor)
        .await
        .map_err(financial_error)?
        .fingerprint;
    Ok(Quote {
        exposure,
        recovery,
        fingerprint,
        actual,
    })
}
