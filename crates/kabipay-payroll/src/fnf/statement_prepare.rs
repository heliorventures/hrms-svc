//! Transactional authoritative statement preparation.
use super::{
    coordination::financial_error,
    draft,
    model::{FinancialInput, FinancialReview, FinancialSnapshot},
    policy, source, statement_loans, statement_math, statement_model, statement_sources,
};
use kabipay_common::{
    KabiPayError, KabiPayResult, context::ClientClaims, entitlements::Entitlements,
    finance_contract::ExitSubject,
};
use kabipay_loans::LoanPermission;
use kabipay_payables::{Action, Owner, OwnerKind, PayableAuthority};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use uuid::Uuid;

fn invalid(text: &str) -> KabiPayError {
    KabiPayError::Validation(text.into())
}
pub async fn save(
    db: &DatabaseConnection,
    tenant: Uuid,
    claims: &ClientClaims,
    context: &Entitlements,
    subject: &ExitSubject,
    input: &FinancialInput,
    expected_revision: Option<i64>,
    expected_fingerprint: Option<&str>,
) -> KabiPayResult<FinancialReview> {
    let actor = PayableAuthority::local(claims, tenant, Action::FnfPrepare)?;
    let request = input.authoritative.as_ref().ok_or_else(|| {
        invalid("prepare authoritative approved FNF sources before financial review")
    })?;
    request.validate()?;
    policy::evidence(&input.financial_approval_reference)?;
    if subject.status != "APPROVED"
        || input.separation_id != subject.separation_id
        || !input.sources.is_empty()
        || input.value_date > context.business_date()
    {
        return Err(invalid(
            "FNF requires an approved separation, current actual settlement date and owned sources instead of manually entered amounts",
        ));
    }
    context.require("PAYROLL")?;
    context.require_tenant(tenant)?;
    let tx = db.begin().await?;
    super::valuation_facts::lock_subject(&tx, &actor, subject).await?;
    crate::services::loan_recovery::lock(&tx, tenant).await?;
    crate::services::payroll_fingerprint::lock_inputs(&tx, tenant).await?;
    kabipay_payables::lock(&tx, tenant).await?;
    let row = source::ensure_draft(&tx, tenant, subject.separation_id).await?;
    let prior = draft::load(&tx, tenant, row.id, true).await?;
    let request_hash =
        kabipay_loans::command_hash(&(input, subject, claims.sub)).map_err(financial_error)?;
    if let Some(previous) = &prior {
        if previous
            .snapshot
            .authoritative
            .as_ref()
            .is_some_and(|s| s.request_fingerprint == request_hash)
        {
            actor.revalidate(&tx).await?;
            let reuse = if previous.finalized || row.status != "DRAFT" {
                true
            } else {
                // Full verification may initialize Loan state. Roll back its
                // savepoint before interpreting the result; the outer locks
                // and current authority remain held throughout preparation.
                let probe = tx.begin().await?;
                let verification = super::statement_review::verify(
                    &probe,
                    claims,
                    context,
                    subject,
                    previous,
                    &actor,
                    LoanPermission::FnfPreparation,
                )
                .await;
                probe.rollback().await?;
                match verification {
                    Ok(()) => true,
                    Err(KabiPayError::Conflict(_))
                        if expected_revision == Some(previous.revision)
                            && expected_fingerprint == Some(previous.fingerprint.as_str()) =>
                    {
                        false
                    }
                    Err(error) => return Err(error),
                }
            };
            if reuse {
                tx.commit().await?;
                return Ok(previous.clone());
            }
        }
        if previous.finalized
            || row.status != "DRAFT"
            || expected_revision != Some(previous.revision)
            || expected_fingerprint != Some(previous.fingerprint.as_str())
        {
            return Err(KabiPayError::Conflict(
                "FNF financial revision changed; reload its current review".into(),
            ));
        }
        let stage = super::statement_review::load(&tx, tenant, row.id, true).await?;
        if stage
            .as_ref()
            .is_some_and(|s| !matches!(s.status.as_str(), "PREPARED" | "REJECTED"))
        {
            return Err(KabiPayError::Conflict(
                "reject the submitted financial revision explicitly before changing sources".into(),
            ));
        }
        if let Some(previous) = &previous.snapshot.authoritative {
            let owner = previous.owner(row.id);
            kabipay_payables::release_draft(&tx, &actor, &owner, &request.reason).await?;
            kabipay_leave::services::encashment::release(&tx, &actor, &owner, &request.reason)
                .await?;
        } else {
            draft::verify_legacy(&row, input, &previous.snapshot)?;
        }
    } else if expected_revision.is_some() || expected_fingerprint.is_some() {
        return Err(KabiPayError::Conflict(
            "FNF revision reference is stale".into(),
        ));
    }
    if row.status != "DRAFT" {
        return Err(KabiPayError::Conflict(
            "issued statement is immutable".into(),
        ));
    }
    let revision = prior
        .as_ref()
        .map_or(0, |r| r.revision)
        .checked_add(1)
        .ok_or_else(|| invalid("FNF revision limit reached"))?;
    let owner = Owner {
        kind: OwnerKind::FnfDraft,
        id: row.id,
        revision: i32::try_from(revision).map_err(|_| invalid("FNF revision limit reached"))?,
    };
    let policy = policy::effective(&tx, tenant, input.value_date).await?;
    let lines = statement_sources::resolve(&tx, &actor, context, subject, input, &policy).await?;
    let mut snapshot = calculate(
        &tx,
        claims,
        context,
        subject,
        row.id,
        revision,
        input,
        lines,
        serde_json::to_value(&policy)?,
        request_hash,
        LoanPermission::FnfPreparation,
    )
    .await?;
    let authoritative = snapshot
        .authoritative
        .as_mut()
        .ok_or_else(|| invalid("authoritative calculation unavailable"))?;
    let selections = statement_sources::selections(
        &authoritative.sources,
        authoritative.controls.other_collected_minor,
        subject.employee_id,
    );
    authoritative.reservations = kabipay_payables::reserve(
        &tx,
        &actor,
        &owner,
        &selections,
        &format!("fnf:{}:{revision}:sources", row.id),
    )
    .await?;
    for line in &authoritative.sources {
        if line.kind == "CLAIM" {
            let allocation = authoritative
                .reservations
                .iter()
                .find(|r| r.liability_id == line.liability_id)
                .ok_or_else(|| invalid("claim source reservation missing"))?;
            tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability_claim_tax(tenant_id,allocation_id,expense_id,decision_revision,taxable_minor,exempt_minor,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7)",
                [tenant.into(),allocation.id.into(),line.source_id.into(),line.evidence["tax_decision"]["revision"].as_i64().ok_or_else(||invalid("claim decision revision missing"))?.into(),line.taxable_minor.into(),line.exempt_minor.into(),line.evidence.clone().into()])).await?;
        }
    }
    authoritative.payables_fingerprint =
        kabipay_payables::fingerprint::fingerprint(&tx, tenant).await?;
    let fingerprint = kabipay_loans::command_hash(&snapshot).map_err(financial_error)?;
    if prior.is_none() {
        draft::verify_legacy(&row, input, &snapshot)?;
    }
    persist_review(
        &tx,
        tenant,
        claims.sub,
        row.id,
        revision,
        &fingerprint,
        &snapshot,
    )
    .await?;
    super::statement_review::prepared(
        &tx,
        &actor,
        subject,
        row.id,
        revision,
        &fingerprint,
        &request.reason,
    )
    .await?;
    let authoritative = snapshot
        .authoritative
        .as_ref()
        .ok_or_else(|| invalid("statement sources missing"))?;
    for line in &authoritative.sources {
        if let Some(hold) = &line.leave {
            kabipay_leave::services::encashment::reserve(
                &tx,
                &actor,
                context,
                &owner,
                hold.id,
                line.source_id,
                &line.source_version,
                &hold.quote,
                hold.half_days,
                &request.reason,
            )
            .await?;
        }
    }
    persist_sources(&tx, tenant, row.id, &snapshot).await?;
    tx.commit().await?;
    Ok(FinancialReview {
        fnf_id: row.id,
        revision,
        fingerprint,
        snapshot,
        finalized: false,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn calculate(
    tx: &DatabaseTransaction,
    claims: &ClientClaims,
    context: &Entitlements,
    subject: &ExitSubject,
    fnf: Uuid,
    revision: i64,
    input: &FinancialInput,
    lines: Vec<statement_model::Line>,
    policy: serde_json::Value,
    request_fingerprint: String,
    permission: LoanPermission,
) -> KabiPayResult<FinancialSnapshot> {
    let payments = lines
        .iter()
        .filter(|line| line.direction == "PAYABLE")
        .map(|line| statement_math::PaymentLine {
            gross: line.gross_minor,
            already_paid: line.already_paid_minor,
            withholding: line.withholding_minor,
            other_setoff: line.other_setoff,
            loan_setoff: line.loan_setoff,
        })
        .collect::<Vec<_>>();
    let other = lines
        .iter()
        .filter(|line| line.direction == "RECEIVABLE")
        .try_fold(0_i64, |a, l| a.checked_add(l.selected_minor))
        .ok_or_else(|| invalid("FNF recovery amount overflow"))?;
    let capacity = statement_math::allocate(&payments, other, 0)
        .map_err(invalid)?
        .loan_capacity;
    let loan_actor = statement_loans::actor(claims, claims.tenant_id, context, permission)?;
    let quote =
        statement_loans::quote(tx, &loan_actor, subject, fnf, revision, input, capacity).await?;
    let recovered = quote.recovery.as_ref().map_or(
        rust_decimal::Decimal::ZERO,
        kabipay_loans::RecoveryQuote::total,
    );
    let debt = quote
        .exposure
        .loans
        .iter()
        .try_fold(rust_decimal::Decimal::ZERO, |a, l| {
            a.checked_add(l.forecast_payoff)
        })
        .ok_or_else(|| invalid("FNF debt overflow"))?;
    let mut totals = statement_math::allocate(&payments, other, kabipay_payables::minor(debt)?)
        .map_err(invalid)?;
    totals.loan_collected = kabipay_payables::minor(recovered)?;
    totals.loan_outstanding = kabipay_payables::minor(debt - recovered)?;
    let before_loan = statement_math::allocate(&payments, other, 0)
        .map_err(invalid)?
        .employee_cash;
    totals.employee_cash = before_loan
        .checked_sub(totals.loan_collected)
        .filter(|v| *v >= 0)
        .ok_or_else(|| invalid("Loan recovery exceeds eligible cash"))?;
    Ok(FinancialSnapshot {
        input: quote.actual,
        separation_fingerprint: subject.fingerprint.clone(),
        loan_state_fingerprint: quote.fingerprint,
        exposure: quote.exposure,
        recovery_quote: quote.recovery,
        available_payout: kabipay_payables::amount(before_loan),
        eligible_payout: kabipay_payables::amount(capacity),
        other_recoveries: kabipay_payables::amount(totals.other_collected),
        loan_recovered: recovered,
        employee_payout: kabipay_payables::amount(totals.employee_cash),
        residual_loan_receivable: debt - recovered,
        authoritative: Some(statement_model::Snapshot {
            owner_revision: i32::try_from(revision)
                .map_err(|_| invalid("FNF revision limit reached"))?,
            request_fingerprint,
            payables_fingerprint: String::new(),
            policy,
            sources: lines,
            reservations: vec![],
            controls: (&totals).into(),
        }),
    })
}

async fn persist_review(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    fnf: Uuid,
    revision: i64,
    fingerprint: &str,
    snapshot: &FinancialSnapshot,
) -> KabiPayResult<()> {
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO fnf_financial_review(id,tenant_id,fnf_id,employee_id,revision,value_date,currency,minor_units,input_hash,snapshot,actor_id) VALUES($1,$2,$3,$4,$5,$6,$7,2,$8,$9,$10) ON CONFLICT(tenant_id,fnf_id) DO UPDATE SET revision=EXCLUDED.revision,value_date=EXCLUDED.value_date,currency=EXCLUDED.currency,input_hash=EXCLUDED.input_hash,snapshot=EXCLUDED.snapshot,actor_id=EXCLUDED.actor_id,updated_at=NOW()",
        [Uuid::new_v4().into(),tenant.into(),fnf.into(),snapshot.exposure.employee_id.into(),revision.into(),snapshot.input.value_date.into(),snapshot.input.currency.code.clone().into(),fingerprint.into(),serde_json::to_value(snapshot)?.into(),actor.into()])).await?;
    Ok(())
}
async fn persist_sources(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    fnf: Uuid,
    snapshot: &FinancialSnapshot,
) -> KabiPayResult<()> {
    let stored = snapshot
        .authoritative
        .as_ref()
        .ok_or_else(|| invalid("FNF source evidence missing"))?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "DELETE FROM fnf_payout_source WHERE tenant_id=$1 AND fnf_id=$2",
        [tenant.into(), fnf.into()],
    ))
    .await?;
    for line in &stored.sources {
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO fnf_payout_source(id,tenant_id,fnf_id,source_kind,source_id,amount,already_paid,other_recovery,eligible_for_loan,approval_reference,withholding,liability_id,source_version,selected_minor) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
            [Uuid::new_v4().into(),tenant.into(),fnf.into(),line.kind.clone().into(),line.source_id.into(),kabipay_payables::amount(line.gross_minor).into(),kabipay_payables::amount(line.already_paid_minor).into(),kabipay_payables::amount(if line.direction=="RECEIVABLE" {line.gross_minor}else{0}).into(),line.loan_setoff.into(),line.approval_reference.clone().into(),kabipay_payables::amount(line.withholding_minor).into(),line.liability_id.into(),line.source_version.clone().into(),line.selected_minor.into()])).await?;
    }
    let component = |kind: &str| {
        stored
            .sources
            .iter()
            .filter(|line| line.kind == kind)
            .map(|line| kabipay_payables::amount(line.gross_minor))
            .sum::<rust_decimal::Decimal>()
    };
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE fnf_settlement SET leave_encashment=$3,gratuity_amount=$4,bonus_payable=$5,recovery_amount=$6,net_payable=$7,updated_at=NOW() WHERE tenant_id=$1 AND id=$2 AND status='DRAFT'",
        [tenant.into(),fnf.into(),component("LEAVE_ENCASHMENT").into(),component("GRATUITY").into(),component("BONUS").into(),(snapshot.other_recoveries+snapshot.loan_recovered).into(),snapshot.employee_payout.into()])).await?;
    Ok(())
}
