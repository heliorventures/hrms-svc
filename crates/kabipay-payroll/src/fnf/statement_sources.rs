//! Authoritative financial source resolution and revalidation.
use super::{
    model::FinancialInput,
    policy,
    statement_model::{LeaveHold, Line},
    valuation_command, valuation_model,
};
use chrono::Datelike;
use kabipay_common::{
    KabiPayError, KabiPayResult, entitlements::Entitlements, finance_contract::ExitSubject,
};
use kabipay_payables::{Owner, PayableAuthority, Selection};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::Value;
use uuid::Uuid;

fn invalid(text: &str) -> KabiPayError {
    KabiPayError::Validation(text.into())
}
async fn balance(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    employee: Uuid,
    id: Uuid,
) -> KabiPayResult<(i64, i64, i64)> {
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT b.outstanding_minor,b.available_minor,COALESCE((SELECT SUM(a.settled_minor-a.reversed_minor) FROM employee_liability_allocation a WHERE a.tenant_id=$1 AND a.liability_id=$3),0)::bigint AS paid_minor,COALESCE((SELECT SUM(a.amount_minor) FROM employee_liability_allocation a WHERE a.tenant_id=$1 AND a.liability_id=$3 AND a.state='TRANSFERRED'),0)::bigint AS transferred_minor FROM hrms_payable_balance_v1($1,$2,$3) b",
        [actor.tenant().into(),employee.into(),id.into()])).await?.ok_or_else(||invalid("source balance unavailable"))?;
    let outstanding: i64 = row.try_get("", "outstanding_minor")?;
    if outstanding != row.try_get::<i64>("", "available_minor")? {
        return Err(KabiPayError::Conflict("a selected source is held by another draft or payment route; release it before FNF review".into()));
    }
    Ok((
        outstanding,
        row.try_get("", "paid_minor")?,
        row.try_get("", "transferred_minor")?,
    ))
}

pub async fn valuation(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    subject: &ExitSubject,
    id: Uuid,
    owner: Option<&Owner>,
) -> KabiPayResult<(valuation_model::Valuation, Value)> {
    let value = valuation_command::load(tx, actor.tenant(), id).await?;
    if value.employee_id != subject.employee_id || value.separation_id != subject.separation_id {
        return Err(KabiPayError::Forbidden(
            "valuation belongs to another employee separation".into(),
        ));
    }
    let request: valuation_model::Request =
        serde_json::from_value(value.amounts.basis["request"].clone())
            .map_err(|_| invalid("owned valuation source facts require reconciliation"))?;
    let fresh = valuation_command::preview(tx, actor, context, subject, &request, owner).await?;
    if fresh.source_version != value.source_version {
        return Err(KabiPayError::Conflict("salary, contract, Leave, tax or effective policy changed; revalue and independently approve the source".into()));
    }
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT to_jsonb(a) AS evidence FROM fnf_valuation_approval a WHERE tenant_id=$1 AND valuation_id=$2 AND source_version=$3 AND decision='APPROVED' AND reviewed_by<>$4 AND NOT EXISTS(SELECT 1 FROM fnf_valuation v JOIN fnf_valuation_approval later ON later.tenant_id=v.tenant_id AND later.valuation_id=v.id AND later.decision='APPROVED' WHERE v.tenant_id=$1 AND v.identity_id=$5 AND v.revision>$6)",
        [actor.tenant().into(),id.into(),value.source_version.clone().into(),value.created_by.into(),value.identity_id.into(),value.revision.into()])).await?.ok_or_else(||invalid("select the current independently approved valuation revision"))?;
    Ok((value, row.try_get("", "evidence")?))
}

