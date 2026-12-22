use super::{
    authority::{sql, unavailable},
    models::CommandResult,
};
use kabipay_common::KabiPayResult;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use serde_json::Value;
use uuid::Uuid;

pub async fn replay(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    request: Uuid,
    operation: &str,
    payload: &Value,
) -> KabiPayResult<Option<CommandResult>> {
    if request.is_nil() {
        return Err(kabipay_common::KabiPayError::Validation(
            "a non-empty request ID is required".into(),
        ));
    }
    let row=tx.query_one(sql("SELECT operation,payload,result FROM training_command_receipt WHERE tenant_id=$1 AND actor_user_id=$2 AND request_id=$3",vec![tenant.into(),actor.into(),request.into()])).await?;
    let Some(row) = row else { return Ok(None) };
    if row.try_get::<String>("", "operation")? != operation
        || row.try_get::<Value>("", "payload")? != *payload
    {
        return Err(unavailable());
    }
    let mut result: CommandResult = serde_json::from_value(row.try_get("", "result")?)?;
    result.replayed = true;
    Ok(Some(result))
}
pub async fn record(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    actor: Uuid,
    operation: &str,
    payload: Value,
    result: &CommandResult,
) -> KabiPayResult<()> {
    tx.execute(sql("INSERT INTO training_command_receipt(tenant_id,actor_user_id,request_id,operation,payload,result) VALUES($1,$2,$3,$4,$5,$6)",vec![tenant.into(),actor.into(),result.request_id.into(),operation.to_owned().into(),payload.into(),serde_json::to_value(result)?.into()])).await?;
    Ok(())
}
