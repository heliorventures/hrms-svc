//! Deterministic bank preparation CSV; no bank transport or payment side effects.
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    EmployeeCode,
    BeneficiaryName,
    BankName,
    AccountNumber,
    Ifsc,
    Amount,
    Currency,
    ValueDate,
    Reference,
    Narration,
    DebitAccount,
}

#[derive(Clone, Debug)]
pub struct Column {
    pub field: Field,
    pub heading: String,
}

#[derive(Clone, Debug)]
pub struct Template {
    pub columns: Vec<Column>,
    pub delimiter: u8,
    pub header: bool,
    pub bom: bool,
}

impl Default for Template {
    fn default() -> Self {
        let fields = [
            (Field::EmployeeCode, "employee_code"),
            (Field::BeneficiaryName, "beneficiary_name"),
            (Field::AccountNumber, "account_number"),
            (Field::Ifsc, "ifsc"),
            (Field::Amount, "amount_inr"),
            (Field::Currency, "currency"),
            (Field::ValueDate, "value_date"),
            (Field::Reference, "reference"),
        ];
        Self {
            columns: fields
                .into_iter()
                .map(|(field, heading)| Column {
                    field,
                    heading: heading.into(),
                })
                .collect(),
            delimiter: b',',
            header: true,
            bom: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Recipient {
    pub employee_code: String,
    pub beneficiary_name: String,
    pub bank_name: String,
    pub account_number: String,
    pub ifsc: String,
    pub amount_minor: i64,
    pub currency: String,
    pub value_date: String,
    pub reference: String,
    pub narration: String,
    pub debit_account: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CsvError(pub &'static str);
impl fmt::Display for CsvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for CsvError {}

fn safe_text(value: &str, required: bool) -> bool {
    let leading = value
        .trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
        .chars()
        .next();
    (!required || !value.trim().is_empty())
        && value.chars().count() <= 256
        && !value.chars().any(char::is_control)
        && !matches!(leading, Some('=' | '+' | '-' | '@'))
}

fn valid_account(value: &str) -> bool {
    (6..=34).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_date(value: &str) -> bool {
    if value.len() != 10 || !value.is_ascii() || &value[4..5] != "-" || &value[7..8] != "-" {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        value[..4].parse::<u32>(),
        value[5..7].parse::<u32>(),
        value[8..].parse::<u32>(),
    ) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    (1900..=2200).contains(&year) && day > 0 && day <= days
}

pub(crate) fn validate_template(template: &Template) -> Result<(), CsvError> {
    use std::collections::HashSet;
    if !matches!(template.delimiter, b',' | b';' | b'\t')
        || template.columns.is_empty()
        || template.columns.len() > 11
    {
        return Err(CsvError(
            "Choose comma, semicolon or tab and a nonempty bank column mapping",
        ));
    }
    let mut fields = HashSet::new();
    let mut headings = HashSet::new();
    for column in &template.columns {
        if !fields.insert(column.field)
            || !safe_text(&column.heading, true)
            || !headings.insert(column.heading.trim().to_uppercase())
        {
            return Err(CsvError("Bank columns and safe headings must be unique"));
        }
    }
    for field in [
        Field::BeneficiaryName,
        Field::AccountNumber,
        Field::Ifsc,
        Field::Amount,
        Field::Reference,
    ] {
        if !fields.contains(&field) {
            return Err(CsvError(
                "Bank mapping requires beneficiary, account, IFSC, amount and unique reference",
            ));
        }
    }
    Ok(())
}

fn validate_row(row: &Recipient, template: &Template) -> Result<(), CsvError> {
    let ifsc = row.ifsc.as_bytes();
    if !valid_account(&row.account_number)
        || ifsc.len() != 11
        || !ifsc[..4].iter().all(u8::is_ascii_uppercase)
        || ifsc[4] != b'0'
        || !ifsc[5..]
            .iter()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit())
    {
        return Err(CsvError(
            "Verify the beneficiary account and IFSC before preparing the bank file",
        ));
    }
    if row.amount_minor <= 0 || row.currency != "INR" || !valid_date(&row.value_date) {
        return Err(CsvError(
            "Bank preparation requires positive INR amounts and a valid value date",
        ));
    }
    for value in [&row.employee_code, &row.beneficiary_name, &row.reference] {
        if !safe_text(value, true) {
            return Err(CsvError(
                "Bank identity text is missing, unsafe or too long; correct its source",
            ));
        }
    }
    for value in [&row.bank_name, &row.narration] {
        if !safe_text(value, false) {
            return Err(CsvError(
                "Bank text contains unsupported controls or spreadsheet formula text",
            ));
        }
    }
    if template
        .columns
        .iter()
        .any(|column| column.field == Field::DebitAccount)
        && !valid_account(&row.debit_account)
    {
        return Err(CsvError(
            "This bank mapping requires a valid frozen debit account",
        ));
    }
    Ok(())
}

fn value(row: &Recipient, field: Field) -> String {
    match field {
        Field::EmployeeCode => row.employee_code.clone(),
        Field::BeneficiaryName => row.beneficiary_name.clone(),
        Field::BankName => row.bank_name.clone(),
        Field::AccountNumber => row.account_number.clone(),
        Field::Ifsc => row.ifsc.clone(),
        Field::Amount => format!("{}.{:02}", row.amount_minor / 100, row.amount_minor % 100),
        Field::Currency => row.currency.clone(),
        Field::ValueDate => row.value_date.clone(),
        Field::Reference => row.reference.clone(),
        Field::Narration => row.narration.clone(),
        Field::DebitAccount => row.debit_account.clone(),
    }
}

fn append_line(out: &mut String, values: impl IntoIterator<Item = String>, delimiter: u8) {
    for (index, value) in values.into_iter().enumerate() {
        if index > 0 {
            out.push(char::from(delimiter));
        }
        if value.contains(char::from(delimiter)) || value.contains('"') {
            out.push('"');
            out.push_str(&value.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(&value);
        }
    }
    out.push_str("\r\n");
}

pub fn serialize(template: &Template, rows: &[Recipient]) -> Result<Vec<u8>, CsvError> {
    validate_template(template)?;
    if rows.is_empty() || rows.len() > 50_000 {
        return Err(CsvError(
            "Select 1 to 50000 complete payment items; split larger batches explicitly",
        ));
    }
    let mut references = std::collections::HashSet::new();
    let mut total = 0_i64;
    for row in rows {
        validate_row(row, template)?;
        if !references.insert(row.reference.to_uppercase()) {
            return Err(CsvError("Each bank payment reference must be unique"));
        }
        total = total.checked_add(row.amount_minor).ok_or(CsvError(
            "Bank control total exceeds the supported amount range",
        ))?;
    }
    let mut out = String::new();
    if template.bom {
        out.push('\u{feff}');
    }
    if template.header {
        append_line(
            &mut out,
            template.columns.iter().map(|column| column.heading.clone()),
            template.delimiter,
        );
    }
    for row in rows {
        append_line(
            &mut out,
            template
                .columns
                .iter()
                .map(|column| value(row, column.field)),
            template.delimiter,
        );
    }
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row() -> Recipient {
        Recipient {
            employee_code: "EMP001".into(),
            beneficiary_name: "Demo, Person".into(),
            bank_name: "Demo bank".into(),
            account_number: "001234567890".into(),
            ifsc: "DEMO0123456".into(),
            amount_minor: 123450,
            currency: "INR".into(),
            value_date: "2026-12-31".into(),
            reference: "salary-001".into(),
            narration: "Salary".into(),
            debit_account: "009876543210".into(),
        }
    }
    #[test]
    fn preserves_bank_identifiers_quotes_and_two_decimal_amounts() {
        let file = String::from_utf8(serialize(&Template::default(), &[row()]).unwrap()).unwrap();
        assert!(file.contains("EMP001,\"Demo, Person\",001234567890,DEMO0123456,1234.50,INR,2026-12-31,salary-001\r\n"));
        assert!(!file.starts_with('\u{feff}'));
    }
    #[test]
    fn freezes_configured_order_delimiter_header_and_bom() {
        let mut template = Template::default();
        template.columns.reverse();
        template.delimiter = b';';
        template.header = false;
        template.bom = true;
        let file = String::from_utf8(serialize(&template, &[row()]).unwrap()).unwrap();
        assert!(file.starts_with("\u{feff}salary-001;2026-12-31;INR;1234.50;DEMO0123456;001234567890;Demo, Person;EMP001\r\n"));
    }
    #[test]
    fn rejects_unsafe_or_incomplete_rows_instead_of_skipping_or_mutating_them() {
        for invalid in ["=HYPERLINK(1)", "  +cmd", "@SUM(1)", "Bad\nName"] {
            let mut recipient = row();
            recipient.beneficiary_name = invalid.into();
            assert!(serialize(&Template::default(), &[recipient]).is_err());
        }
        let mut recipient = row();
        recipient.amount_minor = 0;
        assert!(serialize(&Template::default(), &[recipient]).is_err());
        recipient = row();
        recipient.account_number = "".into();
        assert!(serialize(&Template::default(), &[recipient]).is_err());
        recipient = row();
        recipient.currency = "USD".into();
        assert!(serialize(&Template::default(), &[recipient]).is_err());
        assert!(serialize(&Template::default(), &[row(), row()]).is_err());
    }
    #[test]
    fn rejects_invalid_templates_and_control_total_overflow() {
        let mut template = Template::default();
        template.columns.pop();
        assert!(serialize(&template, &[row()]).is_err());
        template = Template::default();
        template.columns.push(template.columns[0].clone());
        assert!(serialize(&template, &[row()]).is_err());
        let mut first = row();
        first.amount_minor = i64::MAX;
        let mut second = row();
        second.reference = "salary-002".into();
        second.employee_code = "EMP002".into();
        assert!(serialize(&Template::default(), &[first, second]).is_err());
    }

    #[test]
    fn rejects_invalid_dates_without_panicking_on_unicode() {
        for date in ["ééééé", "2026-02-30", "2025-02-29", "0000-01-01"] {
            let mut recipient=row(); recipient.value_date=date.into();
            assert!(serialize(&Template::default(),&[recipient]).is_err());
        }
        let mut recipient=row(); recipient.value_date="2028-02-29".into();
        assert!(serialize(&Template::default(),&[recipient]).is_ok());
    }
}
