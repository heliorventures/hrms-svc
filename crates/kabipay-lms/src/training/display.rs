//! Current company labels; immutable completion actor IDs remain audit evidence.
use super::authority::sql;
use kabipay_common::{context::is_active_employment_status, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use uuid::Uuid;

fn employee_name(first: &str, last: &str, code: &str) -> String {
    let name = format!("{first} {last}").trim().to_owned();
    if name.is_empty() {
        format!("Employee · {code}")
    } else {
        format!("{name} · {code}")
    }
}
pub async fn employee(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
) -> KabiPayResult<String> {
    let Some(row)=tx.query_one(sql("SELECT employee_code,first_name,last_name,status,is_deleted FROM employee WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),employee.into()])).await? else{return Ok("Employee record unavailable".into())};
    let code = row.try_get::<String>("", "employee_code")?;
    let status = row.try_get::<String>("", "status")?;
    if row.try_get::<bool>("", "is_deleted")? || status.trim().eq_ignore_ascii_case("TERMINATED") {
        return Ok(format!("Former employee · {code}"));
    }
    if !is_active_employment_status(&status) {
        return Ok(format!("Inactive employee · {code}"));
    }
    Ok(employee_name(
        &row.try_get::<String>("", "first_name")?,
        &row.try_get::<String>("", "last_name")?,
        &code,
    ))
}
pub async fn facilitator(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    user: Option<Uuid>,
) -> KabiPayResult<Option<String>> {
    let Some(user) = user else { return Ok(None) };
    let Some(row)=tx.query_one(sql("SELECT u.username,u.is_active,u.is_deleted,e.employee_code,e.first_name,e.last_name,e.status,e.is_deleted AS employee_deleted FROM \"user\" u LEFT JOIN employee e ON e.tenant_id=u.tenant_id AND e.user_id=u.id WHERE u.tenant_id=$1 AND u.id=$2 ORDER BY e.id LIMIT 1",vec![tenant.into(),user.into()])).await? else{return Ok(Some("Facilitator record unavailable".into()))};
    if row.try_get::<bool>("", "is_deleted")? {
        return Ok(Some("Former facilitator".into()));
    }
    if !row.try_get::<bool>("", "is_active")? {
        return Ok(Some("Inactive facilitator".into()));
    }
    if let Some(code) = row.try_get::<Option<String>>("", "employee_code")? {
        let status = row
            .try_get::<Option<String>>("", "status")?
            .unwrap_or_default();
        if row
            .try_get::<Option<bool>>("", "employee_deleted")?
            .unwrap_or(true)
            || status.trim().eq_ignore_ascii_case("TERMINATED")
        {
            return Ok(Some("Former facilitator".into()));
        }
        if !is_active_employment_status(&status) {
            return Ok(Some("Inactive facilitator".into()));
        }
        return Ok(Some(employee_name(
            &row.try_get::<String>("", "first_name")?,
            &row.try_get::<String>("", "last_name")?,
            &code,
        )));
    }
    Ok(Some(row.try_get("", "username")?))
}
