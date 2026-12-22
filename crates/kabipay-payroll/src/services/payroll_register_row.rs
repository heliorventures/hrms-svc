//! Complete row values and controls projected only from stored draft evidence.
use super::{
    automatic_payroll::PreparedEmployeePayroll,
    payroll_draft::DraftEmployee,
    payroll_register::RegisterRow,
    payroll_rules::amount,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn validate_totals(prepared: &PreparedEmployeePayroll) -> KabiPayResult<()> {
    let calculation=&prepared.calculation;
    let expected_cash=if let Some(snapshot)=&prepared.payables{let mut expected=calculation.clone();super::employee_liability::apply_cash(&mut expected,snapshot)?;expected.remaining_payable}else{calculation.net_earned-calculation.advance_already_paid};
    let statutory = calculation
        .statutory
        .iter()
        .map(|(key, value)| amount(Some(value), key))
        .collect::<KabiPayResult<Vec<_>>>()?
        .into_iter()
        .sum::<Decimal>();
    let additional = calculation
        .additional_deductions
        .iter()
        .map(|line| amount(line.amount.as_deref(), &line.code))
        .collect::<KabiPayResult<Vec<_>>>()?
        .into_iter()
        .sum::<Decimal>();
    if calculation.gross + calculation.incentive - calculation.total_deductions
        != calculation.net_earned
        || expected_cash != calculation.remaining_payable
        || statutory + additional + calculation.loan_recovery != calculation.total_deductions
    {
        return Err(KabiPayError::Validation("stored payroll components, deductions and settlement do not reconcile; recalculate and review".into()));
    }
    Ok(())
}

fn values(prepared: &PreparedEmployeePayroll) -> KabiPayResult<BTreeMap<String, String>> {
    let c = &prepared.calculation;
    validate_totals(prepared)?;
    let mut values = BTreeMap::new();
    for (key, value) in [
        ("days:month", prepared.input.month_days.as_deref()),
        ("days:paid", prepared.input.paid_days.as_deref()),
        ("days:present", prepared.input.present_days.as_deref()),
        ("days:LWP", Some(c.lwp_days.as_str())),
    ] {
        if let Some(value) = value {
            values.insert(key.into(), amount(Some(value), key)?.to_string());
        }
    }
    for (key, amount) in super::canonical_components::earnings(c)? {
        values.insert(format!("earning:{key}"), amount.to_string());
    }
    for (key, value) in &c.statutory {
        values.insert(
            format!("deduction:{key}"),
            amount(Some(value), key)?.to_string(),
        );
    }
    for deduction in &c.additional_deductions {
        values.insert(
            format!("deduction:{}", deduction.code),
            amount(deduction.amount.as_deref(), &deduction.code)?.to_string(),
        );
    }
    for (key, value) in &c.employer {
        values.insert(
            format!("employer:{key}"),
            amount(Some(value), key)?.to_string(),
        );
    }
    for (key, value) in [
        ("gross", c.gross + c.incentive),
        ("deductions", c.total_deductions),
        ("loan_recovery", c.loan_recovery),
        ("LWP_included_in_gross", c.lwp_amount),
        ("net_earned", c.net_earned),
        ("already_paid_salary", c.advance_already_paid),
        ("cash_payable", c.remaining_payable),
    ] {
        values.insert(key.into(), value.to_string());
    }
    if let Some(snapshot)=&prepared.payables{for(key,value)in[("reimbursement",snapshot.reimbursement_minor),("taxable_reimbursement",snapshot.taxable_reimbursement_minor),("late_LWP_refund",snapshot.lwp_refund_minor),("late_LWP_recovery",snapshot.lwp_recovery_minor),("overpayment_receivable",snapshot.overpayment_minor),("generated_payable",snapshot.face_minor)]{values.insert(key.into(),kabipay_payables::amount(value).to_string());}}
    Ok(values)
}

pub(crate) fn project(employee: &DraftEmployee) -> KabiPayResult<RegisterRow> {
    let values = employee
        .prepared
        .as_ref()
        .map(values)
        .transpose()?
        .unwrap_or_default();
    let evidence = employee.prepared.as_ref().map(|prepared| {
        let c = &prepared.calculation;
        serde_json::json!({
            "period": { "year": prepared.input.year, "month": prepared.input.month },
            "input": prepared.input,
            "contribution_policy": prepared.contribution_policy,
            "contribution_evidence": prepared.contribution_evidence,
            "tax_projection": prepared.tax_projection,
            "loans": prepared.loan_recovery,
            "arrears": prepared.arrears,
            "payables": prepared.payables,
            "LWP_basis": { "basis": c.lwp_basis_amount, "divisor": c.lwp_divisor, "days": c.lwp_days },
            "gross_rule": c.gross_rule
        })
    }).unwrap_or(serde_json::Value::Null);
    Ok(RegisterRow {
        employee_id: employee.employee_id,
        employee: employee.employee_label.clone(),
        outcome: employee.outcome.clone(),
        reason: employee.reason.clone(),
        values,
        evidence,
    })
}
