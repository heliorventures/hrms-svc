//! Locked, deterministic evidence for one complete historical correction.
use super::{
    history_correction::Review,
    policy_history::{self, CorrectionBalance, ExpiryMode},
};
use chrono::{Datelike, NaiveDate};
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub(crate) fn sql(text: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, text, values)
}
pub(crate) fn invalid(message: &str) -> KabiPayError {
    KabiPayError::Validation(message.into())
}
pub(crate) fn field<T: serde::de::DeserializeOwned>(value: &Value, name: &str) -> KabiPayResult<T> {
    serde_json::from_value(value[name].clone())
        .map_err(|_| invalid("historical evidence is invalid; review source records"))
}
fn require_closed_obligations(balance: &Value, close: &Value, held: Decimal) -> KabiPayResult<()> {
    let current = field::<Decimal>(balance, "used_days")?
        + field::<Decimal>(balance, "pending_days")?
        + field::<Decimal>(balance, "encashed_days")?;
    let reviewed = field::<Decimal>(close, "used")?
        + field::<Decimal>(close, "reserved")?
        + field::<Decimal>(close, "encashed")?;
    if current != reviewed || held > Decimal::ZERO {
        return Err(invalid(
            "closed-year consumption or active holds changed; review the year close before replaying carry",
        ));
    }
    Ok(())
}
pub(crate) async fn require_admin(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
) -> KabiPayResult<()> {
    let row=tx.query_one(sql(r#"SELECT u.id FROM "user" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope ps ON ps.tenant_id=u.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE u.tenant_id=$1 AND u.id=$2 AND u.is_active AND NOT u.is_deleted AND p.resource='leave' AND p.action='manage' AND ps.scope_type='ALL' LIMIT 1 FOR SHARE OF u,ur,r,rp,p,ps"#,vec![tenant.into(),actor.into()])).await?;
    if row.is_none() {
        return Err(KabiPayError::Forbidden(
            "current leave administration authority is required".into(),
        ));
    }
    Ok(())
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Selection {
    pub original: Uuid,
    pub correction: Uuid,
    pub effective_from: NaiveDate,
    pub values: Value,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Plan {
    pub employee_id: Uuid,
    pub leave_type_id: Uuid,
    pub case_id: Uuid,
    pub confirmation_revision: i32,
    pub joining: NaiveDate,
    pub confirmation: NaiveDate,
    pub requested_policy_corrections: Vec<Uuid>,
    pub policies: Vec<Selection>,
    pub years: Vec<Year>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Period {
    pub start: NaiveDate,
    pub policy: Uuid,
    pub correction: Option<Uuid>,
    pub before: Decimal,
    pub after: Decimal,
    pub source: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Year {
    pub year: i32,
    pub as_of: NaiveDate,
    pub earned: Decimal,
    pub expired: Decimal,
    pub carried: Decimal,
    pub released: Decimal,
    pub expiry_mode: String,
    pub entitlement_delta: Decimal,
    pub carry_delta: Decimal,
    pub incoming_carry: Decimal,
    pub before_balance: Value,
    pub after_balance: Value,
    pub enrollment: Value,
    pub held: Decimal,
    pub close: Option<Value>,
    pub reconciliation: Value,
    pub policy: Uuid,
    pub correction: Option<Uuid>,
    pub periods: Vec<Period>,
}
async fn selections(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    input: &Review<'_>,
) -> KabiPayResult<Vec<Selection>> {
    let mut selected = BTreeMap::new();
    let rows=tx.query_all(sql("SELECT DISTINCT ON (p.original_version_id) p.original_version_id,p.corrected_policy_id,v.effective_from,to_jsonb(c) AS values FROM leave_history_correction_policy p JOIN leave_history_correction b ON b.tenant_id=p.tenant_id AND b.id=p.correction_id JOIN leave_policy_history_correction c ON c.tenant_id=p.tenant_id AND c.id=p.corrected_policy_id JOIN leave_policy_effective_version v ON v.tenant_id=p.tenant_id AND v.id=p.original_version_id WHERE b.tenant_id=$1 AND b.employee_id=$2 AND b.leave_type_id=$3 ORDER BY p.original_version_id,c.revision DESC",vec![tenant.into(),input.employee.into(),input.leave_type.into()])).await?;
    for row in rows {
        let original = row.try_get("", "original_version_id")?;
        selected.insert(
            original,
            Selection {
                original,
                correction: row.try_get("", "corrected_policy_id")?,
                effective_from: row.try_get("", "effective_from")?,
                values: row.try_get("", "values")?,
            },
        );
    }
    let mut requested = std::collections::HashSet::new();
    for id in input.policy_corrections {
        let row=tx.query_one(sql("SELECT c.original_version_id,v.effective_from,to_jsonb(c) AS values FROM leave_policy_history_correction c JOIN leave_policy_effective_version v ON v.tenant_id=c.tenant_id AND v.id=c.original_version_id WHERE c.tenant_id=$1 AND c.leave_type_id=$2 AND c.id=$3 AND NOT EXISTS(SELECT 1 FROM leave_policy_history_correction n WHERE n.tenant_id=c.tenant_id AND n.original_version_id=c.original_version_id AND n.revision>c.revision) FOR SHARE OF v",vec![tenant.into(),input.leave_type.into(),(*id).into()])).await?.ok_or_else(||invalid("select the current reviewed policy correction"))?;
        let original: Uuid = row.try_get("", "original_version_id")?;
        if !requested.insert(original) {
            return Err(invalid("select each policy version only once"));
        }
        selected.insert(
            original,
            Selection {
                original,
                correction: *id,
                effective_from: row.try_get("", "effective_from")?,
                values: row.try_get("", "values")?,
            },
        );
    }
    Ok(selected.into_values().collect())
}

pub(crate) async fn build(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    input: &Review<'_>,
) -> KabiPayResult<Plan> {
    let row=tx.query_one(sql("SELECT e.date_of_joining,e.confirmation_date,e.probation_revision,c.id AS case_id FROM employee e JOIN probation_case_revision c ON c.tenant_id=e.tenant_id AND c.employee_id=e.id AND c.state='CONFIRMED' AND c.confirmation_date=e.confirmation_date AND c.joining_date=e.date_of_joining JOIN probation_outcome_event o ON o.tenant_id=c.tenant_id AND o.case_revision_id=c.id AND o.confirmation_revision=e.probation_revision AND o.release_status='COMPLETED' WHERE e.tenant_id=$1 AND e.id=$2 AND NOT e.is_deleted AND e.probation_classification='REQUIRED' AND e.confirmation_provenance='HR_CONFIRMED' ORDER BY c.revision DESC LIMIT 1 FOR UPDATE OF e",vec![tenant.into(),input.employee.into()])).await?.ok_or_else(||invalid("a completed confirmation release with unchanged employee facts is required"))?;
    let joining: NaiveDate = row.try_get("", "date_of_joining")?;
    let confirmation: NaiveDate = row.try_get("", "confirmation_date")?;
    let revision: i32 = row.try_get("", "probation_revision")?;
    let case: Uuid = row.try_get("", "case_id")?;
    let policies = selections(tx, tenant, input).await?;
    if policies.is_empty() {
        return Err(invalid("select a reviewed policy correction"));
    }
    // Same lock order as the accrual consumer: employee, policies/type, balances.
    tx.query_all(sql("SELECT p.id FROM leave_policy p JOIN leave_type t ON t.tenant_id=p.tenant_id AND t.id=p.leave_type_id WHERE p.tenant_id=$1 AND p.leave_type_id=$2 AND t.is_paid AND NOT t.is_deleted AND upper(t.code)<>'COMP_OFF' ORDER BY p.id FOR UPDATE OF p,t",vec![tenant.into(),input.leave_type.into()])).await?;
    let records=tx.query_all(sql("SELECT DISTINCT ON (earning_year) to_jsonb(r) AS data FROM probation_release_reconciliation r WHERE tenant_id=$1 AND employee_id=$2 AND case_revision_id=$3 AND leave_type_id=$4 ORDER BY earning_year,revision DESC",vec![tenant.into(),input.employee.into(),case.into(),input.leave_type.into()])).await?;
    if records.is_empty() || records.len() > 200 {
        return Err(invalid(
            "complete historical reconciliation requires review",
        ));
    }
    let last_record: Value = records
        .last()
        .ok_or_else(|| invalid("historical reconciliation is missing"))?
        .try_get("", "data")?;
    let last_year: i32 = field(&last_record, "earning_year")?;
    let last_as_of: NaiveDate = field(&last_record, "as_of")?;
    if policies.iter().any(|p| p.effective_from > last_as_of) {
        return Err(invalid(
            "policy correction lies outside this released history",
        ));
    }
    let mut years = Vec::with_capacity(records.len());
    let mut incoming = None;
    let mut previous_carried = None;
    for record in records {
        let reconciliation: Value = record.try_get("", "data")?;
        let year: i32 = field(&reconciliation, "earning_year")?;
        if year != joining.year() + years.len() as i32 {
            return Err(invalid("every historical year must be reviewed in order"));
        }
        let as_of: NaiveDate = field(&reconciliation, "as_of")?;
        let last=tx.query_one(sql("SELECT max(period_start) AS date FROM leave_accrual_period WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND extract(year FROM period_start)=$4",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.into()])).await?.ok_or_else(||invalid("posted periods require review"))?.try_get::<Option<NaiveDate>>("","date")?;
        let through = last.map_or(as_of, |date| date.max(as_of));
        let is_closed = year < last_year;
        if is_closed && (as_of.month() != 12 || as_of.day() != 31) {
            return Err(invalid(
                "closed-year reconciliation requires its year-end boundary",
            ));
        }
        let close = if is_closed {
            Some(tx.query_one(sql("SELECT to_jsonb(e) AS data FROM leave_accrual_year_close_evidence e WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND earning_year=$4 ORDER BY revision DESC LIMIT 1",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.into()])).await?.ok_or_else(||invalid("year-close obligations require review"))?.try_get::<Value>("","data")?)
        } else {
            None
        };
        let policy=tx.query_one(sql("SELECT to_jsonb(v) AS data FROM leave_policy_effective_version v WHERE tenant_id=$1 AND leave_type_id=$2 AND effective_from<=$3 ORDER BY effective_from DESC LIMIT 1",vec![tenant.into(),input.leave_type.into(),through.into()])).await?.ok_or_else(||invalid("effective policy history requires review"))?.try_get::<Value>("","data")?;
        let policy_id: Uuid = field(&policy, "id")?;
        let correction = policies.iter().find(|p| p.original == policy_id);
        let settings = correction.map_or(&policy, |p| &p.values);
        let pairs: Vec<_> = policies
            .iter()
            .filter(|p| p.effective_from <= through)
            .map(|p| (p.original, p.correction))
            .collect();
        let targets = policy_history::load_corrected_periods(
            tx,
            tenant,
            input.leave_type,
            joining,
            through,
            year,
            &pairs,
        )
        .await?;
        let mut periods = Vec::with_capacity(targets.len());
        let mut earned = Decimal::ZERO;
        let mut entitlement_delta = Decimal::ZERO;
        for target in targets {
            let prior=tx.query_one(sql("SELECT p.source,p.confirmation_revision,e.policy_version_id,p.days+COALESCE((SELECT SUM(a.delta) FROM leave_accrual_adjustment a WHERE a.tenant_id=p.tenant_id AND a.employee_id=p.employee_id AND a.leave_type_id=p.leave_type_id AND a.period_start=p.period_start),0) AS credited FROM leave_accrual_period p JOIN leave_accrual_period_policy_evidence e USING(tenant_id,employee_id,leave_type_id,period_start) WHERE p.tenant_id=$1 AND p.employee_id=$2 AND p.leave_type_id=$3 AND p.period_start=$4 FOR UPDATE OF p",vec![tenant.into(),input.employee.into(),input.leave_type.into(),target.start.into()])).await?.ok_or_else(||invalid("every posted period needs reviewed policy attribution"))?;
            let before: Decimal = prior.try_get("", "credited")?;
            let source: String = prior.try_get("", "source")?;
            if prior.try_get::<Uuid>("", "policy_version_id")? != target.policy_version_id
                || prior.try_get::<i32>("", "confirmation_revision")? != revision
                || (source != "POSTED" && before != target.earned)
            {
                return Err(invalid(
                    "imported baseline or period attribution needs separate review",
                ));
            }
            entitlement_delta += target.earned - before;
            earned += target.earned;
            periods.push(Period {
                start: target.start,
                policy: target.policy_version_id,
                correction: policies
                    .iter()
                    .find(|p| p.original == target.policy_version_id)
                    .map(|p| p.correction),
                before,
                after: target.earned,
                source,
            });
        }
        let balance=tx.query_one(sql("SELECT to_jsonb(b) AS data,COALESCE((SELECT SUM(days) FROM leave_encashment_reservation h WHERE h.tenant_id=b.tenant_id AND h.balance_id=b.id AND h.state='RESERVED' AND h.expires_at>NOW()),0) AS held FROM leave_balance b WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4 FOR UPDATE OF b",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.into()])).await?.ok_or_else(||invalid("every historical balance requires review"))?;
        let before_balance: Value = balance.try_get("", "data")?;
        let held: Decimal = balance.try_get("", "held")?;
        if let Some(evidence) = &close {
            require_closed_obligations(&before_balance, evidence, held)?;
        }
        let enrollment=tx.query_one(sql("SELECT to_jsonb(e) AS data FROM leave_accrual_enrollment e WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.into()])).await?.ok_or_else(||invalid("historical opening requires review"))?.try_get::<Value>("","data")?;
        let before_carry: Decimal = field(&before_balance, "carried_forward_days")?;
        let first_opening = match &close {
            Some(evidence) => field::<Decimal>(evidence, "opening_carry")?,
            None => before_carry,
        };
        let opening = incoming.unwrap_or(first_opening);
        if previous_carried.unwrap_or(first_opening) != before_carry {
            return Err(invalid(
                "balance carry no longer matches its prior reviewed close",
            ));
        }
        let carry_delta = if incoming.is_some() {
            opening - before_carry
        } else {
            Decimal::ZERO
        };
        let expiry_mode: String = field(settings, "expiry_mode")?;
        let (expired, carried, released) = if let Some(evidence) = &close {
            let transfer=tx.query_one(sql("SELECT automated_days FROM leave_carry_transfer WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND source_year=$4 FOR UPDATE",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.into()])).await?.ok_or_else(||invalid("existing carry attribution requires review"))?;
            if transfer.try_get::<Decimal>("", "automated_days")?
                != field::<Decimal>(&reconciliation, "released")?
            {
                return Err(invalid(
                    "carry attribution differs from its reviewed reconciliation",
                ));
            }
            if field::<Uuid>(evidence, "policy_version_id")? != policy_id {
                return Err(invalid("year-end policy attribution requires review"));
            }
            let mode = if expiry_mode == "STANDARD" {
                ExpiryMode::Standard
            } else {
                ExpiryMode::ConfirmationDelayed
            };
            let result = policy_history::reconcile_year(
                earned,
                opening,
                field(evidence, "used")?,
                field::<Decimal>(evidence, "reserved")? + field::<Decimal>(evidence, "encashed")?,
                Decimal::ZERO,
                field(settings, "carry_enabled")?,
                field(settings, "max_carry_days")?,
                mode,
                confirmation,
                year,
            )?;
            let baseline=tx.query_one(sql("SELECT baseline_prior_carry FROM leave_accrual_enrollment WHERE tenant_id=$1 AND employee_id=$2 AND leave_type_id=$3 AND year=$4+1",vec![tenant.into(),input.employee.into(),input.leave_type.into(),year.into()])).await?.ok_or_else(||invalid("destination baseline requires review"))?.try_get::<Decimal>("","baseline_prior_carry")?;
            if baseline > result.carried {
                return Err(invalid("reviewed opening exceeds corrected carry"));
            }
            incoming = Some(result.carried);
            (result.expired, result.carried, result.carried - baseline)
        } else {
            (Decimal::ZERO, Decimal::ZERO, earned)
        };
        let checked = CorrectionBalance {
            entitled: field(&before_balance, "entitled_days")?,
            carried: before_carry,
            used: field(&before_balance, "used_days")?,
            pending: field(&before_balance, "pending_days")?,
            encashed: field(&before_balance, "encashed_days")?,
            available: field(&before_balance, "balance_days")?,
            held,
        };
        let available = checked.corrected(entitlement_delta, carry_delta)?;
        let mut after_balance = before_balance.clone();
        after_balance["entitled_days"] =
            serde_json::json!((checked.entitled + entitlement_delta).to_string());
        after_balance["carried_forward_days"] =
            serde_json::json!((before_carry + carry_delta).to_string());
        after_balance["balance_days"] = serde_json::json!(available.to_string());
        previous_carried = Some(field::<Decimal>(&reconciliation, "carried")?);
        years.push(Year {
            year,
            as_of: through,
            earned,
            expired,
            carried,
            released,
            expiry_mode,
            entitlement_delta,
            carry_delta,
            incoming_carry: opening,
            before_balance,
            after_balance,
            enrollment,
            held: checked.held,
            close,
            reconciliation,
            policy: policy_id,
            correction: correction.map(|p| p.correction),
            periods,
        });
    }
    if years.last().is_some_and(|y| y.close.is_some()) {
        return Err(invalid(
            "the full chain must include its final destination year",
        ));
    }
    let mut requested_policy_corrections = input.policy_corrections.to_vec();
    requested_policy_corrections.sort_unstable();
    Ok(Plan {
        employee_id: input.employee,
        leave_type_id: input.leave_type,
        case_id: case,
        confirmation_revision: revision,
        joining,
        confirmation,
        requested_policy_corrections,
        policies,
        years,
    })
}