pub async fn resolve(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    subject: &ExitSubject,
    input: &FinancialInput,
    policy: &policy::Version,
) -> KabiPayResult<Vec<Line>> {
    let request = input
        .authoritative
        .as_ref()
        .ok_or_else(|| invalid("authoritative statement selection is required"))?;
    request.validate()?;
    let mut result = Vec::new();
    let mut kinds = std::collections::HashSet::new();
    for id in &request.valuation_ids {
        let (value, approval) = valuation(tx, actor, context, subject, *id, None).await?;
        if value.basis_date != input.value_date || value.policy_revision != policy.revision {
            return Err(invalid(
                "valuation must use this statement's effective policy and settlement value date",
            ));
        }
        let source = kabipay_payables::fnf::register_valuation(tx, actor, *id).await?;
        let (selected, paid, transferred) =
            balance(tx, actor, subject.employee_id, source.id).await?;
        if selected != source.amount_minor {
            return Err(invalid(
                "an already collected or issued benefit requires a linked reviewed adjustment",
            ));
        }
        kinds.insert(value.kind.wire());
        let leave = if value.kind == valuation_model::Kind::LeaveEncashment {
            let days = value.amounts.basis["half_days"].as_i64().unwrap_or(0);
            if days > 0 {
                Some(LeaveHold {
                    id: Uuid::new_v4(),
                    half_days: days,
                    quote: serde_json::from_value(value.amounts.basis["facts"]["leave"].clone())
                        .map_err(|_| invalid("approved Leave quote missing"))?,
                })
            } else {
                None
            }
        } else {
            None
        };
        let approval_reference = approval["id"]
            .as_str()
            .ok_or_else(|| invalid("owned valuation approval reference missing"))?
            .to_owned();
        result.push(Line {
            kind: value.kind.wire().into(),
            source_id: *id,
            source_version: source.source_version,
            liability_id: source.id,
            direction: source.direction,
            gross_minor: value.amounts.gross_minor,
            already_paid_minor: value.amounts.already_paid_minor,
            withholding_minor: value.amounts.withholding_minor,
            taxable_minor: value.amounts.taxable_minor,
            exempt_minor: value.amounts.exempt_minor,
            selected_minor: selected,
            prior_paid_minor: paid,
            prior_transferred_minor: transferred,
            other_setoff: value.amounts.other_setoff,
            loan_setoff: value.amounts.loan_setoff,
            approval_reference,
            evidence: serde_json::json!({"valuation":value,"approval":approval}),
            leave,
        });
    }
    if ["LEAVE_ENCASHMENT", "GRATUITY", "BONUS", "NOTICE_RECOVERY"]
        .iter()
        .any(|kind| !kinds.contains(kind))
    {
        return Err(invalid(
            "resolve and independently approve Leave encashment, gratuity, bonus and notice recovery, including explicit evidenced zero values",
        ));
    }
    for id in &request.liability_ids {
        let source =
            kabipay_payables::store::load(tx, actor.tenant(), subject.employee_id, *id).await?;
        let kind = match source.source_kind.as_str() {
            "PAYROLL" => "PENDING_SALARY",
            "EXPENSE_ACTUAL" => "CLAIM",
            "LWP_REFUND" => "LWP_REFUND",
            "LWP_RECOVERY" => "LWP_RECOVERY",
            "SALARY_PAYMENT_REFUND" => "SALARY_PAYMENT_REFUND",
            _ => {
                return Err(invalid(
                    "only approved salary, expense and correction sources may join an FNF statement",
                ));
            }
        };
        let (selected, paid, transferred) = balance(tx, actor, subject.employee_id, *id).await?;
        if selected <= 0 {
            return Err(invalid("selected source has no outstanding balance"));
        }
        let mut line = Line {
            kind: kind.into(),
            source_id: source.source_id,
            source_version: source.source_version,
            liability_id: *id,
            direction: source.direction,
            gross_minor: selected,
            already_paid_minor: 0,
            withholding_minor: 0,
            taxable_minor: 0,
            exempt_minor: 0,
            selected_minor: selected,
            prior_paid_minor: paid,
            prior_transferred_minor: transferred,
            other_setoff: policy.definition.allow_other_setoff,
            loan_setoff: policy.definition.allow_loan_setoff,
            approval_reference: format!("SOURCE:{}", source.source_id),
            evidence: source.evidence,
            leave: None,
        };
        if kind == "SALARY_PAYMENT_REFUND" {
            let linked = tx.query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 AS valid FROM employee_salary_prepayment_correction c WHERE c.tenant_id=$1 AND c.id=$2 AND c.employee_id=$3 AND c.refund_liability_id=$4 AND c.consumed_refund_minor=$5 AND c.consumed_refund_minor>0",
                [actor.tenant().into(),source.source_id.into(),subject.employee_id.into(),(*id).into(),source.amount_minor.into()],
            )).await?;
            if linked.is_none() || line.direction != "PAYABLE" {
                return Err(invalid("salary refund correction provenance is unavailable"));
            }
            // A refund of an already recovered overpayment is not a new salary earning.
            line.other_setoff = false;
            line.loan_setoff = false;
            line.approval_reference = format!("SALARY-CORRECTION:{}", source.source_id);
        }
        if kind == "CLAIM" {
            let decision = kabipay_payables::tax::reviewed(
                tx,
                actor.tenant(),
                source.source_id,
                input.value_date,
                input.value_date.year() - i32::from(input.value_date.month() < 4),
                "FNF",
            )
            .await?;
            let (used_taxable, used_exempt) =
                kabipay_payables::tax::committed_split(tx, actor.tenant(), *id).await?;
            line.taxable_minor = decision
                .taxable_minor
                .checked_sub(used_taxable)
                .filter(|v| *v >= 0)
                .ok_or_else(|| invalid("claim taxable lineage requires reconciliation"))?;
            line.exempt_minor = decision
                .exempt_minor
                .checked_sub(used_exempt)
                .filter(|v| *v >= 0)
                .ok_or_else(|| invalid("claim exempt lineage requires reconciliation"))?;
            if line.taxable_minor.checked_add(line.exempt_minor) != Some(selected) {
                return Err(invalid(
                    "claim tax split does not reconcile to its outstanding actual amount",
                ));
            }
            let assessment=request.claim_assessments.iter().find(|a|a.liability_id==*id).ok_or_else(||invalid("record an explicit evidenced withholding decision for each actual claim, including zero"))?;
            if assessment.withholding_minor > selected {
                return Err(invalid(
                    "claim withholding exceeds the actual outstanding source",
                ));
            }
            line.withholding_minor = assessment.withholding_minor;
            line.approval_reference = format!("CLAIM:{}:{}", source.source_id, decision.revision);
            line.evidence = serde_json::json!({"source":line.evidence,"tax_decision":decision,"assessment":assessment});
        } else if request
            .claim_assessments
            .iter()
            .any(|a| a.liability_id == *id)
        {
            return Err(invalid(
                "a claim withholding assessment cannot alter an already taxed salary or signed LWP source",
            ));
        }
        if line.direction == "RECEIVABLE" {
            line.other_setoff = false;
            line.loan_setoff = false;
        }
        result.push(line);
    }
    Ok(result)
}

