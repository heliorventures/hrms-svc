//! Approved actual claim selection and one-off taxable income, separate from salary wages.
use super::{
    automatic_payroll::PreparedEmployeePayroll,
    payroll_liability_model::ReviewedClaim,
    payroll_rules::{amount, money},
};
use chrono::Datelike;
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_db_entities::tenant::d0012_payroll::payroll_cycle;
use kabipay_payables::{Owner, OwnerKind, PayableAuthority, Selection};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

pub async fn prepare(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    cycle: &payroll_cycle::Model,
    revision: i32,
    employee: Uuid,
    prepared: &mut PreparedEmployeePayroll,
) -> KabiPayResult<Vec<ReviewedClaim>> {
    let (_, cutoff) = kabipay_tax::domain::tax_year::month_bounds(cycle.year, cycle.month as u32)?;
    let value_date = cycle.payment_date.unwrap_or(cutoff);
    let fiscal_year = value_date.year() - i32::from(value_date.month() < 4);
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
  "SELECT e.id FROM expense e LEFT JOIN employee_liability l ON l.tenant_id=e.tenant_id AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=e.id WHERE e.tenant_id=$1 AND e.employee_id=$2 AND NOT e.is_deleted AND e.status IN ('APPROVED','PARTIAL_APPROVED') AND e.approved_amount>0 AND e.expense_date<=$3 AND (e.payment_status<>'PAID' OR l.id IS NOT NULL) ORDER BY e.expense_date,e.id LIMIT 2001",
  [authority.tenant().into(),employee.into(),cutoff.into()])).await?;
    if rows.len() > 2000 {
        return Err(KabiPayError::Validation("more than 2000 approved claim sources require a separately reviewed allocation; no truncated payroll selection is allowed".into()));
    }
    let mut selected = Vec::new();
    let mut evidence = Vec::new();
    for row in rows {
        let expense = row.try_get::<Uuid>("", "id")?;
        let decision=kabipay_payables::tax::latest(tx,authority.tenant(),expense).await?.ok_or_else(||KabiPayError::Validation(format!("approved actual claim {expense} needs an evidenced tax decision and settlement route")))?;
        if decision.payment_route != "PAYROLL" {
            continue;
        }
        let source = kabipay_payables::expense::register_approved(tx, authority, expense).await?;
        let outstanding =
            kabipay_payables::remaining(tx, authority.tenant(), employee, source.id).await?;
        if outstanding == 0 {
            continue;
        }
        let available =
            kabipay_payables::available(tx, authority.tenant(), employee, source.id).await?;
        if available != outstanding {
            return Err(KabiPayError::Conflict(format!(
                "claim {expense} is reserved by another draft or payment route; resolve it before payroll review"
            )));
        }
        let decision = kabipay_payables::tax::reviewed(
            tx,
            authority.tenant(),
            expense,
            value_date,
            fiscal_year,
            "PAYROLL",
        )
        .await?;
        let (prior_taxable, prior_exempt) =
            kabipay_payables::tax::committed_split(tx, authority.tenant(), source.id).await?;
        let taxable = decision
            .taxable_minor
            .checked_sub(prior_taxable)
            .filter(|v| *v >= 0)
            .ok_or_else(|| {
                KabiPayError::Validation(
                    "prior claim taxable allocation needs reconciliation".into(),
                )
            })?;
        let exempt = decision
            .exempt_minor
            .checked_sub(prior_exempt)
            .filter(|v| *v >= 0)
            .ok_or_else(|| {
                KabiPayError::Validation(
                    "prior claim exemption allocation needs reconciliation".into(),
                )
            })?;
        if taxable.checked_add(exempt) != Some(outstanding) {
            return Err(KabiPayError::Validation("claim's prior allocation tax lineage is unresolved; reconcile before another transfer".into()));
        }
        selected.push(Selection {
            liability_id: source.id,
            employee_id: employee,
            source_version: source.source_version,
            amount_minor: outstanding,
        });
        evidence.push((expense, decision, taxable, exempt));
    }
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let owner = Owner {
        kind: OwnerKind::PayrollDraft,
        id: cycle.id,
        revision,
    };
    let reservations = kabipay_payables::reserve(
        tx,
        authority,
        &owner,
        &selected,
        &format!("payroll:{}:{revision}:{employee}:claims", cycle.id),
    )
    .await?;
    let mut claims = Vec::new();
    for ((expense, decision, taxable, exempt), reservation) in
        evidence.into_iter().zip(reservations)
    {
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
   "INSERT INTO employee_liability_claim_tax(tenant_id,allocation_id,expense_id,decision_revision,taxable_minor,exempt_minor,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7)",
   [authority.tenant().into(),reservation.id.into(),expense.into(),decision.revision.into(),taxable.into(),exempt.into(),serde_json::to_value(&decision).map_err(|_|KabiPayError::Internal("claim tax serialization failed".into()))?.into()])).await?;
        claims.push(ReviewedClaim {
            expense_id: expense,
            reservation,
            decision,
            taxable_minor: taxable,
            exempt_minor: exempt,
        });
    }
    let taxable = claims
        .iter()
        .try_fold(0_i64, |total, c| total.checked_add(c.taxable_minor))
        .ok_or_else(|| KabiPayError::Validation("taxable claim amount overflow".into()))?;
    if taxable > 0 {
        withholding(
            tx,
            authority.tenant(),
            employee,
            prepared,
            kabipay_payables::amount(taxable),
        )
        .await?;
    }
    Ok(claims)
}

