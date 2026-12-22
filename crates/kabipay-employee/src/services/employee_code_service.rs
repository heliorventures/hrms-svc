//! Tenant-local identifier allocation. History includes archived employees.
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_organization_tenant::statement;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct CodeFormat {
    pub prefix: String,
    pub padding: u32,
}

impl CodeFormat {
    pub fn new(prefix: String, padding: u32) -> KabiPayResult<Self> {
        let prefix = prefix.trim().to_ascii_uppercase();
        if prefix.is_empty()
            || prefix.len() > 24
            || !prefix.as_bytes()[0].is_ascii_alphabetic()
            || !prefix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            || !(1..=18).contains(&padding)
        {
            return Err(KabiPayError::Validation("code prefix must be 1-24 ASCII letters/digits/_/- beginning with a letter; padding must be 1-18".into()));
        }
        Ok(Self { prefix, padding })
    }
    pub fn parse(&self, raw: &str) -> KabiPayResult<Option<i64>> {
        let normalized = raw.trim().to_ascii_uppercase();
        let Some(suffix) = normalized.strip_prefix(&self.prefix) else {
            return Ok(None);
        };
        if suffix.len() != self.padding as usize || !suffix.bytes().all(|c| c.is_ascii_digit()) {
            return Ok(None);
        }
        suffix.parse::<i64>().map(Some).map_err(|_| {
            KabiPayError::Validation("employee code sequence exceeds supported range".into())
        })
    }
    pub fn next(&self, high_water: i64) -> KabiPayResult<String> {
        let next = high_water
            .checked_add(1)
            .filter(|n| *n > 0 && *n < 10_i64.pow(self.padding))
            .ok_or_else(|| {
                KabiPayError::Validation(
                    "employee code sequence exhausted; configure a new code format".into(),
                )
            })?;
        Ok(format!(
            "{}{:0width$}",
            self.prefix,
            next,
            width = self.padding as usize
        ))
    }
}

pub fn bootstrap_high_water(
    format: &CodeFormat,
    codes: &[String],
    reviewed: Option<i64>,
) -> KabiPayResult<i64> {
    let mut parsed = 0;
    for code in codes {
        match format.parse(code)? {
            Some(value) => parsed = parsed.max(value),
            None if reviewed.is_none() => return Err(KabiPayError::BusinessRule {
                code: "EMPLOYEE_CODE_BOOTSTRAP_REVIEW",
                message:
                    "mixed employee codes require a reviewed format and starting high-water value"
                        .into(),
            }),
            None => {}
        }
    }
    let high = reviewed.unwrap_or(parsed);
    if high < parsed || high < 0 || high >= 10_i64.pow(format.padding) {
        return Err(KabiPayError::Validation(
            "reviewed high-water must cover existing matching codes and fit the configured padding"
                .into(),
        ));
    }
    Ok(high)
}

pub fn validate_override(
    raw: Option<&str>,
    reason: Option<&str>,
    authorized: bool,
) -> KabiPayResult<Option<String>> {
    let Some(code) = raw.map(str::trim).filter(|code| !code.is_empty()) else {
        return Ok(None);
    };
    if !authorized {
        return Err(KabiPayError::Forbidden(
            "employee:code_override ALL is required".into(),
        ));
    }
    validate_reason(reason)?;
    if code.len() > 50
        || !code
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err(KabiPayError::Validation(
            "employee code must contain 1-50 ASCII letters/digits/_/-".into(),
        ));
    }
    Ok(Some(code.to_ascii_uppercase()))
}

pub fn validate_reason(reason: Option<&str>) -> KabiPayResult<&str> {
    reason
        .map(str::trim)
        .filter(|r| !r.is_empty() && r.len() <= 1000)
        .ok_or_else(|| KabiPayError::Validation("a reason of 1-1000 characters is required".into()))
}

pub async fn lock_allocation(tx: &DatabaseTransaction, tenant: Uuid) -> KabiPayResult<()> {
    tx.execute(statement(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        vec![format!("employee-code:{tenant}").into()],
    ))
    .await?;
    Ok(())
}

/// Alternate creation flows accept automatic codes only; manual overrides use
/// the separately authorized and audited employee administration command.
pub fn require_automatic_code(code: &str) -> KabiPayResult<()> {
    if !code.trim().is_empty() {
        return Err(KabiPayError::Validation(
            "Manual employee codes require the audited override in Employee administration".into(),
        ));
    }
    Ok(())
}

pub async fn audit_automatic_allocation(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
    actor: Uuid,
    snapshot: serde_json::Value,
) -> KabiPayResult<()> {
    tx.execute(statement(
        "INSERT INTO employee_code_audit(id,tenant_id,employee_id,actor_id,operation,snapshot) VALUES($1,$2,$3,$4,'ALLOCATE',$5)",
        vec![Uuid::new_v4().into(), tenant.into(), employee.into(), actor.into(), snapshot.into()],
    )).await?;
    Ok(())
}

