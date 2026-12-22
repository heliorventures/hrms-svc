use super::{
    bank_authority::{BankActor, BankPermission},
    bank_types::{FileDefinition, SaveTemplate},
};
use kabipay_common::{master_code::master_code_candidate, KabiPayError, KabiPayResult};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement,
    TransactionTrait,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(crate) fn stmt(sql: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}
pub(crate) fn hash(value: &impl Serialize) -> KabiPayResult<String> {
    serde_json::to_vec(value)
        .map(|bytes| hex::encode(Sha256::digest(bytes)))
        .map_err(|_| KabiPayError::Validation("Bank request could not be encoded".into()))
}
pub(crate) fn reason(value: &str) -> KabiPayResult<()> {
    if !(5..=500).contains(&value.trim().chars().count()) || value.chars().any(char::is_control) {
        return Err(KabiPayError::Validation(
            "Record a bank review reason of 5 to 500 characters".into(),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateVersion {
    pub id: Uuid,
    pub code: String,
    pub revision: i32,
    pub name: String,
    pub enabled: bool,
    pub definition: FileDefinition,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTemplate {
    pub template: TemplateVersion,
    pub accepted_revision: i32,
    pub replayed: bool,
}

pub async fn load(
    db: &impl ConnectionTrait,
    tenant: Uuid,
    id: Uuid,
) -> KabiPayResult<TemplateVersion> {
    let row=db.query_one(stmt("SELECT t.id,t.code,v.revision,v.name,v.enabled,v.definition FROM bank_file_template t JOIN bank_file_template_version v ON v.tenant_id=t.tenant_id AND v.template_id=t.id WHERE t.tenant_id=$1 AND t.id=$2 ORDER BY v.revision DESC LIMIT 1",vec![tenant.into(),id.into()])).await?
        .ok_or_else(||KabiPayError::Validation("Bank CSV template is unavailable".into()))?;
    Ok(TemplateVersion {
        id: row.try_get("", "id")?,
        code: row.try_get("", "code")?,
        revision: row.try_get("", "revision")?,
        name: row.try_get("", "name")?,
        enabled: row.try_get("", "enabled")?,
        definition: serde_json::from_value(row.try_get("", "definition")?)
            .map_err(|_| KabiPayError::Validation("Stored bank template requires review".into()))?,
    })
}

pub async fn list(
    db: &DatabaseConnection,
    actor: &BankActor,
) -> KabiPayResult<Vec<TemplateVersion>> {
    actor.require(BankPermission::Configure)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let rows = tx
        .query_all(stmt(
            "SELECT id FROM bank_file_template WHERE tenant_id=$1 ORDER BY code",
            vec![actor.tenant().into()],
        ))
        .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        result.push(load(&tx, actor.tenant(), row.try_get("", "id")?).await?);
    }
    tx.commit().await?;
    Ok(result)
}

pub async fn available(
    db: &DatabaseConnection,
    actor: &BankActor,
) -> KabiPayResult<Vec<serde_json::Value>> {
    actor.require(BankPermission::Prepare)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let rows=tx.query_all(stmt("SELECT DISTINCT ON(t.id) t.id,t.code,v.name,v.revision,v.enabled FROM bank_file_template t JOIN bank_file_template_version v ON v.tenant_id=t.tenant_id AND v.template_id=t.id WHERE t.tenant_id=$1 ORDER BY t.id,v.revision DESC",vec![actor.tenant().into()])).await?;
    let result=rows.into_iter().map(|row|->KabiPayResult<_>{Ok(serde_json::json!({"id":row.try_get::<Uuid>("","id")?,"code":row.try_get::<String>("","code")?,"name":row.try_get::<String>("","name")?,"revision":row.try_get::<i32>("","revision")?,"enabled":row.try_get::<bool>("","enabled")?}))}).collect::<KabiPayResult<Vec<_>>>()?;
    tx.commit().await?;
    Ok(result)
}

async fn allocate_identity(
    tx: &DatabaseTransaction,
    actor: &BankActor,
    input: &SaveTemplate,
    id: Uuid,
) -> KabiPayResult<()> {
    for ordinal in 0..1000 {
        let code = master_code_candidate(&input.name, ordinal, 64)?;
        let inserted=tx.execute(stmt("INSERT INTO bank_file_template(tenant_id,id,code,created_by) VALUES($1,$2,$3,$4) ON CONFLICT(tenant_id,code) DO NOTHING",vec![actor.tenant().into(),id.into(),code.into(),actor.user().into()])).await?;
        if inserted.rows_affected() == 1 {
            return Ok(());
        }
    }
    Err(KabiPayError::Conflict(
        "Cannot allocate a bank template identifier; choose a distinct name".into(),
    ))
}

pub async fn save(
    db: &DatabaseConnection,
    actor: &BankActor,
    input: SaveTemplate,
) -> KabiPayResult<SavedTemplate> {
    actor.require(BankPermission::Configure)?;
    reason(&input.reason)?;
    input.definition.template()?;
    if input.request_id.is_nil()
        || input.name.trim().is_empty()
        || input.name.chars().count() > 120
        || input.name.chars().any(char::is_control)
    {
        return Err(KabiPayError::Validation(
            "Template name and request identifier are required".into(),
        ));
    }
    let fingerprint = hash(&input)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    if let Some(row)=tx.query_one(stmt("SELECT template_id,revision,payload_hash,created_by FROM bank_file_template_version WHERE tenant_id=$1 AND request_id=$2",vec![actor.tenant().into(),input.request_id.into()])).await? {
        if row.try_get::<String>("","payload_hash")?!=fingerprint || row.try_get::<Uuid>("","created_by")?!=actor.user() {
            return Err(KabiPayError::Conflict("Bank template request ID already identifies another change".into()));
        }
        let result=load(&tx,actor.tenant(),row.try_get("","template_id")?).await?;
        let accepted_revision=row.try_get("","revision")?;
        tx.commit().await?;return Ok(SavedTemplate {template:result,accepted_revision,replayed:true});
    }
    let id = match input.template_id {
        Some(id) => {
            let old = load(&tx, actor.tenant(), id).await?;
            if old.revision != input.expected_revision {
                return Err(KabiPayError::Conflict(
                    "Bank template changed; reload before saving".into(),
                ));
            }
            id
        }
        None => {
            if input.expected_revision != 0 {
                return Err(KabiPayError::Conflict(
                    "New bank template must start at revision zero".into(),
                ));
            }
            let id = Uuid::new_v4();
            allocate_identity(&tx, actor, &input, id).await?;
            id
        }
    };
    let revision = input
        .expected_revision
        .checked_add(1)
        .ok_or_else(|| KabiPayError::Conflict("Bank template revision is exhausted".into()))?;
    tx.execute(stmt("INSERT INTO bank_file_template_version(tenant_id,template_id,revision,name,enabled,definition,reason,request_id,payload_hash,created_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",vec![actor.tenant().into(),id.into(),revision.into(),input.name.trim().into(),input.enabled.into(),serde_json::to_value(&input.definition).map_err(|_|KabiPayError::Validation("Invalid bank template".into()))?.into(),input.reason.trim().into(),input.request_id.into(),fingerprint.into(),actor.user().into()])).await?;
    let result = load(&tx, actor.tenant(), id).await?;
    tx.commit().await?;
    Ok(SavedTemplate {
        template: result,
        accepted_revision: revision,
        replayed: false,
    })
}
