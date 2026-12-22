//! Legacy undated cycle repair in a newly owned payment financial fixture.
use super::*;

pub(super) async fn repair_legacy_undated_cycle(
    f: &mut Fixture,
    context: &Entitlements,
    maker: &ClientClaims,
) {
    let tenant = f.loan.tenant;
    let permission = "payroll:prepare";
    let prepare: ClientClaims = serde_json::from_value(json!({
        "sub": maker.sub, "tenant_id": tenant, "iss": "kabipay-client",
        "exp": 0, "iat": 0, "permissions": [permission],
        "permission_scopes": {"payroll:prepare": "ALL"}
    }))
    .unwrap();
    let input = json!({"year":2026,"month":10,"gross_rule":"SOURCE_OVERRIDE","fixed_gross":"100","earned_gross_override":"100","lwp_days":"0","lwp_divisor":"30","lwp_basis":"GROSS","lwp_handling":"SOURCE_GROSS_INCLUDES_REDUCTION","variable_allowance_ot":"0","incentive":"0","advance_already_paid":"0","additional_deductions":[],"statutory_overrides":{"PF":"0","ESI":"0","PT":"0","TDS":"0"},"expected_earned_components":{"BASIC":"100"},"expected_employer_contributions":{},"expected_statement":{},"historical_lwp_included":false,"ready":true});
    let cycle = f
        .monthly_source("Synthetic legacy undated cycle", 10, input, maker.sub)
        .await;
    let initial = f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT c.status,c.payment_date,(SELECT COUNT(*) FROM payroll_draft_calculation d WHERE d.tenant_id=c.tenant_id AND d.cycle_id=c.id) AS drafts,(SELECT COUNT(*) FROM payroll_review_state r WHERE r.tenant_id=c.tenant_id AND r.cycle_id=c.id) AS reviews,(SELECT COUNT(*) FROM payslip p WHERE p.tenant_id=c.tenant_id AND p.payroll_cycle_id=c.id) AS payslips,(SELECT COUNT(*) FROM employee_liability_allocation a WHERE a.tenant_id=c.tenant_id AND a.owner_kind='PAYROLL_DRAFT' AND a.owner_id=c.id) AS holds FROM payroll_cycle c WHERE c.tenant_id=$1 AND c.id=$2",
        [tenant.into(),cycle.into()])).await.unwrap().unwrap();
    assert_eq!(initial.try_get::<String>("", "status").unwrap(), "DRAFT");
    assert_eq!(
        initial
            .try_get::<Option<chrono::NaiveDate>>("", "payment_date")
            .unwrap(),
        Some(f.loan.today)
    );
    for field in ["drafts", "reviews", "payslips", "holds"] {
        assert_eq!(
            initial.try_get::<i64>("", field).unwrap(),
            0,
            "legacy fixture must have no {field}"
        );
    }
    let seeded = f.admin.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE payroll_cycle SET payment_date=NULL WHERE tenant_id=$1 AND id=$2 AND status='DRAFT'",
        [tenant.into(),cycle.into()])).await.unwrap();
    assert_eq!(
        seeded.rows_affected(),
        1,
        "seed only the new synthetic cycle"
    );
    payroll_draft::set_payment_date(
        &f.loan.db,
        tenant,
        &prepare,
        context,
        cycle,
        f.loan.today,
        None,
    )
    .await
    .expect("the supported prepare command repairs an uncalculated legacy cycle");
    let persisted: chrono::NaiveDate = f
        .admin
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT payment_date FROM payroll_cycle WHERE tenant_id=$1 AND id=$2",
            [tenant.into(), cycle.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "payment_date")
        .unwrap();
    assert_eq!(persisted, f.loan.today);
    let draft =
        payroll_draft::calculate_payroll_cycle(&f.loan.db, tenant, &prepare, context, cycle, None)
            .await
            .expect("first calculation must succeed after the supported repair");
    assert!(
        draft.can_finalize,
        "the repaired cycle must reach a valid draft: {draft:?}"
    );
    assert!(draft
        .employees
        .iter()
        .any(|row| row.employee_id == f.loan.employee));
}
