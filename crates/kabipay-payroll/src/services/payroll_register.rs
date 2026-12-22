//! Stored-draft projections and complete review CSV share a single revision.
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterRow {
    pub employee_id: Uuid,
    pub employee: String,
    pub outcome: String,
    pub reason: Option<String>,
    pub values: BTreeMap<String, String>,
    pub evidence: serde_json::Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PayrollRegister {
    pub cycle_id: Uuid,
    pub revision: i32,
    pub fingerprint: String,
    pub register_fingerprint: String,
    pub period: String,
    pub approval_policy_revision: i32,
    pub currency: String,
    pub status: String,
    pub total_count: usize,
    pub offset: usize,
    pub rows: Vec<RegisterRow>,
    pub columns: Vec<String>,
    pub totals: BTreeMap<String, String>,
}
pub const MAX_EXPORT_ROWS: usize = 50_000;

pub fn project(draft: &super::payroll_draft::PayrollDraft) -> KabiPayResult<PayrollRegister> {
    if draft.employees.len() > MAX_EXPORT_ROWS {
        return Err(KabiPayError::Validation(
            "payroll muster exceeds the complete export limit; request a complete export job"
                .into(),
        ));
    }
    let rows = draft
        .employees
        .iter()
        .map(super::payroll_register_row::project)
        .collect::<KabiPayResult<Vec<_>>>()?;
    let mut totals = BTreeMap::<String, Decimal>::new();
    for row in &rows {
        for (key, value) in &row.values {
            *totals.entry(key.clone()).or_default() +=
                super::payroll_rules::amount(Some(value), key)?;
        }
    }
    let columns = totals.keys().cloned().collect();
    let period = if (1900..=2200).contains(&draft.year) && (1..=12).contains(&draft.month) { format!("{:04}-{:02}", draft.year, draft.month) } else { draft
        .employees
        .iter()
        .find_map(|employee| {
            employee
                .prepared
                .as_ref()
                .map(|prepared| format!("{:04}-{:02}", prepared.input.year, prepared.input.month))
        })
        .unwrap_or_default() };
    Ok(PayrollRegister {
        cycle_id: draft.cycle_id,
        revision: draft.revision,
        fingerprint: draft.fingerprint.clone(),
        register_fingerprint: super::payroll_approval::register_fingerprint(draft)?,
        period,
        approval_policy_revision: draft.review.as_ref().map_or(0, |r| r.policy_revision),
        currency: "INR".into(),
        status: draft
            .review
            .as_ref()
            .map(|r| r.status.clone())
            .unwrap_or_else(|| "DRAFT".into()),
        total_count: rows.len(),
        offset: 0,
        rows,
        columns,
        totals: totals
            .into_iter()
            .map(|(key, amount)| (key, super::payroll_rules::money(amount).to_string()))
            .collect(),
    })
}

pub fn page(
    mut register: PayrollRegister,
    offset: usize,
    limit: usize,
) -> KabiPayResult<PayrollRegister> {
    if limit == 0 || limit > 200 || offset > register.total_count {
        return Err(KabiPayError::Validation(
            "register page requires a valid offset and limit from 1 to 200".into(),
        ));
    }
    register.rows = register.rows.into_iter().skip(offset).take(limit).collect();
    register.offset = offset;
    Ok(register)
}

pub fn csv(register: &PayrollRegister) -> KabiPayResult<String> {
    if register.offset != 0
        || register.rows.len() != register.total_count
        || register.total_count > MAX_EXPORT_ROWS
    {
        return Err(KabiPayError::Validation("complete salary muster is unavailable; a paged or truncated register cannot be exported".into()));
    }
    let mut lines = vec![
        vec![
            "Salary muster".to_owned(),
            register.period.clone(),
            register.cycle_id.to_string(),
            format!("Revision {}", register.revision),
            register.fingerprint.clone(),
            register.register_fingerprint.clone(),
            register.currency.clone(),
            register.status.clone(),
            format!(
                "Approval policy revision {}",
                register.approval_policy_revision
            ),
        ]
        .iter()
        .map(|s| text_cell(s))
        .collect::<Vec<_>>()
        .join(","),
    ];
    let mut header = vec![
        "Employee ID".into(),
        "Employee / code".into(),
        "Outcome".into(),
        "Reason".into(),
    ];
    header.extend(register.columns.clone());
    header.push("Calculation source / policy / loan / tax evidence".into());
    lines.push(
        header
            .iter()
            .map(|s| text_cell(s))
            .collect::<Vec<_>>()
            .join(","),
    );
    for row in &register.rows {
        let mut fields = vec![
            text_cell(&row.employee_id.to_string()),
            text_cell(&row.employee),
            text_cell(&row.outcome),
            text_cell(row.reason.as_deref().unwrap_or("")),
        ];
        for key in &register.columns {
            fields.push(numeric_cell(row.values.get(key).map(String::as_str))?);
        }
        fields.push(text_cell(&row.evidence.to_string()));
        lines.push(fields.join(","));
    }
    let mut total = vec![
        text_cell("TOTAL"),
        text_cell(&format!("{} employees", register.total_count)),
        text_cell(""),
        text_cell(""),
    ];
    for key in &register.columns {
        total.push(numeric_cell(register.totals.get(key).map(String::as_str))?);
    }
    total.push(text_cell(""));
    lines.push(total.join(","));
    Ok(format!("{}\r\n", lines.join("\r\n")))
}

fn numeric_cell(value: Option<&str>) -> KabiPayResult<String> {
    value
        .map(|raw| {
            super::payroll_rules::amount(Some(raw), "register amount")
                .map(|amount| format!("\"{}\"", super::payroll_rules::money(amount)))
        })
        .unwrap_or_else(|| Ok("\"\"".into()))
}

pub fn text_cell(raw: &str) -> String {
    let normalized =
        raw.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{feff}');
    let prefix =
        if normalized.starts_with(['=', '+', '-', '@']) || raw.starts_with(['\t', '\r', '\n']) {
            "'"
        } else {
            ""
        };
    format!("\"{prefix}{}\"", raw.replace('"', "\"\""))
}

#[cfg(test)]
#[path = "payroll_register_tests.rs"]
mod projection_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_page_cannot_be_downloaded_as_the_complete_register() {
        let register = PayrollRegister {
            cycle_id: Uuid::new_v4(),
            revision: 1,
            fingerprint: "stored".into(),
            register_fingerprint: "stored-register".into(),
            period: "2026-12".into(),
            approval_policy_revision: 0,
            currency: "INR".into(),
            status: "DRAFT".into(),
            total_count: 2,
            offset: 0,
            rows: vec![],
            columns: vec![],
            totals: BTreeMap::new(),
        };
        assert!(csv(&register).is_err());
    }
    #[test]
    fn spreadsheet_formula_text_is_neutralized_including_leading_whitespace() {
        for value in ["=HYPERLINK(1)", " +1", "\t-1", "@SUM(A1)", "\r=1"] {
            assert!(text_cell(value).starts_with("\"'"), "{value:?}");
        }
    }
}
