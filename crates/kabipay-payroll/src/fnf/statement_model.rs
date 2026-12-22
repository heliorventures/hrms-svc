//! Frozen sources and exact minor-unit controls for an independently reviewed statement.
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{Owner, OwnerKind, Reservation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimAssessment {
    pub liability_id: Uuid,
    pub withholding_minor: i64,
    pub assessment_reference: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub version: i32,
    pub valuation_ids: Vec<Uuid>,
    pub liability_ids: Vec<Uuid>,
    pub claim_assessments: Vec<ClaimAssessment>,
    pub reason: String,
}
impl Request {
    pub fn validate(&self) -> KabiPayResult<()> {
        let ids = self
            .valuation_ids
            .iter()
            .chain(&self.liability_ids)
            .collect::<Vec<_>>();
        if self.version != 2
            || ids.len() > 2000
            || ids.iter().any(|id| id.is_nil())
            || ids
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != ids.len()
            || self.claim_assessments.len() > self.liability_ids.len()
        {
            return Err(KabiPayError::Validation(
                "select each authoritative FNF source once within the 2000-source limit".into(),
            ));
        }
        let mut assessed = std::collections::HashSet::new();
        for item in &self.claim_assessments {
            if !self.liability_ids.contains(&item.liability_id)
                || !assessed.insert(item.liability_id)
                || item.withholding_minor < 0
                || item.assessment_reference.trim().chars().count() < 5
            {
                return Err(KabiPayError::Validation("claim withholding requires one evidenced assessment of the selected actual source".into()));
            }
        }
        super::policy::evidence(&self.reason)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Line {
    pub kind: String,
    pub source_id: Uuid,
    pub source_version: String,
    pub liability_id: Uuid,
    pub direction: String,
    pub gross_minor: i64,
    pub already_paid_minor: i64,
    pub withholding_minor: i64,
    pub taxable_minor: i64,
    pub exempt_minor: i64,
    pub selected_minor: i64,
    pub prior_paid_minor: i64,
    pub prior_transferred_minor: i64,
    pub other_setoff: bool,
    pub loan_setoff: bool,
    pub approval_reference: String,
    pub evidence: Value,
    pub leave: Option<LeaveHold>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LeaveHold {
    pub id: Uuid,
    pub half_days: i64,
    pub quote: kabipay_leave::services::encashment::Quote,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Controls {
    pub gross_minor: i64,
    pub withholding_minor: i64,
    pub other_collected_minor: i64,
    pub other_outstanding_minor: i64,
    pub loan_capacity_minor: i64,
    pub loan_collected_minor: i64,
    pub loan_outstanding_minor: i64,
    pub cash_minor: i64,
}
impl From<&super::statement_math::Totals> for Controls {
    fn from(value: &super::statement_math::Totals) -> Self {
        Self {
            gross_minor: value.gross,
            withholding_minor: value.withholding,
            other_collected_minor: value.other_collected,
            other_outstanding_minor: value.other_outstanding,
            loan_capacity_minor: value.loan_capacity,
            loan_collected_minor: value.loan_collected,
            loan_outstanding_minor: value.loan_outstanding,
            cash_minor: value.employee_cash,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub owner_revision: i32,
    pub request_fingerprint: String,
    pub payables_fingerprint: String,
    pub policy: Value,
    pub sources: Vec<Line>,
    pub reservations: Vec<Reservation>,
    pub controls: Controls,
}
impl Snapshot {
    pub fn owner(&self, fnf: Uuid) -> Owner {
        Owner {
            kind: OwnerKind::FnfDraft,
            id: fnf,
            revision: self.owner_revision,
        }
    }
    pub fn reservation_ids(&self) -> Vec<Uuid> {
        self.reservations.iter().map(|r| r.id).collect()
    }
    pub fn leave_ids(&self) -> Vec<Uuid> {
        self.sources
            .iter()
            .filter_map(|line| line.leave.as_ref().map(|h| h.id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn claim_assessments_cannot_create_or_repeat_a_source() {
        let source = Uuid::new_v4();
        let mut request = Request {
            version: 2,
            valuation_ids: vec![],
            liability_ids: vec![source],
            claim_assessments: vec![ClaimAssessment {
                liability_id: source,
                withholding_minor: 0,
                assessment_reference: "reviewed zero withholding".into(),
            }],
            reason: "actual liabilities review".into(),
        };
        assert!(request.validate().is_ok());
        request
            .claim_assessments
            .push(request.claim_assessments[0].clone());
        assert!(request.validate().is_err());
        request.claim_assessments.truncate(1);
        request.claim_assessments[0].liability_id = Uuid::new_v4();
        assert!(request.validate().is_err());
    }
}
