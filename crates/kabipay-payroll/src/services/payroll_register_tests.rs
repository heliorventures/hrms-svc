use super::*;
use crate::services::{
    automatic_payroll::PreparedEmployeePayroll,
    payroll_draft::{DraftEmployee, PayrollDraft},
    payroll_rules::{PeriodInput, calculate_period},
};

fn draft() -> PayrollDraft {
    let input: PeriodInput = serde_json::from_value(serde_json::json!({
        "year":2026,"month":12,"gross_rule":"FIXED_MINUS_LWP","fixed_gross":"1000",
        "month_days":"31","paid_days":"30.5","present_days":"30","lwp_days":"0",
        "lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION",
        "incentive":"30","advance_already_paid":"80","additional_deductions":[],
        "statutory_overrides":{"PF":"50","ESI":"0","PT":"0","TDS":"0"},
        "expected_earned_components":{"BASIC":"1000"},"expected_employer_contributions":{"pf":"50","esi":"0"},
        "expected_statement":{},"ready":true,"historical_lwp_included":false
    })).unwrap();
    let calculation = calculate_period(&input).unwrap();
    let prepared = PreparedEmployeePayroll {
        payables: None,
        loan_recovery: None,
        arrears: vec![],
        input,
        calculation,
        tax_projection: None,
        contribution_evidence: None,
        requires_tax_acknowledgement: false,
        contribution_policy: None,
    };
    PayrollDraft {
        cycle_id: Uuid::new_v4(),
        year: 2026,
        month: 12,
        revision: 4,
        fingerprint: "source".into(),
        employees: vec![
            DraftEmployee {
                employee_id: Uuid::new_v4(),
                employee_label: " +Alice · E001".into(),
                outcome: "READY".into(),
                reason: None,
                prepared: Some(prepared),
            },
            DraftEmployee {
                employee_id: Uuid::new_v4(),
                employee_label: "Excluded · E002".into(),
                outcome: "EXCLUDED".into(),
                reason: Some("Outside employment month".into()),
                prepared: None,
            },
        ],
        can_finalize: true,
        finalization_block_reason: None,
        review: None,
        register: None,
        recalculation_required: false,
    }
}

#[test]
fn complete_projection_keeps_every_employee_and_reconciles_control_totals() {
    let draft = draft();
    let register = project(&draft).unwrap();
    assert_eq!(register.total_count, 2);
    assert_eq!(register.rows[1].outcome, "EXCLUDED");
    assert_eq!(register.totals["gross"], "1030.00");
    assert_eq!(register.totals["deductions"], "50.00");
    assert_eq!(register.totals["net_earned"], "980.00");
    assert_eq!(register.totals["cash_payable"], "900.00");
    assert_eq!(register.totals["employer:pf"], "50.00");
    let csv = csv(&register).unwrap();
    assert!(csv.contains("' +Alice"));
    assert!(csv.contains("Excluded · E002"));
    assert!(csv.contains("2 employees"));
}

#[test]
fn canonical_zero_rows_are_stored_and_incentives_are_counted_once() {
    let draft = draft();
    let calculation = &draft.employees[0].prepared.as_ref().unwrap().calculation;
    for (code, _) in crate::services::canonical_components::COMPONENTS {
        assert_eq!(calculation.components[code], "0.00");
    }
    let earnings = crate::services::canonical_components::earnings(calculation).unwrap();
    assert_eq!(earnings["STATUTORY_BONUS"], Decimal::ZERO);
    assert_eq!(earnings["PERFORMANCE_BONUS"], Decimal::ZERO);
    assert_eq!(earnings["INCENTIVE"], Decimal::from(30));
    assert_eq!(
        earnings.values().copied().sum::<Decimal>(),
        Decimal::from(1030)
    );
    let mut changed = calculation.clone();
    changed
        .components
        .insert("INCENTIVE".into(), "10.00".into());
    changed.gross += Decimal::from(10);
    assert_eq!(
        crate::services::canonical_components::earnings(&changed).unwrap()["INCENTIVE"],
        Decimal::from(40)
    );
}

#[test]
fn register_rejects_inconsistent_stored_component_and_net_totals() {
    let mut draft = draft();
    let calculation = &mut draft.employees[0].prepared.as_mut().unwrap().calculation;
    calculation.components.insert("BASIC".into(), "999".into());
    assert!(project(&draft).is_err());
    calculation_reset(&mut draft);
    draft.employees[0]
        .prepared
        .as_mut()
        .unwrap()
        .calculation
        .remaining_payable += Decimal::ONE;
    assert!(project(&draft).is_err());
}

fn calculation_reset(draft: &mut PayrollDraft) {
    draft.employees[0]
        .prepared
        .as_mut()
        .unwrap()
        .calculation
        .components
        .insert("BASIC".into(), "1000.00".into());
}

#[test]
fn register_keeps_reimbursement_corrections_and_recorded_cash_out_of_salary_wages(){
    let mut draft=draft();let prepared=draft.employees[0].prepared.as_mut().unwrap();
    prepared.payables=Some(crate::services::payroll_liability_model::PayrollPayables{reimbursement_minor:10000,taxable_reimbursement_minor:2500,lwp_refund_minor:3000,lwp_recovery_minor:5000,already_paid_minor:8000,..Default::default()});
    crate::services::employee_liability::refresh(prepared).unwrap();let register=project(&draft).unwrap();
    assert_eq!(register.totals["gross"],"1030.00");assert_eq!(register.totals["net_earned"],"980.00");assert_eq!(register.totals["reimbursement"],"100.00");assert_eq!(register.totals["late_LWP_recovery"],"50.00");assert_eq!(register.totals["cash_payable"],"980.00");assert_eq!(register.totals["generated_payable"],"1060.00");
}

#[test]
fn paging_retains_complete_totals_and_export_refuses_the_page() {
    let all = project(&draft()).unwrap();
    let one = page(all.clone(), 0, 1).unwrap();
    assert_eq!(one.total_count, 2);
    assert_eq!(one.totals, all.totals);
    assert!(csv(&one).is_err());
    assert!(page(all, 0, 201).is_err());
}

#[test]
fn exact_register_fingerprint_changes_for_roster_and_component_evidence() {
    let draft = draft();
    let hash = crate::services::payroll_approval::register_fingerprint(&draft).unwrap();
    let mut changed = draft.clone();
    changed.can_finalize = false;
    changed.finalization_block_reason = Some("time-derived readiness".into());
    assert_eq!(
        hash,
        crate::services::payroll_approval::register_fingerprint(&changed).unwrap()
    );
    changed.employees[0].employee_label = "Changed roster evidence".into();
    assert_ne!(
        hash,
        crate::services::payroll_approval::register_fingerprint(&changed).unwrap()
    );
}
