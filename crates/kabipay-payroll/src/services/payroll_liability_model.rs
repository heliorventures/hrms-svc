use chrono::NaiveDate;
use kabipay_payables::{Reservation, tax::Decision};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewedClaim {
    pub expense_id: Uuid,
    pub reservation: Reservation,
    pub decision: Decision,
    pub taxable_minor: i64,
    pub exempt_minor: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewedPrepayment {
    pub id: Uuid,
    pub payment_id: Uuid,
    pub amount_minor: i64,
    pub value_date: NaiveDate,
    pub source_version: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewedAdjustment {
    pub adjustment_id: Uuid,
    pub reservation: Reservation,
    pub signed_minor: i64,
    pub evidence: serde_json::Value,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PayrollPayables {
    pub claims: Vec<ReviewedClaim>,
    pub prepayments: Vec<ReviewedPrepayment>,
    pub adjustments: Vec<ReviewedAdjustment>,
    pub reimbursement_minor: i64,
    pub taxable_reimbursement_minor: i64,
    pub lwp_refund_minor: i64,
    pub lwp_recovery_minor: i64,
    #[serde(default)]
    pub lwp_recovery_before_loans_minor: i64,
    #[serde(default)]
    pub protected_salary_minor:i64,
    #[serde(default)]
    pub liability_policy_revision:Option<i32>,
    pub face_minor: i64,
    pub already_paid_minor: i64,
    pub overpayment_minor: i64,
}