pub async fn require_current_permission(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    action: &str,
) -> KabiPayResult<()> {
    require_current_resource_permission(tx, tenant, actor, "employee", action).await
}

pub async fn require_current_resource_permission(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    resource: &str,
    action: &str,
) -> KabiPayResult<()> {
    let row = tx.query_one(statement(
        "SELECT EXISTS(SELECT 1 FROM \"user\" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=$1 AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id AND p.resource=$3 AND p.action=$4 JOIN permission_scope ps ON ps.role_id=r.id AND ps.tenant_id=$1 AND ps.resource=p.resource AND ps.action=p.action AND ps.scope_type='ALL' WHERE u.id=$2 AND u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted AND NOT u.must_change_password) AS allowed",
        vec![tenant.into(), actor.into(), resource.to_owned().into(), action.to_owned().into()])).await?;
    if !row.is_some_and(|r| r.try_get::<bool>("", "allowed").unwrap_or(false)) {
        return Err(KabiPayError::Forbidden(format!(
            "current {resource}:{action} ALL permission is required"
        )));
    }
    Ok(())
}

pub async fn load_or_bootstrap(
    tx: &DatabaseTransaction,
    tenant: Uuid,
) -> KabiPayResult<(CodeFormat, i64, i64)> {
    if let Some(row) = tx.query_one(statement("SELECT prefix,padding::int AS padding,high_water,revision FROM employee_code_policy WHERE tenant_id=$1 FOR UPDATE", vec![tenant.into()])).await? {
        return Ok((CodeFormat::new(row.try_get("", "prefix")?, row.try_get::<i32>("", "padding")? as u32)?, row.try_get("", "high_water")?, row.try_get("", "revision")?));
    }
    let format = CodeFormat::new("EMP".into(), 4)?;
    let codes = history_codes(tx, tenant).await?;
    let high = bootstrap_high_water(&format, &codes, None)?;
    tx.execute(statement(
        "INSERT INTO employee_code_policy(tenant_id,prefix,padding,high_water) VALUES($1,$2,$3,$4)",
        vec![
            tenant.into(),
            format.prefix.clone().into(),
            (format.padding as i16).into(),
            high.into(),
        ],
    ))
    .await?;
    Ok((format, high, 1))
}

pub async fn history_codes<C: ConnectionTrait>(tx: &C, tenant: Uuid) -> KabiPayResult<Vec<String>> {
    tx.query_all(statement(
        "SELECT employee_code FROM employee WHERE tenant_id=$1",
        vec![tenant.into()],
    ))
    .await?
    .into_iter()
    .map(|r| r.try_get("", "employee_code").map_err(Into::into))
    .collect()
}

pub async fn allocate(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    override_code: Option<String>,
) -> KabiPayResult<String> {
    let (format, high, _) = load_or_bootstrap(tx, tenant).await?;
    let code = match override_code {
        Some(code) => code,
        None => format.next(high)?,
    };
    if tx
        .query_one(statement(
            "SELECT id FROM employee WHERE tenant_id=$1 AND upper(btrim(employee_code))=$2 LIMIT 1",
            vec![tenant.into(), code.clone().into()],
        ))
        .await?
        .is_some()
    {
        return Err(KabiPayError::ConflictRule {
            code: "EMPLOYEE_CODE_CONFLICT",
            message: "employee code is already reserved by this company's history".into(),
        });
    }
    let next_high = format.parse(&code)?.unwrap_or(high).max(high);
    tx.execute(statement(
        "UPDATE employee_code_policy SET high_water=$2 WHERE tenant_id=$1",
        vec![tenant.into(), next_high.into()],
    ))
    .await?;
    Ok(code)
}

#[derive(Clone, Debug)]
pub struct CodePolicy {
    pub prefix: String,
    pub padding: i32,
    pub high_water: i64,
    pub revision: i64,
    pub preview: Option<String>,
    pub review_required: bool,
}

pub async fn policy<C: ConnectionTrait>(db: &C, tenant: Uuid) -> KabiPayResult<CodePolicy> {
    if let Some(row) = db.query_one(statement("SELECT prefix,padding::int AS padding,high_water,revision FROM employee_code_policy WHERE tenant_id=$1",vec![tenant.into()])).await? {
        let prefix: String=row.try_get("","prefix")?; let padding:i32=row.try_get("","padding")?;let high_water=row.try_get("","high_water")?;
        let preview=CodeFormat::new(prefix.clone(),padding as u32)?.next(high_water).ok();
        return Ok(CodePolicy {prefix,padding,high_water,revision:row.try_get("","revision")?,preview,review_required:false});
    }
    let format = CodeFormat::new("EMP".into(), 4)?;
    let high = bootstrap_high_water(&format, &history_codes(db, tenant).await?, None);
    Ok(CodePolicy {
        prefix: format.prefix.clone(),
        padding: 4,
        high_water: high.as_ref().copied().unwrap_or(0),
        revision: 0,
        preview: high.as_ref().ok().and_then(|n| format.next(*n).ok()),
        review_required: high.is_err(),
    })
}

