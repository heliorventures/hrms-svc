//! Atomic statement issuance, source transfer and entitlement consumption.
use super::{
    coordination::financial_error, draft, model::FinancialReview, source, statement_loans,
    statement_review,
};
use kabipay_common::{
    KabiPayError, KabiPayResult, context::ClientClaims, entitlements::Entitlements,
    finance_contract::ExitSubject,
};
use kabipay_loans::LoanPermission;
use kabipay_payables::{Action, GeneratedKind, PayableAuthority};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use uuid::Uuid;

fn conflict() -> KabiPayError {
    KabiPayError::Conflict(
        "FNF statement or its reviewed sources changed; refresh the exact approved revision".into(),
    )
}
pub async fn finalize(
    db: &DatabaseConnection,
    tenant: Uuid,
    claims: &ClientClaims,
    context: &Entitlements,
    subject: &ExitSubject,
    revision: i64,
    fingerprint: &str,
) -> KabiPayResult<FinancialReview> {
    let actor = PayableAuthority::local(claims, tenant, Action::FnfRecovery)?;
    context.require_tenant(tenant)?;
    context.require("PAYROLL")?;
    let tx = db.begin().await?;
    super::valuation_facts::lock_subject(&tx, &actor, subject).await?;
    crate::services::loan_recovery::lock(&tx, tenant).await?;
    crate::services::payroll_fingerprint::lock_inputs(&tx, tenant).await?;
    kabipay_payables::lock(&tx, tenant).await?;
    let row = source::find(&tx, tenant, subject.separation_id, true)
        .await?
        .ok_or_else(conflict)?;
    let review = draft::load(&tx, tenant, row.id, true)
        .await?
        .ok_or_else(conflict)?;
    let stage = statement_review::load(&tx, tenant, row.id, true)
        .await?
        .ok_or_else(conflict)?;
    if review.revision != revision
        || review.fingerprint != fingerprint
        || stage.revision != revision
        || stage.fingerprint != fingerprint
        || kabipay_loans::command_hash(&review.snapshot).map_err(financial_error)? != fingerprint
    {
        return Err(conflict());
    }
    if review.finalized && row.status == "PROCESSED" && stage.status == "GENERATED" {
        tx.commit().await?;
        return Ok(review);
    }
    if row.status != "DRAFT"
        || review.finalized
        || stage.status != "APPROVED_LOCKED"
        || stage.approved_by.is_none()
        || stage.approved_by == Some(stage.prepared_by)
    {
        return Err(KabiPayError::Validation(
            "submit and independently approve this exact FNF statement before issuing it".into(),
        ));
    }
    statement_review::current_reviewer(&tx, tenant, stage.prepared_by, "payroll:fnf_prepare")
        .await?;
    statement_review::current_reviewer(
        &tx,
        tenant,
        stage.approved_by.ok_or_else(conflict)?,
        "payroll:fnf_approve",
    )
    .await?;
    statement_review::verify(
        &tx,
        claims,
        context,
        subject,
        &review,
        &actor,
        LoanPermission::FnfRecovery,
    )
    .await?;
    integrity(&tx, tenant, &row, &review).await?;
    validate_value_date(review.snapshot.input.value_date, context)?;
    let loan_actor = statement_loans::actor(claims, tenant, context, LoanPermission::FnfRecovery)?;
    let posted = if let Some(quote) = &review.snapshot.recovery_quote {
        Some(
            kabipay_loans::post_fnf_recoveries(
                &tx,
                &kabipay_loans::PostRecoveriesInput {
                    actor: &loan_actor,
                    quote,
                },
            )
            .await
            .map_err(financial_error)?,
        )
    } else {
        None
    };
    let loan_reconciliation = super::statement_loan_projection::issued(
        &tx,
        tenant,
        &review,
        posted
            .as_ref()
            .map_or(&[][..], |result| result.posting_ids.as_slice()),
    )
    .await?;
    let postings = posted
        .map(serde_json::to_value)
        .transpose()?
        .unwrap_or_else(|| serde_json::json!([]));
    kabipay_loans::confirm_fnf_arrangements(
        &tx,
        &loan_actor,
        subject.employee_id,
        subject.separation_id,
        row.id,
        subject.last_working_date,
        review.snapshot.input.value_date,
        &review.snapshot.input.loan_decision,
    )
    .await
    .map_err(financial_error)?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE fnf_financial_review SET finalized_at=NOW(),updated_at=NOW() WHERE tenant_id=$1 AND fnf_id=$2 AND finalized_at IS NULL",[tenant.into(),row.id.into()])).await?;
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE fnf_settlement SET status='PROCESSED',processed_at=NOW(),processed_by=$3,updated_at=NOW() WHERE tenant_id=$1 AND id=$2 AND status='DRAFT'",[tenant.into(),row.id.into(),claims.sub.into()])).await?;
    let frozen = review
        .snapshot
        .authoritative
        .as_ref()
        .ok_or_else(conflict)?;
    let owner = frozen.owner(row.id);
    let debits =
        kabipay_leave::services::encashment::consume(&tx, &actor, &owner, &frozen.leave_ids())
            .await?;
    let projection = serde_json::json!({"version":2,"fnfId":row.id,"revision":revision,"fingerprint":fingerprint,
        "employeeId":subject.employee_id,"separationId":subject.separation_id,"lastWorkingDate":subject.last_working_date,"valueDate":review.snapshot.input.value_date,
        "currency":"INR","minorUnits":2,"paymentStatus":if frozen.controls.cash_minor==0 {"NO_CASH_DUE"}else{"UNPAID"},
        "preparedBy":stage.prepared_by,"approvedBy":stage.approved_by,"finalizedBy":claims.sub,
        "sources":frozen.sources,"controls":frozen.controls,"loans":review.snapshot.exposure,"loanDecision":review.snapshot.input.loan_decision,
        "loanPostings":postings,"loanReconciliation":loan_reconciliation,"leaveDebitIds":debits,"policy":frozen.policy,"finalized":true});
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO fnf_statement(tenant_id,fnf_id,revision,fingerprint,projection,prepared_by,approved_by,finalized_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        [tenant.into(),row.id.into(),revision.into(),fingerprint.into(),projection.clone().into(),stage.prepared_by.into(),stage.approved_by.into(),claims.sub.into()])).await?;
    let generated = kabipay_payables::create_generated(
        &tx,
        &actor,
        GeneratedKind::Fnf,
        row.id,
        subject.employee_id,
        frozen.controls.cash_minor,
        serde_json::json!({"revision":revision,"fingerprint":fingerprint,"statement":projection}),
    )
    .await?;
    kabipay_payables::commit_transfer(&tx, &actor, &owner, &frozen.reservation_ids(), &generated)
        .await?;
    statement_review::generated(&tx, &actor, &review).await?;
    tx.commit().await?;
    Ok(FinancialReview {
        finalized: true,
        ..review
    })
}

