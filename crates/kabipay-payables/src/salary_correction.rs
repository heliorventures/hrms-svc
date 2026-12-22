//! Evidenced corrections preserve the original prepayment and issued application.
use crate::{salary_correction_split::{split, CorrectionPosition}, Action, PayableAuthority};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CorrectionRequest {
    pub employee_id: Uuid,
    pub prepayment_id: Uuid,
    pub kind: String,
    pub amount: String,
    pub value_date: chrono::NaiveDate,
    pub external_reference: String,
    pub evidence_reference: String,
    pub reason: String,
    pub command_key: String,
}

pub async fn correct(tx: &DatabaseTransaction, actor: &PayableAuthority, business_date: chrono::NaiveDate, mut request: CorrectionRequest) -> KabiPayResult<serde_json::Value> {
    actor.require(&[Action::PayrollPrepare])?;
    actor.revalidate(tx).await?;
    crate::store::lock(tx, actor.tenant()).await?;
    let user = actor.require_local_user()?;
    request.external_reference = crate::settlement::normalize_reference(&request.external_reference)?;
    request.reason = request.reason.trim().to_owned();
    request.evidence_reference = request.evidence_reference.trim().to_owned();
    crate::store::reason(&request.reason)?;
    if request.employee_id.is_nil() || request.prepayment_id.is_nil()
        || !matches!(request.kind.as_str(), "RETURNED_FUNDS" | "MISTAKEN_RECORD")
        || !(5..=2000).contains(&request.evidence_reference.chars().count()) {
        return Err(KabiPayError::Validation("salary correction requires its employee, kind and evidence".into()));
    }
    let amount = rust_decimal::Decimal::from_str_exact(&request.amount)
        .map_err(|_| KabiPayError::Validation("invalid salary correction amount".into()))?;
    let amount = crate::minor(amount)?;
    if amount <= 0 { return Err(KabiPayError::Validation("salary correction must be positive".into())); }
    let key = request.command_key.clone();
    if let Some(result) = crate::store::replay(tx, actor, "SALARY_PREPAYMENT_CORRECTION", &key, &request).await? { return Ok(result); }
    let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT p.amount_minor,p.payment_id,p.value_date,a.applied_minor,a.overpayment_liability_id,COALESCE((SELECT SUM(c.amount_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0)::bigint AS prior_total,COALESCE((SELECT SUM(c.amount_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id AND NOT c.applied),0)::bigint AS prior_unapplied,COALESCE((SELECT SUM(c.debt_cancelled_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0)::bigint AS cancelled,COALESCE((SELECT SUM(c.consumed_refund_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0)::bigint AS refunded,COALESCE((SELECT SUM(c.salary_reversed_minor) FROM employee_salary_prepayment_correction c WHERE c.tenant_id=p.tenant_id AND c.prepayment_id=p.id),0)::bigint AS reversed FROM employee_salary_prepayment p LEFT JOIN employee_salary_prepayment_application a ON a.tenant_id=p.tenant_id AND a.prepayment_id=p.id WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.id=$3 FOR UPDATE OF p",
        [actor.tenant().into(),request.employee_id.into(),request.prepayment_id.into()])).await?.ok_or_else(||KabiPayError::Forbidden("salary payment is unavailable for this employee".into()))?;
    let original: i64 = row.try_get("", "amount_minor")?;
    let prior: i64 = row.try_get("", "prior_total")?;
    let date: chrono::NaiveDate = row.try_get("", "value_date")?;
    if request.value_date < date || request.value_date > business_date || prior.checked_add(amount).is_none_or(|v| v > original) {
        return Err(KabiPayError::Validation("salary correction exceeds the recorded payment or predates it".into()));
    }
    let applied: Option<i64> = row.try_get("", "applied_minor")?;
    let mut debt_cancelled = 0;
    let mut consumed_refund = 0;
    let mut salary_reversed = 0;
    if let Some(applied_minor) = applied {
        let debt_id: Option<Uuid> = row.try_get("", "overpayment_liability_id")?;
        let counts=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT COALESCE(SUM(CASE WHEN state='TRANSFERRED' THEN amount_minor ELSE settled_minor-reversed_minor END),0)::bigint AS consumed,COALESCE(SUM(CASE WHEN state IN ('RESERVED','PAYMENT_HELD') THEN amount_minor-settled_minor ELSE 0 END),0)::bigint AS held FROM employee_liability_allocation WHERE tenant_id=$1 AND liability_id=$2",
            [actor.tenant().into(),debt_id.into()])).await?.ok_or_else(||KabiPayError::Internal("salary debt state unavailable".into()))?;
        let net_original = original.checked_sub(row.try_get::<i64>("", "prior_unapplied")?).ok_or_else(||KabiPayError::Internal("salary application is invalid".into()))?;
        let position = CorrectionPosition { original_minor: net_original, applied_salary_minor: applied_minor,
            original_debt_minor: net_original.checked_sub(applied_minor).ok_or_else(||KabiPayError::Internal("salary application is invalid".into()))?,
            prior_debt_cancelled_minor: row.try_get("", "cancelled")?, prior_consumed_refund_minor: row.try_get("", "refunded")?,
            prior_salary_reversed_minor: row.try_get("", "reversed")?, consumed_debt_minor: counts.try_get("", "consumed")?, pending_debt_minor: counts.try_get("", "held")? };
        let result = split(&position, amount)?;
        debt_cancelled = result.debt_cancelled_minor;
        consumed_refund = result.consumed_refund_minor;
        salary_reversed = result.salary_reversed_minor;
    }
    let correction = Uuid::new_v4();
    let reversal = (salary_reversed > 0).then(Uuid::new_v4);
    let refund = (consumed_refund > 0).then(Uuid::new_v4);
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO employee_salary_prepayment_correction(tenant_id,id,prepayment_id,employee_id,kind,amount_minor,value_date,external_reference,evidence_reference,reason,applied,debt_cancelled_minor,consumed_refund_minor,salary_reversed_minor,reversal_id,refund_liability_id,actor_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
        [actor.tenant().into(),correction.into(),request.prepayment_id.into(),request.employee_id.into(),request.kind.clone().into(),amount.into(),request.value_date.into(),request.external_reference.clone().into(),request.evidence_reference.clone().into(),request.reason.clone().into(),applied.is_some().into(),debt_cancelled.into(),consumed_refund.into(),salary_reversed.into(),reversal.into(),refund.into(),user.into()])).await?;
    if let Some(reversal_id) = reversal {
        let source=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT s.id,s.allocation_id,cash.account_reference FROM employee_liability_settlement s JOIN employee_liability_allocation a ON a.tenant_id=s.tenant_id AND a.id=s.allocation_id JOIN employee_liability_payment cash ON cash.tenant_id=s.tenant_id AND cash.id=s.payment_id JOIN employee_salary_prepayment_application app ON app.tenant_id=s.tenant_id AND app.prepayment_id=$3 JOIN employee_liability l ON l.tenant_id=a.tenant_id AND l.id=a.liability_id AND l.source_kind='PAYROLL' AND l.source_id=app.payslip_id WHERE s.tenant_id=$1 AND s.payment_id=$2 AND s.amount_minor>0 AND a.employee_id=$4 AND a.owner_kind='PAYROLL_DRAFT' AND a.owner_id=$3",
            [actor.tenant().into(),row.try_get::<Uuid>("", "payment_id")?.into(),request.prepayment_id.into(),request.employee_id.into()])).await?.ok_or_else(||KabiPayError::Conflict("original salary settlement requires reconciliation".into()))?;
        let payment = Uuid::new_v4();
        let evidence=serde_json::json!({"correction_id":correction,"kind":request.kind,"value_date":request.value_date,"evidence_reference":request.evidence_reference,"reason":request.reason});
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability_payment(id,tenant_id,account_reference,external_reference,kind,evidence,actor_id) VALUES($1,$2,$3,$4,'REVERSAL',$5,$6)",[payment.into(),actor.tenant().into(),source.try_get::<String>("", "account_reference")?.into(),request.external_reference.clone().into(),evidence.into(),user.into()])).await?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability_settlement(id,tenant_id,allocation_id,payment_id,amount_minor,reverses_settlement_id,actor_id) VALUES($1,$2,$3,$4,$5,$6,$7)",[reversal_id.into(),actor.tenant().into(),source.try_get::<Uuid>("", "allocation_id")?.into(),payment.into(),(-salary_reversed).into(),source.try_get::<Uuid>("", "id")?.into(),user.into()])).await?;
    }
    if let Some(refund_id) = refund {
        let evidence=serde_json::json!({"correction_id":correction,"prepayment_id":request.prepayment_id,"classification":"RETURN_OF_PREVIOUSLY_RECOVERED_NET_FUNDS"});
        let version=crate::store::hash(&evidence)?;
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by,authority_context) VALUES($1,$2,$3,'SALARY_PAYMENT_REFUND',$4,$5,'PAYABLE',$6,'INR',$7,$8,$9)",[refund_id.into(),actor.tenant().into(),request.employee_id.into(),correction.into(),version.into(),consumed_refund.into(),evidence.into(),user.into(),actor.context().into()])).await?;
    }
    let result=serde_json::json!({"id":correction,"employee_id":request.employee_id,"prepayment_id":request.prepayment_id,"amount_minor":amount,"debt_cancelled_minor":debt_cancelled,"consumed_refund_minor":consumed_refund,"salary_reversed_minor":salary_reversed,"refund_liability_id":refund,"reversal_id":reversal});
    crate::store::receipt(tx,actor,"SALARY_PREPAYMENT_CORRECTION",&key,&request,result.clone()).await?;
    Ok(result)
}
