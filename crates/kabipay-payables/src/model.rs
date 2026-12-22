use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OwnerKind {
    PayrollDraft,
    FnfDraft,
    FnfCash,
    SalaryPaymentRefund,
    BankBatch,
    ExpenseDirect,
}
impl OwnerKind {
    pub fn wire(self) -> &'static str {
        match self {
            Self::PayrollDraft => "PAYROLL_DRAFT",
            Self::FnfDraft => "FNF_DRAFT",
            Self::FnfCash => "FNF_CASH",
            Self::SalaryPaymentRefund => "SALARY_PAYMENT_REFUND",
            Self::BankBatch => "BANK_BATCH",
            Self::ExpenseDirect => "EXPENSE_DIRECT",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Owner {
    pub kind: OwnerKind,
    pub id: Uuid,
    pub revision: i32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Selection {
    pub liability_id: Uuid,
    pub employee_id: Uuid,
    pub source_version: String,
    pub amount_minor: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reservation {
    pub id: Uuid,
    pub liability_id: Uuid,
    pub employee_id: Uuid,
    pub source_version: String,
    pub amount_minor: i64,
    pub currency: String,
    pub expires_at: Option<DateTime<Utc>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Liability {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub employee_id: Uuid,
    pub source_kind: String,
    pub source_id: Uuid,
    pub source_version: String,
    pub direction: String,
    pub amount_minor: i64,
    pub currency: String,
    pub evidence: serde_json::Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaymentAmount {
    pub allocation_id: Uuid,
    pub amount_minor: i64,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConclusiveFailure {
    NeverSubmitted,
    Rejected,
    Cancelled,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GeneratedKind {
    Payroll,
    Fnf,
}
impl GeneratedKind {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Payroll => "PAYROLL",
            Self::Fnf => "FNF",
        }
    }
}
