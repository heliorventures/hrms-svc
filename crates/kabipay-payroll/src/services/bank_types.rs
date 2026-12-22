use super::bank_csv;
use kabipay_common::{KabiPayError, KabiPayResult};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileColumn {
    pub field: String,
    pub heading: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileDefinition {
    pub columns: Vec<FileColumn>,
    pub delimiter: String,
    pub header: bool,
    pub bom: bool,
    #[serde(default)]
    pub debit_account: String,
}
impl FileDefinition {
    pub fn template(&self) -> KabiPayResult<bank_csv::Template> {
        let delimiter = match self.delimiter.as_str() {
            "," => b',',
            ";" => b';',
            "\t" => b'\t',
            _ => {
                return Err(KabiPayError::Validation(
                    "Bank delimiter must be comma, semicolon or tab".into(),
                ))
            }
        };
        let columns = self
            .columns
            .iter()
            .map(|column| {
                let field = match column.field.as_str() {
                    "employeeCode" => bank_csv::Field::EmployeeCode,
                    "beneficiaryName" => bank_csv::Field::BeneficiaryName,
                    "bankName" => bank_csv::Field::BankName,
                    "accountNumber" => bank_csv::Field::AccountNumber,
                    "ifsc" => bank_csv::Field::Ifsc,
                    "amount" => bank_csv::Field::Amount,
                    "currency" => bank_csv::Field::Currency,
                    "valueDate" => bank_csv::Field::ValueDate,
                    "reference" => bank_csv::Field::Reference,
                    "narration" => bank_csv::Field::Narration,
                    "debitAccount" => bank_csv::Field::DebitAccount,
                    _ => return Err(KabiPayError::Validation("Unknown bank CSV field".into())),
                };
                Ok(bank_csv::Column {
                    field,
                    heading: column.heading.clone(),
                })
            })
            .collect::<KabiPayResult<Vec<_>>>()?;
        let template = bank_csv::Template {
            columns,
            delimiter,
            header: self.header,
            bom: self.bom,
        };
        bank_csv::validate_template(&template)
            .map_err(|error| KabiPayError::Validation(error.to_string()))?;
        if self.debit_account.len() > 34
            || !self.debit_account.bytes().all(|ch| ch.is_ascii_digit())
            || (self
                .columns
                .iter()
                .any(|column| column.field == "debitAccount")
                && self.debit_account.len() < 6)
        {
            return Err(KabiPayError::Validation(
                "Debit account must contain 6 to 34 digits when included in the CSV".into(),
            ));
        }
        Ok(template)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveTemplate {
    pub request_id: Uuid,
    pub template_id: Option<Uuid>,
    pub expected_revision: i32,
    pub name: String,
    pub enabled: bool,
    pub definition: FileDefinition,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchSelection {
    pub liability_id: Uuid,
    pub employee_id: Uuid,
    pub source_version: String,
    pub amount: String,
    pub bank_id: Uuid,
    pub bank_updated_at: chrono::DateTime<chrono::Utc>,
    pub beneficiary_name: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepareBatch {
    pub request_id: Uuid,
    pub template_id: Uuid,
    pub template_revision: i32,
    pub month: i32,
    pub year: i32,
    pub value_date: chrono::NaiveDate,
    pub selections: Vec<BatchSelection>,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconcileBatch {
    pub request_id: Uuid,
    pub batch_id: Uuid,
    pub item_id: Uuid,
    pub outcome: String,
    pub amount: Option<String>,
    pub external_reference: Option<String>,
    pub account_reference: Option<String>,
    pub reason: String,
    pub evidence: serde_json::Value,
}
