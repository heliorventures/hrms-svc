use super::{policy, statement_math, valuation_facts::Facts};
use chrono::{Datelike, NaiveDate};
use kabipay_common::{KabiPayError, KabiPayResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Kind {
    LeaveEncashment,
    Gratuity,
    Bonus,
    NoticeRecovery,
    OtherPayment,
    OtherRecovery,
}
impl Kind {
    pub fn wire(self) -> &'static str {
        match self {
            Self::LeaveEncashment => "LEAVE_ENCASHMENT",
            Self::Gratuity => "GRATUITY",
            Self::Bonus => "BONUS",
            Self::NoticeRecovery => "NOTICE_RECOVERY",
            Self::OtherPayment => "OTHER_PAYMENT",
            Self::OtherRecovery => "OTHER_RECOVERY",
        }
    }
    pub fn recovery(self) -> bool {
        matches!(self, Self::NoticeRecovery | Self::OtherRecovery)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub separation_id: Uuid,
    pub kind: Kind,
    pub basis_date: NaiveDate,
    pub source_key: String,
    pub salary_payslip_id: Option<Uuid>,
    pub leave_type_id: Option<Uuid>,
    pub half_days: i64,
    pub waived_notice_days: i64,
    pub waiver_reference: String,
    pub gross_minor: Option<i64>,
    pub taxable_minor: i64,
    pub exempt_minor: i64,
    pub withholding_minor: i64,
    pub other_setoff: bool,
    pub loan_setoff: bool,
    pub assessment_reference: String,
    pub source_evidence: Value,
    pub reason: String,
}
impl Request {
    pub fn key(&self) -> KabiPayResult<String> {
        let key = match self.kind {
            Kind::LeaveEncashment => self
                .leave_type_id
                .map_or_else(|| "NONE".into(), |id| format!("LEAVE:{id}")),
            Kind::Gratuity => "GRATUITY".into(),
            Kind::NoticeRecovery => "NOTICE".into(),
            Kind::Bonus => {
                let key = self.source_key.trim().to_uppercase();
                if !matches!(
                    key.as_str(),
                    "STATUTORY_BONUS" | "PERFORMANCE_BONUS" | "INCENTIVE"
                ) {
                    return Err(invalid(
                        "select the actual distinct bonus or incentive source identity",
                    ));
                }
                key
            }
            Kind::OtherPayment | Kind::OtherRecovery => {
                let key = self
                    .source_key
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_uppercase();
                if !(5..=160).contains(&key.chars().count()) {
                    return Err(invalid(
                        "record the unique business source reference for this other payment or recovery",
                    ));
                }
                key
            }
        };
        Ok(key)
    }
}
fn invalid(message: &str) -> KabiPayError {
    KabiPayError::Validation(message.into())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Amounts {
    pub gross_minor: i64,
    pub taxable_minor: i64,
    pub exempt_minor: i64,
    pub withholding_minor: i64,
    pub already_paid_minor: i64,
    pub other_setoff: bool,
    pub loan_setoff: bool,
    pub basis: Value,
    pub tax_evidence: Value,
}
fn rated(facts: &Facts, half_days: i64, divisor: i64) -> KabiPayResult<i64> {
    let rate = if half_days == 0 {
        facts.monthly_minor.unwrap_or(0)
    } else {
        facts.monthly_minor.ok_or_else(||invalid("an issued approved salary-rate basis is required for nonzero encashment or notice recovery"))?
    };
    statement_math::value_half_days(rate, half_days, divisor).map_err(invalid)
}
pub fn basis(
    request: &Request,
    facts: &Facts,
    policy: &policy::Version,
) -> KabiPayResult<(i64, Value)> {
    request.key()?;
    policy::evidence(&request.reason)?;
    policy::evidence(&request.assessment_reference)?;
    policy::evidence(
        request.source_evidence["document_reference"]
            .as_str()
            .unwrap_or(""),
    )?;
    if matches!(
        request.kind,
        Kind::Gratuity | Kind::Bonus | Kind::OtherPayment | Kind::OtherRecovery
    ) {
        policy::evidence(
            request.source_evidence["eligibility_decision"]
                .as_str()
                .unwrap_or(""),
        )?;
        policy::evidence(
            request.source_evidence["formula_reference"]
                .as_str()
                .unwrap_or(""),
        )?;
    }
    if request.kind == Kind::Gratuity
        && facts
            .date_of_joining
            .is_none_or(|date| date > facts.last_working_date)
    {
        return Err(invalid(
            "gratuity requires authoritative service dates and an evidenced eligibility assessment",
        ));
    }
    if request.separation_id != facts.separation_id
        || !request.source_evidence.is_object()
        || request
            .source_evidence
            .as_object()
            .is_none_or(|v| v.is_empty())
    {
        return Err(invalid(
            "bind actual source documents and the approved employee separation to this valuation",
        ));
    }
    if request.other_setoff && !policy.definition.allow_other_setoff
        || request.loan_setoff && !policy.definition.allow_loan_setoff
    {
        return Err(invalid(
            "the effective financial policy does not authorize this source's proposed set-off",
        ));
    }
    let mut basis =
        serde_json::json!({"request":request,"facts":facts,"source_key":request.key()?});
    let gross = match request.kind {
        Kind::LeaveEncashment => {
            if request.gross_minor.is_some()
                || request.half_days < 0
                || request.half_days > policy.definition.encashment_cap_half_days
            {
                return Err(invalid(
                    "leave encashment must use eligible whole/half days within the effective cap",
                ));
            }
            match &facts.leave {
                Some(leave) => {
                    if request.half_days > leave.available_half_days {
                        return Err(invalid(
                            "encashment exceeds this employee's actual unreserved entitlement",
                        ));
                    }
                    basis["balance_id"] = serde_json::json!(leave.balance_id);
                    basis["half_days"] = serde_json::json!(request.half_days);
                }
                None if request.half_days == 0
                    && (policy.definition.encashable_leave_types.is_empty()
                        || policy.definition.encashment_cap_half_days == 0) => {}
                None => {
                    return Err(invalid(
                        "an actual eligible leave balance is required; a manual day amount cannot substitute for entitlement",
                    ));
                }
            }
            rated(facts, request.half_days, policy.definition.divisor_days)?
        }
        Kind::NoticeRecovery => {
            if request.gross_minor.is_some() || request.leave_type_id.is_some() {
                return Err(invalid(
                    "notice recovery must derive from Employee contract, separation dates and an approved waiver",
                ));
            }
            let served = match facts.resignation_date {
                Some(date) => {
                    let days = (facts.last_working_date - date).num_days();
                    if days < 0 {
                        return Err(invalid(
                            "last working date precedes the authoritative resignation date",
                        ));
                    }
                    days + i64::from(policy.definition.notice_start == "RESIGNATION_DATE")
                }
                None if facts.notice_period_days == Some(0) => 0,
                None => return Err(invalid("the authoritative notice start date is unresolved")),
            };
            let waiver = if request.waived_notice_days > 0 {
                policy::evidence(&request.waiver_reference)?;
                true
            } else {
                false
            };
            let missing = statement_math::notice_shortfall(
                facts.notice_period_days.map(i64::from),
                served,
                request.waived_notice_days,
                waiver,
            )
            .map_err(invalid)?;
            basis["served_days"] = serde_json::json!(served);
            basis["required_days"] = serde_json::json!(facts.notice_period_days);
            basis["waived_days"] = serde_json::json!(request.waived_notice_days);
            basis["unserved_days"] = serde_json::json!(missing);
            rated(
                facts,
                missing
                    .checked_mul(2)
                    .ok_or_else(|| invalid("notice days overflow"))?,
                policy.definition.divisor_days,
            )?
        }
        _ => {
            if request.leave_type_id.is_some()
                || request.half_days != 0
                || request.waived_notice_days != 0
            {
                return Err(invalid(
                    "generic source valuations cannot import unrelated leave days or notice waivers",
                ));
            }
            request.gross_minor.ok_or_else(||invalid("enter an explicit evidenced gross valuation, including approved zero when applicable"))?
        }
    };
    Ok((gross, basis))
}

pub fn calculate(
    request: &Request,
    facts: &Facts,
    policy: &policy::Version,
) -> KabiPayResult<Amounts> {
    let (gross, basis) = basis(request, facts, policy)?;
    for amount in [
        gross,
        request.taxable_minor,
        request.exempt_minor,
        request.withholding_minor,
    ] {
        if !(0..=100_000_000_000_000_i64).contains(&amount) {
            return Err(invalid(
                "FNF money is outside the supported exact minor-unit range",
            ));
        }
    }
    if request.taxable_minor.checked_add(request.exempt_minor) != Some(gross)
        || request.withholding_minor > gross
    {
        return Err(invalid(
            "reviewed taxable and exempt values must equal the actual valuation, and withholding cannot exceed it",
        ));
    }
    if request.kind.recovery()
        && (request.taxable_minor != 0
            || request.withholding_minor != 0
            || request.loan_setoff
            || request.other_setoff)
    {
        return Err(invalid(
            "a recovery obligation cannot be presented as a new earning or another recovery funding source",
        ));
    }
    let fiscal_year = request.basis_date.year() - i32::from(request.basis_date.month() < 4);
    Ok(Amounts {
        gross_minor: gross,
        taxable_minor: request.taxable_minor,
        exempt_minor: request.exempt_minor,
        withholding_minor: request.withholding_minor,
        already_paid_minor: 0,
        other_setoff: request.other_setoff,
        loan_setoff: request.loan_setoff,
        basis,
        tax_evidence: serde_json::json!({"classification":"REVIEWED","jurisdiction":"IN","fiscal_year":fiscal_year,
            "assessment_reference":request.assessment_reference,"policy_revision":policy.revision,"policy_reference":policy.policy_reference,"legal_reference":policy.legal_reference}),
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Valuation {
    pub tenant_id: Uuid,
    pub id: Uuid,
    pub employee_id: Uuid,
    pub separation_id: Uuid,
    pub identity_id: Uuid,
    pub revision: i32,
    pub kind: Kind,
    pub policy_revision: i32,
    pub basis_date: NaiveDate,
    pub currency: String,
    pub source_version: String,
    #[serde(flatten)]
    pub amounts: Amounts,
    pub reason: String,
    pub created_by: Uuid,
}
