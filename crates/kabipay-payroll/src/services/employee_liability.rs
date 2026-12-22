//! Cash reconciliation shared by review, loan capacity, register and issue.
use super::{
    automatic_payroll::PreparedEmployeePayroll, payroll_liability_model::PayrollPayables,
    payroll_rules::CalculatedPeriod,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Owner, OwnerKind, PayableAuthority};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

pub async fn prepare(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    cycle: &kabipay_db_entities::tenant::d0012_payroll::payroll_cycle::Model,
    revision: i32,
    employee: Uuid,
    prepared: &mut PreparedEmployeePayroll,
) -> KabiPayResult<()> {
    let claims =
        super::payroll_claims::prepare(tx, authority, cycle, revision, employee, prepared).await?;
    let mut snapshot = PayrollPayables::default();
    if let Some(policy)=super::payroll_lwp_correction::policy(tx,authority.tenant(),cycle.payment_date.ok_or_else(||KabiPayError::Validation("set the explicit salary payment date".into()))?).await? {snapshot.protected_salary_minor=policy.protected_salary_minor;snapshot.liability_policy_revision=Some(policy.revision);}
    for claim in &claims {
        snapshot.reimbursement_minor = snapshot
            .reimbursement_minor
            .checked_add(claim.reservation.amount_minor)
            .ok_or_else(|| KabiPayError::Validation("claim total overflow".into()))?;
        snapshot.taxable_reimbursement_minor = snapshot
            .taxable_reimbursement_minor
            .checked_add(claim.taxable_minor)
            .ok_or_else(|| KabiPayError::Validation("claim tax total overflow".into()))?;
    }
    snapshot.claims = claims;
    let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(p)||jsonb_build_object('amount_minor',p.amount_minor-COALESCE((SELECT SUM(c.amount_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0),'corrections',COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),'[]'::jsonb)) AS snapshot FROM employee_salary_prepayment p WHERE tenant_id=$1 AND employee_id=$2 AND year=$3 AND month=$4 AND p.amount_minor>COALESCE((SELECT SUM(c.amount_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0) AND NOT EXISTS(SELECT 1 FROM employee_salary_prepayment_application a WHERE a.tenant_id=p.tenant_id AND a.prepayment_id=p.id) ORDER BY value_date,id LIMIT 2001",[authority.tenant().into(),employee.into(),cycle.year.into(),cycle.month.into()])).await?;
    if rows.len() > 2000 {
        return Err(KabiPayError::Validation(
            "salary prepayment source limit exceeded; complete reconciliation is required".into(),
        ));
    }
    for row in rows {
        let value: serde_json::Value = row.try_get("", "snapshot")?;
        let source_version = kabipay_loans::command_hash(&value)
            .map_err(|_| KabiPayError::Internal("prepayment hash failed".into()))?;
        let id = serde_json::from_value(value["id"].clone())
            .map_err(|_| KabiPayError::Internal("prepayment identity invalid".into()))?;
        let payment_id = serde_json::from_value(value["payment_id"].clone())
            .map_err(|_| KabiPayError::Internal("prepayment payment identity invalid".into()))?;
        let value_date = serde_json::from_value(value["value_date"].clone())
            .map_err(|_| KabiPayError::Internal("prepayment date invalid".into()))?;
        let amount_minor = value["amount_minor"]
            .as_i64()
            .ok_or_else(|| KabiPayError::Internal("prepayment amount invalid".into()))?;
        if Some(value_date) > cycle.payment_date {
            return Err(KabiPayError::Validation(
                "salary payment source is later than the reviewed payroll payment date".into(),
            ));
        }
        snapshot.already_paid_minor = snapshot
            .already_paid_minor
            .checked_add(amount_minor)
            .ok_or_else(|| KabiPayError::Validation("prepayment total overflow".into()))?;
        snapshot
            .prepayments
            .push(super::payroll_liability_model::ReviewedPrepayment {
                id,
                payment_id,
                amount_minor,
                value_date,
                source_version,
            });
    }
    if prepared.calculation.advance_already_paid.is_zero() && snapshot.already_paid_minor > 0 {
        prepared.calculation.advance_already_paid =
            kabipay_payables::amount(snapshot.already_paid_minor);
        prepared.input.advance_already_paid =
            Some(prepared.calculation.advance_already_paid.to_string());
        prepared
            .input
            .expected_statement
            .remove("remaining_payable");
    }
    if snapshot.already_paid_minor
        != kabipay_payables::minor(prepared.calculation.advance_already_paid)?
    {
        return Err(KabiPayError::Validation("already-paid salary must equal recorded actual salary payments for this employee and period; recoverable advances belong in Loans".into()));
    }
    prepared.payables = Some(snapshot);
    super::payroll_lwp_correction::allocate(
        tx, authority, cycle, revision, employee, prepared, false,
    )
    .await?;
    refresh(prepared)
}

pub async fn verify(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    cycle: Uuid,
    revision: i32,
    employee: Uuid,
    prepared: &PreparedEmployeePayroll,
) -> KabiPayResult<()> {
    let snapshot = prepared.payables.as_ref().ok_or_else(|| {
        KabiPayError::Validation(
            "recalculate payroll to review claims, corrections and recorded payments".into(),
        )
    })?;
    let ids = snapshot
        .claims
        .iter()
        .map(|c| c.reservation.id)
        .chain(snapshot.adjustments.iter().map(|a| a.reservation.id))
        .collect::<Vec<_>>();
    let owner = Owner {
        kind: OwnerKind::PayrollDraft,
        id: cycle,
        revision,
    };
    let reservations = kabipay_payables::verify_reservations(tx, tenant, &owner, &ids).await?;
    if reservations.iter().any(|r| r.employee_id != employee) {
        return Err(KabiPayError::Forbidden(
            "payroll source belongs to another employee".into(),
        ));
    }
    let mut reimbursement = 0_i64;
    let mut taxable = 0_i64;
    let mut refund = 0_i64;
    let mut recovery = 0_i64;
    let mut paid = 0_i64;
    for claim in &snapshot.claims {
        let actual = reservations
            .iter()
            .find(|r| r.id == claim.reservation.id)
            .ok_or(KabiPayError::Unauthorised)?;
        if actual.liability_id != claim.reservation.liability_id
            || actual.amount_minor != claim.reservation.amount_minor
            || actual.source_version != claim.reservation.source_version
            || actual.currency != "INR"
        {
            return Err(KabiPayError::Conflict(
                "reviewed claim reservation changed".into(),
            ));
        }
        let tax=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT taxable_minor,exempt_minor,expense_id,decision_revision FROM employee_liability_claim_tax WHERE tenant_id=$1 AND allocation_id=$2",[tenant.into(),actual.id.into()])).await?.ok_or_else(||KabiPayError::Validation("claim tax allocation evidence missing".into()))?;
        if tax.try_get::<i64>("", "taxable_minor")? != claim.taxable_minor
            || tax.try_get::<i64>("", "exempt_minor")? != claim.exempt_minor
            || tax.try_get::<Uuid>("", "expense_id")? != claim.expense_id
            || tax.try_get::<i32>("", "decision_revision")? != claim.decision.revision
            || claim.taxable_minor.checked_add(claim.exempt_minor) != Some(actual.amount_minor)
        {
            return Err(KabiPayError::Conflict(
                "claim tax split does not reconcile with the reserved amount".into(),
            ));
        }
        reimbursement = reimbursement
            .checked_add(actual.amount_minor)
            .ok_or_else(|| KabiPayError::Validation("claim total overflow".into()))?;
        taxable = taxable
            .checked_add(claim.taxable_minor)
            .ok_or_else(|| KabiPayError::Validation("claim tax total overflow".into()))?;
    }
    for adjustment in &snapshot.adjustments {
        let actual = reservations
            .iter()
            .find(|r| r.id == adjustment.reservation.id)
            .ok_or(KabiPayError::Unauthorised)?;
        let source =
            kabipay_payables::store::load(tx, tenant, employee, actual.liability_id).await?;
        if source.source_id != adjustment.adjustment_id
            || actual.amount_minor
                != adjustment
                    .signed_minor
                    .checked_abs()
                    .ok_or(KabiPayError::Unauthorised)?
            || source.evidence != adjustment.evidence
            || !matches!(
                (source.source_kind.as_str(), adjustment.signed_minor > 0),
                ("LWP_REFUND", true) | ("LWP_RECOVERY", false)
            )
        {
            return Err(KabiPayError::Conflict(
                "signed LWP source allocation changed".into(),
            ));
        }
        if adjustment.signed_minor > 0 {
            refund = refund
                .checked_add(actual.amount_minor)
                .ok_or(KabiPayError::Unauthorised)?;
        } else {
            recovery = recovery
                .checked_add(actual.amount_minor)
                .ok_or(KabiPayError::Unauthorised)?;
        }
    }
    for p in &snapshot.prepayments {
        paid = paid
            .checked_add(p.amount_minor)
            .ok_or_else(|| KabiPayError::Validation("salary payment total overflow".into()))?;
        let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(p)||jsonb_build_object('amount_minor',p.amount_minor-COALESCE((SELECT SUM(c.amount_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0),'corrections',COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),'[]'::jsonb)) AS snapshot FROM employee_salary_prepayment p WHERE tenant_id=$1 AND employee_id=$2 AND id=$3 AND NOT EXISTS(SELECT 1 FROM employee_salary_prepayment_application a WHERE a.tenant_id=p.tenant_id AND a.prepayment_id=p.id)",[tenant.into(),employee.into(),p.id.into()])).await?.ok_or_else(||KabiPayError::Conflict("reviewed salary payment was already consumed".into()))?;
        if kabipay_loans::command_hash(&row.try_get::<serde_json::Value>("", "snapshot")?)
            .map_err(|_| KabiPayError::Internal("prepayment hash failed".into()))?
            != p.source_version
        {
            return Err(KabiPayError::Conflict(
                "salary payment source changed".into(),
            ));
        }
    }
    if reimbursement != snapshot.reimbursement_minor
        || taxable != snapshot.taxable_reimbursement_minor
        || refund != snapshot.lwp_refund_minor
        || recovery != snapshot.lwp_recovery_minor
        || paid != snapshot.already_paid_minor
        || paid != kabipay_payables::minor(prepared.calculation.advance_already_paid)?
        || snapshot.lwp_recovery_before_loans_minor < 0
        || snapshot.lwp_recovery_before_loans_minor > recovery
    {
        return Err(KabiPayError::Conflict(
            "stored payroll source control totals do not reconcile".into(),
        ));
    }
    let mut expected = prepared.calculation.clone();
    let (face, over) = apply_cash(&mut expected, snapshot)?;
    if face != snapshot.face_minor
        || over != snapshot.overpayment_minor
        || expected.remaining_payable != prepared.calculation.remaining_payable
    {
        return Err(KabiPayError::Conflict(
            "payroll settlement totals do not reconcile".into(),
        ));
    }
    Ok(())
}

pub async fn post(
    tx: &DatabaseTransaction,
    authority: &PayableAuthority,
    cycle: Uuid,
    revision: i32,
    employee: Uuid,
    payslip: Uuid,
    prepared: &PreparedEmployeePayroll,
) -> KabiPayResult<()> {
    verify(tx, authority.tenant(), cycle, revision, employee, prepared).await?;
    let snapshot = prepared
        .payables
        .as_ref()
        .ok_or_else(|| KabiPayError::Validation("payable snapshot missing".into()))?;
    let target=kabipay_payables::create_generated(tx,authority,kabipay_payables::GeneratedKind::Payroll,payslip,employee,snapshot.face_minor,serde_json::json!({"payslip_id":payslip,"cycle_id":cycle,"revision":revision,"payables":snapshot})).await?;
    let ids = snapshot
        .claims
        .iter()
        .map(|c| c.reservation.id)
        .chain(snapshot.adjustments.iter().map(|a| a.reservation.id))
        .collect::<Vec<_>>();
    kabipay_payables::commit_transfer(
        tx,
        authority,
        &Owner {
            kind: OwnerKind::PayrollDraft,
            id: cycle,
            revision,
        },
        &ids,
        &target,
    )
    .await?;
    let mut salary_face = snapshot
        .face_minor
        .checked_sub(snapshot.reimbursement_minor)
        .ok_or_else(|| KabiPayError::Validation("salary face invalid".into()))?;
    for p in &snapshot.prepayments {
        let applied = p.amount_minor.min(salary_face);
        salary_face -= applied;
        kabipay_payables::salary::apply_prepayment(
            tx,
            authority,
            &target,
            p.id,
            applied,
            p.amount_minor - applied,
            payslip,
        )
        .await?;
    }
    Ok(())
}

pub fn salary_capacity(
    calculation: &CalculatedPeriod,
    snapshot: Option<&PayrollPayables>,
) -> KabiPayResult<Decimal> {
    let (refund, recovery) =
        snapshot.map_or((0, 0), |s| (s.lwp_refund_minor, s.lwp_recovery_minor));
    let net = kabipay_payables::minor(calculation.net_earned)?;
    let paid = kabipay_payables::minor(calculation.advance_already_paid)?;
    let position = super::payroll_liability_math::position(net, 0, refund, recovery, paid)
        .map_err(|_| KabiPayError::Validation("recoverable salary capacity is invalid".into()))?;
    Ok(kabipay_payables::amount(position.cash_minor))
}
pub fn apply_cash(
    calculation: &mut CalculatedPeriod,
    snapshot: &PayrollPayables,
) -> KabiPayResult<(i64, i64)> {
    let net = kabipay_payables::minor(calculation.net_earned)?;
    let paid = kabipay_payables::minor(calculation.advance_already_paid)?;
    let position = super::payroll_liability_math::position(
        net,
        snapshot.reimbursement_minor,
        snapshot.lwp_refund_minor,
        snapshot.lwp_recovery_minor,
        paid,
    )
    .map_err(|_| {
        KabiPayError::Validation(
            "salary, reimbursements, adjustments and prior payments do not reconcile".into(),
        )
    })?;
    let face = net
        .checked_add(snapshot.lwp_refund_minor)
        .and_then(|v| v.checked_sub(snapshot.lwp_recovery_minor))
        .and_then(|v| v.checked_add(snapshot.reimbursement_minor))
        .filter(|v| *v >= 0)
        .ok_or_else(|| KabiPayError::Validation("generated payable face overflow".into()))?;
    calculation.remaining_payable = kabipay_payables::amount(position.cash_minor);
    Ok((face, position.overpayment_minor))
}
pub fn refresh(prepared: &mut PreparedEmployeePayroll) -> KabiPayResult<()> {
    if let Some(snapshot) = &mut prepared.payables {
        let (face, overpayment) = apply_cash(&mut prepared.calculation, snapshot)?;
        snapshot.face_minor = face;
        snapshot.overpayment_minor = overpayment;
    }
    Ok(())
}