pub async fn configure(
    db: &sea_orm::DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    prefix: String,
    padding: u32,
    starting: i64,
    expected: i64,
    reason: String,
) -> KabiPayResult<CodePolicy> {
    use sea_orm::TransactionTrait;
    validate_reason(Some(&reason))?;
    let format = CodeFormat::new(prefix, padding)?;
    let tx = db.begin().await?;
    let outcome=async {
        tx.execute(statement("SELECT pg_advisory_xact_lock(hashtextextended($1,0))",vec![format!("company-account-admin:{tenant}").into()])).await?;
        require_current_permission(&tx,tenant,actor,"code_configure").await?;
        lock_allocation(&tx,tenant).await?;
        let previous=policy(&tx,tenant).await?;
        if previous.revision!=expected {return Err(KabiPayError::ConflictRule {code:"EMPLOYEE_CODE_POLICY_STALE",message:"employee code policy changed; reload before saving".into()});}
        let high=bootstrap_high_water(&format,&history_codes(&tx,tenant).await?,Some(starting))?;
        if previous.prefix==format.prefix && previous.padding==padding as i32 && high<previous.high_water {
            return Err(KabiPayError::Validation("employee code high-water cannot move backwards".into()));
        }
        tx.execute(statement("INSERT INTO employee_code_policy(tenant_id,prefix,padding,high_water,revision,updated_by) VALUES($1,$2,$3,$4,1,$5) ON CONFLICT(tenant_id) DO UPDATE SET prefix=EXCLUDED.prefix,padding=EXCLUDED.padding,high_water=EXCLUDED.high_water,revision=employee_code_policy.revision+1,updated_by=EXCLUDED.updated_by,updated_at=now()",
            vec![tenant.into(),format.prefix.clone().into(),(padding as i16).into(),high.into(),actor.into()])).await?;
        tx.execute(statement("INSERT INTO employee_code_audit(id,tenant_id,actor_id,operation,reason,snapshot) VALUES($1,$2,$3,'CONFIGURE',$4,$5)",
            vec![Uuid::new_v4().into(),tenant.into(),actor.into(),reason.into(),serde_json::json!({"prefix":format.prefix,"padding":padding,"highWater":high,"previousRevision":expected}).into()])).await?;
        policy(&tx,tenant).await
    }.await;
    match outcome {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn employee_code_format_checks_numeric_high_water_and_exhaustion() {
        let format = CodeFormat::new("EMP".into(), 4).unwrap();
        assert_eq!(format.parse("EMP0099").unwrap(), Some(99));
        assert_eq!(format.parse("legacy-1").unwrap(), None);
        assert_eq!(format.next(99).unwrap(), "EMP0100");
        assert!(format.next(9999).is_err());
        assert!(CodeFormat::new("".into(), 4).is_err());
        assert!(CodeFormat::new("EMP".into(), 19).is_err());
    }

    #[test]
    fn employee_code_bootstrap_requires_review_for_mixed_history() {
        let format = CodeFormat::new("EMP".into(), 4).unwrap();
        assert_eq!(
            bootstrap_high_water(&format, &["EMP0002".into(), "EMP0010".into()], None).unwrap(),
            10
        );
        assert!(bootstrap_high_water(&format, &["legacy-42".into()], None).is_err());
        assert_eq!(
            bootstrap_high_water(&format, &["legacy-42".into(), "EMP0020".into()], Some(30))
                .unwrap(),
            30
        );
        assert!(bootstrap_high_water(&format, &["EMP0020".into()], Some(10)).is_err());
    }

    #[test]
    fn employee_code_override_requires_authority_and_reason() {
        assert!(validate_override(Some(" EMP0090 "), Some("Correction"), false).is_err());
        assert!(validate_override(Some("EMP0090"), Some(" "), true).is_err());
        assert_eq!(
            validate_override(Some(" emp0090 "), Some("Approved migration"), true)
                .unwrap()
                .as_deref(),
            Some("EMP0090")
        );
        assert_eq!(validate_override(None, None, false).unwrap(), None);
    }

    #[test]
    fn alternate_creation_rejects_supplied_codes() {
        assert!(require_automatic_code("").is_ok());
        assert!(require_automatic_code(" \t").is_ok());
        assert!(require_automatic_code(" EMP0010 ").is_err());
    }
}