async fn withholding(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    prepared: &mut PreparedEmployeePayroll,
    taxable: Decimal,
) -> KabiPayResult<()> {
    let automatic=prepared.input.automatic.as_ref().ok_or_else(||KabiPayError::Validation("taxable claims require effective automatic tax projection; reviewed source salary cannot silently omit reimbursement withholding".into()))?;
    let mut projection = kabipay_tax::services::tax_projection::load_projection_input(
        tx,
        tenant,
        employee,
        prepared.input.year - i32::from(prepared.input.month < 4),
        prepared.input.month as u32,
    )
    .await?;
    let mut components = super::canonical_components::earnings(&prepared.calculation)?;
    components.insert("REIMBURSEMENT_TAXABLE".into(), taxable);
    projection
        .taxable_component_codes
        .insert("REIMBURSEMENT_TAXABLE".into());
    projection
        .actuals
        .retain(|m| m.year != prepared.input.year || m.month != prepared.input.month as u32);
    projection
        .actuals
        .push(kabipay_tax::domain::projection::ActualMonth {
            year: prepared.input.year,
            month: prepared.input.month as u32,
            components,
            tds: None,
            evidence: kabipay_tax::domain::EvidenceKind::FutureProjection,
        });
    let result = kabipay_tax::domain::calculate_projection(&projection)?;
    let tds = if let Some(override_value) = &automatic.withholding_override {
        kabipay_tax::domain::validate_reason(Some(&override_value.reason))?;
        kabipay_tax::domain::validate_amount(override_value.amount)?;
        override_value.amount
    } else {
        if result
            .withholding
            .as_ref()
            .is_some_and(|w| w.excess_withholding)
        {
            return Err(KabiPayError::Validation("reimbursement withholding needs reviewed excess-TDS decision; no automatic tax refund is created".into()));
        }
        result.selected_monthly_tds.ok_or_else(|| {
            KabiPayError::Validation(
                "taxable reimbursement projection is unresolved; review tax inputs".into(),
            )
        })?
    };
    let old = amount(
        prepared
            .calculation
            .statutory
            .get("TDS")
            .map(String::as_str),
        "TDS",
    )?;
    let delta = money(tds) - old;
    let net=prepared.calculation.net_earned.checked_sub(delta).filter(|v|*v>=Decimal::ZERO).ok_or_else(||KabiPayError::Validation("salary cannot cover reviewed statutory withholding; payroll needs a reasoned funding/recovery decision".into()))?;
    prepared.calculation.total_deductions = prepared
        .calculation
        .total_deductions
        .checked_add(delta)
        .ok_or_else(|| KabiPayError::Validation("withholding overflow".into()))?;
    prepared.calculation.net_earned = net;
    prepared
        .calculation
        .statutory
        .insert("TDS".into(), money(tds).to_string());
    prepared
        .input
        .statutory_overrides
        .insert("TDS".into(), Some(money(tds).to_string()));
    prepared.requires_tax_acknowledgement = !result.history_complete;
    prepared.tax_projection = Some(result);
    Ok(())
}
