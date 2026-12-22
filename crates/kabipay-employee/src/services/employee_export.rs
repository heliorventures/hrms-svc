//! A bounded, complete core-HR export from one PostgreSQL statement snapshot.
use chrono::{DateTime, Utc};
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use uuid::Uuid;

const MAX_ROWS: usize = 100_000;
const MAX_CSV_BYTES: usize = 64 * 1024 * 1024;
const COLUMNS: [(&str, &str); 17] = [
    ("employee_id", "Employee ID"),
    ("employee_code", "Employee code"),
    ("first_name", "First name"),
    ("last_name", "Last name"),
    ("email", "Work email"),
    ("username", "Username"),
    ("phone", "Phone"),
    ("status", "Status"),
    ("employment_type", "Employment type"),
    ("joining_date", "Joining date"),
    ("probation_end", "Planned probation end"),
    ("confirmation_date", "Confirmation date"),
    ("department", "Department"),
    ("designation", "Designation"),
    ("location", "Location"),
    ("cost_center", "Cost center"),
    ("manager", "Reporting manager"),
];

pub struct EmployeeCoreExport {
    pub csv: String,
    pub row_count: i32,
    pub generated_at: DateTime<Utc>,
}

fn csv_cell(value: &str) -> String {
    let significant = value
        .trim_start_matches(|ch: char| ch.is_whitespace() || ch.is_control() || ch == '\u{feff}');
    let prefix = if significant.starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", value.replace('"', "\"\""))
}

fn append_row(csv: &mut String, values: &[String]) -> KabiPayResult<()> {
    let row = values
        .iter()
        .map(|value| csv_cell(value))
        .collect::<Vec<_>>()
        .join(",");
    if csv.len().saturating_add(row.len()).saturating_add(2) > MAX_CSV_BYTES {
        return Err(KabiPayError::Validation(
            "employee export exceeds the 64 MiB download limit; contact support for a complete bulk export".into(),
        ));
    }
    csv.push_str(&row);
    csv.push_str("\r\n");
    Ok(())
}

pub async fn export(db: &impl ConnectionTrait, tenant: Uuid) -> KabiPayResult<EmployeeCoreExport> {
    // All employee statuses, including terminated/inactive, are included. Deleted records are not.
    // One statement means the employee, login and organization labels cannot come from different pages/snapshots.
    let rows = db.query_all(Statement::from_sql_and_values(DbBackend::Postgres, r#"
        SELECT e.id::text AS employee_id,e.employee_code,e.first_name,e.last_name,
          COALESCE(u.email,'') AS email,COALESCE(u.username,'') AS username,
          COALESCE(e.personal_phone,'') AS phone,e.status,COALESCE(e.employment_type,'') AS employment_type,
          e.date_of_joining::text AS joining_date,COALESCE(e.probation_end_date::text,'') AS probation_end,
          COALESCE(e.confirmation_date::text,'') AS confirmation_date,
          COALESCE(d.name,'') AS department,COALESCE(g.title,'') AS designation,
          COALESCE(l.name,'') AS location,COALESCE(c.name,'') AS cost_center,
          CASE WHEN organization_reporting_owned($1) THEN COALESCE(m.manager_name,'')
               ELSE COALESCE(trim(concat_ws(' ',legacy.first_name,legacy.last_name)),'') END AS manager,
          m.relationship_count
        FROM employee e
        LEFT JOIN "user" u ON u.tenant_id=e.tenant_id AND u.id=e.user_id AND NOT u.is_deleted
        LEFT JOIN department d ON d.tenant_id=e.tenant_id AND d.id=e.department_id AND NOT d.is_deleted
        LEFT JOIN designation g ON g.tenant_id=e.tenant_id AND g.id=e.designation_id AND NOT g.is_deleted
        LEFT JOIN location l ON l.tenant_id=e.tenant_id AND l.id=e.location_id AND NOT l.is_deleted
        LEFT JOIN cost_center c ON c.tenant_id=e.tenant_id AND c.id=e.cost_center_id AND NOT c.is_deleted
        LEFT JOIN employee legacy ON legacy.tenant_id=e.tenant_id AND legacy.id=e.reporting_manager_id AND NOT legacy.is_deleted
        LEFT JOIN LATERAL (
          SELECT count(*) AS relationship_count,max(r.display_name) AS manager_name
          FROM management_assignment a
          LEFT JOIN actor_ref r ON r.tenant_id=a.tenant_id AND r.principal_id=a.manager_principal_id
          WHERE a.tenant_id=e.tenant_id AND a.subject_employee_id=e.id
            AND a.relationship_type='PRIMARY' AND a.status='ACTIVE'
            AND a.effective_from<=CURRENT_TIMESTAMP AND (a.effective_to IS NULL OR a.effective_to>CURRENT_TIMESTAMP)
        ) m ON true
        WHERE e.tenant_id=$1 AND NOT e.is_deleted
        ORDER BY e.employee_code,e.id LIMIT $2
    "#, vec![tenant.into(), (MAX_ROWS as i64 + 1).into()])).await?;
    if rows.len() > MAX_ROWS {
        return Err(KabiPayError::Validation(
            "employee export exceeds 100,000 records; contact support for a complete bulk export"
                .into(),
        ));
    }
    let mut csv = String::new();
    append_row(
        &mut csv,
        &COLUMNS
            .iter()
            .map(|(_, label)| (*label).to_owned())
            .collect::<Vec<_>>(),
    )?;
    for row in &rows {
        if row.try_get::<i64>("", "relationship_count")? > 1 {
            return Err(KabiPayError::Conflict(
                "employee export requires review of overlapping reporting relationships".into(),
            ));
        }
        let values = COLUMNS
            .iter()
            .map(|(key, _)| row.try_get::<String>("", key))
            .collect::<Result<Vec<_>, _>>()?;
        append_row(&mut csv, &values)?;
    }
    Ok(EmployeeCoreExport {
        csv,
        row_count: rows.len() as i32,
        generated_at: Utc::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_multiline_fields_and_neutralizes_hidden_formula_prefixes() {
        assert_eq!(
            csv_cell("\u{feff}\t=HYPERLINK(\"bad\")"),
            "\"'\u{feff}\t=HYPERLINK(\"\"bad\"\")\""
        );
        assert_eq!(csv_cell("First\nLast"), "\"First\nLast\"");
        assert_eq!(csv_cell("山田"), "\"山田\"");
    }

    #[test]
    fn retains_more_than_a_directory_page_and_rejects_partial_downloads() {
        let mut csv = String::new();
        for id in 0..251 {
            append_row(&mut csv, &[format!("EMP-{id}")]).unwrap();
        }
        assert_eq!(csv.lines().count(), 251);
        assert!(csv.contains("\"EMP-250\"\r\n"));
        let mut full = "x".repeat(MAX_CSV_BYTES);
        assert!(append_row(&mut full, &["last".into()]).is_err());
        assert_eq!(full.len(), MAX_CSV_BYTES);
    }
}