pub fn selections(lines: &[Line], mut recover: i64, employee: Uuid) -> Vec<Selection> {
    lines
        .iter()
        .filter_map(|line| {
            let selected = if line.direction == "RECEIVABLE" {
                let value = line.selected_minor.min(recover);
                recover -= value;
                value
            } else {
                line.selected_minor
            };
            (selected > 0).then(|| Selection {
                liability_id: line.liability_id,
                employee_id: employee,
                source_version: line.source_version.clone(),
                amount_minor: selected,
            })
        })
        .collect()
}

pub async fn verify(
    tx: &DatabaseTransaction,
    actor: &PayableAuthority,
    context: &Entitlements,
    subject: &ExitSubject,
    review: &super::model::FinancialReview,
) -> KabiPayResult<()> {
    let snapshot = review
        .snapshot
        .authoritative
        .as_ref()
        .ok_or_else(|| invalid("reprepare the legacy FNF draft using authoritative sources"))?;
    super::valuation_facts::lock_subject(tx, actor, subject).await?;
    crate::services::loan_recovery::lock(tx, actor.tenant()).await?;
    crate::services::payroll_fingerprint::lock_inputs(tx, actor.tenant()).await?;
    kabipay_payables::lock(tx, actor.tenant()).await?;
    if serde_json::to_value(
        policy::effective(tx, actor.tenant(), review.snapshot.input.value_date).await?,
    )? != snapshot.policy
        || kabipay_payables::fingerprint::fingerprint(tx, actor.tenant()).await?
            != snapshot.payables_fingerprint
    {
        return Err(KabiPayError::Conflict(
            "committed liability or effective policy changed; reprepare and review the statement"
                .into(),
        ));
    }
    // A frozen review created by older code may have recorded gross paid amounts even
    // though the underlying ledger has not changed since that review was prepared.
    // Compare against the current net journal before any unissued review can advance.
    let ids: Vec<Uuid> = snapshot.sources.iter().map(|line| line.liability_id).collect();
    if !ids.is_empty() {
        let rows = tx.query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT i.id,COALESCE(SUM(a.settled_minor-a.reversed_minor),0)::bigint AS paid FROM (SELECT DISTINCT value::uuid AS id FROM jsonb_array_elements_text($2::jsonb)) i LEFT JOIN employee_liability_allocation a ON a.tenant_id=$1 AND a.liability_id=i.id GROUP BY i.id",
            [actor.tenant().into(), serde_json::json!(ids).into()],
        )).await?;
        let mut paid = std::collections::HashMap::new();
        for row in rows {
            paid.insert(row.try_get::<Uuid>("", "id")?, row.try_get::<i64>("", "paid")?);
        }
        if snapshot.sources.iter().any(|line| paid.get(&line.liability_id) != Some(&line.prior_paid_minor)) {
            return Err(KabiPayError::Conflict(
                "recorded prior payments changed; reprepare and review the statement".into(),
            ));
        }
    }
    let owner = snapshot.owner(review.fnf_id);
    kabipay_payables::verify_reservations(tx, actor.tenant(), &owner, &snapshot.reservation_ids())
        .await?;
    kabipay_leave::services::encashment::verify(tx, actor.tenant(), &owner, &snapshot.leave_ids())
        .await?;
    for line in &snapshot.sources {
        if line.evidence.get("valuation").is_some() {
            let (value, approval) =
                valuation(tx, actor, context, subject, line.source_id, Some(&owner)).await?;
            if serde_json::json!({"valuation":value,"approval":approval}) != line.evidence {
                return Err(KabiPayError::Conflict("approved valuation changed".into()));
            }
        }
    }
    Ok(())
}