pub(super) fn validate_value_date(
    value_date: chrono::NaiveDate,
    context: &Entitlements,
) -> KabiPayResult<()> {
    if value_date > context.business_date() {
        return Err(KabiPayError::Validation(
            "future-dated FNF cannot be issued".into(),
        ));
    }
    Ok(())
}

async fn integrity(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    row: &kabipay_db_entities::tenant::d0017_onboarding_offboarding::fnf_settlement::Model,
    review: &FinancialReview,
) -> KabiPayResult<()> {
    let frozen = review
        .snapshot
        .authoritative
        .as_ref()
        .ok_or_else(conflict)?;
    // The caller already holds the same subject, global financial and settlement
    // locks as draft replacement. Evidence needs no UPDATE privilege to be read.
    let records=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT source_kind,source_id,amount,already_paid,withholding,other_recovery,eligible_for_loan,approval_reference,liability_id,source_version,selected_minor FROM fnf_payout_source WHERE tenant_id=$1 AND fnf_id=$2 ORDER BY source_kind,source_id",[tenant.into(),row.id.into()])).await?;
    if records.len() != frozen.sources.len()
        || row.net_payable != Some(review.snapshot.employee_payout)
        || row.recovery_amount
            != Some(review.snapshot.other_recoveries + review.snapshot.loan_recovered)
    {
        return Err(conflict());
    }
    for line in &frozen.sources {
        let record = records
            .iter()
            .find(|r| {
                r.try_get::<String>("", "source_kind").ok().as_deref() == Some(line.kind.as_str())
                    && r.try_get::<Uuid>("", "source_id").ok() == Some(line.source_id)
            })
            .ok_or_else(conflict)?;
        if record.try_get::<rust_decimal::Decimal>("", "amount")?
            != kabipay_payables::amount(line.gross_minor)
            || record.try_get::<rust_decimal::Decimal>("", "already_paid")?
                != kabipay_payables::amount(line.already_paid_minor)
            || record.try_get::<rust_decimal::Decimal>("", "withholding")?
                != kabipay_payables::amount(line.withholding_minor)
            || record.try_get::<rust_decimal::Decimal>("", "other_recovery")?
                != kabipay_payables::amount(if line.direction == "RECEIVABLE" {
                    line.gross_minor
                } else {
                    0
                })
            || record.try_get::<bool>("", "eligible_for_loan")? != line.loan_setoff
            || record.try_get::<String>("", "approval_reference")? != line.approval_reference
            || record.try_get::<Uuid>("", "liability_id")? != line.liability_id
            || record.try_get::<String>("", "source_version")? != line.source_version
            || record.try_get::<i64>("", "selected_minor")? != line.selected_minor
        {
            return Err(conflict());
        }
    }
    Ok(())
}
