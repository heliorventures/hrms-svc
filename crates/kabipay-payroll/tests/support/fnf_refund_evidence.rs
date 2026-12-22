//! Evidence and command helpers for the owned FNF refund scenario.
use super::*;

pub(super) async fn return_cash(
    db: &DatabaseConnection,
    actor: &PayableAuthority,
    settlement: Uuid,
    amount: i64,
    date: chrono::NaiveDate,
    suffix: &str,
) -> Uuid {
    let tx = db.begin().await.unwrap();
    let id = kabipay_payables::reverse_settlement(
        &tx,
        actor,
        settlement,
        amount,
        &format!("fixture refund return {suffix}"),
        "Verified actual refund return",
        json!({"valueDate":date,"evidenceReference":"verified return evidence"}),
        &format!("fnf-refund-return-{suffix}"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

pub(super) async fn review_evidence(
    db: &DatabaseConnection,
    tenant: Uuid,
    fnf_id: Uuid,
    employee: Uuid,
) -> serde_json::Value {
    db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT jsonb_build_object('review',(SELECT to_jsonb(r) FROM fnf_financial_review r WHERE r.tenant_id=$1 AND r.fnf_id=$2),'stage',(SELECT to_jsonb(s) FROM fnf_review_stage s WHERE s.tenant_id=$1 AND s.fnf_id=$2),'events',COALESCE((SELECT jsonb_agg(to_jsonb(e) ORDER BY e.id) FROM fnf_review_event e WHERE e.tenant_id=$1 AND e.fnf_id=$2),'[]'::jsonb),'allocations',COALESCE((SELECT jsonb_agg(to_jsonb(a) ORDER BY a.id) FROM employee_liability_allocation a WHERE a.tenant_id=$1 AND a.employee_id=$3),'[]'::jsonb),'settlements',COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM employee_liability_settlement s JOIN employee_liability_allocation a ON a.tenant_id=s.tenant_id AND a.id=s.allocation_id WHERE a.tenant_id=$1 AND a.employee_id=$3),'[]'::jsonb),'payments',COALESCE((SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id) FROM employee_liability_payment p WHERE p.tenant_id=$1),'[]'::jsonb),'commands',COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.command_key) FROM employee_liability_command c WHERE c.tenant_id=$1),'[]'::jsonb),'loanState',COALESCE((SELECT jsonb_agg(to_jsonb(l) ORDER BY l.id) FROM loan_employee_state l WHERE l.tenant_id=$1 AND l.employee_id=$3),'[]'::jsonb)) AS snapshot", [tenant.into(), fnf_id.into(), employee.into()])).await.unwrap().unwrap().try_get("", "snapshot").unwrap()
}

pub(super) async fn cash_evidence(
    db: &DatabaseConnection,
    tenant: Uuid,
    ids: &[Uuid],
) -> serde_json::Value {
    db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT COALESCE(jsonb_agg(jsonb_build_object('settlement',to_jsonb(s),'payment',to_jsonb(p)) ORDER BY s.id),'[]'::jsonb) AS snapshot FROM employee_liability_settlement s JOIN employee_liability_payment p ON p.tenant_id=s.tenant_id AND p.id=s.payment_id WHERE s.tenant_id=$1 AND s.id IN (SELECT value::uuid FROM jsonb_array_elements_text($2::jsonb))", [tenant.into(),json!(ids).into()])).await.unwrap().unwrap().try_get("", "snapshot").unwrap()
}
