use super::{
    authority::{sql, unavailable},
    models::{Assignment, Programme, Step},
};
use kabipay_common::{context::is_active_employment_status, KabiPayError, KabiPayResult};
use sea_orm::{ConnectionTrait, DatabaseTransaction, FromQueryResult};
use uuid::Uuid;

pub async fn assignment(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    id: Uuid,
) -> KabiPayResult<Assignment> {
    Assignment::find_by_statement(sql(
        "SELECT * FROM training_assignment WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
        vec![tenant.into(), id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(unavailable)
}
pub async fn programme(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    id: Uuid,
) -> KabiPayResult<Programme> {
    Programme::find_by_statement(sql(
        "SELECT * FROM training_programme_version WHERE tenant_id=$1 AND id=$2",
        vec![tenant.into(), id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(unavailable)
}
pub async fn steps(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    version: Uuid,
) -> KabiPayResult<Vec<Step>> {
    Ok(Step::find_by_statement(sql("SELECT * FROM training_programme_step WHERE tenant_id=$1 AND programme_version_id=$2 ORDER BY ordinal",vec![tenant.into(),version.into()])).all(tx).await?)
}
pub async fn employee_user(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    employee: Uuid,
) -> KabiPayResult<Uuid> {
    let row=tx.query_one(sql("SELECT e.status,e.user_id FROM employee e JOIN \"user\" u ON u.tenant_id=e.tenant_id AND u.id=e.user_id AND u.is_active AND NOT u.is_deleted WHERE e.tenant_id=$1 AND e.id=$2 AND NOT e.is_deleted FOR SHARE OF e,u",vec![tenant.into(),employee.into()])).await?.ok_or_else(||KabiPayError::Validation("every selected employee must be active with a linked active account in this company".into()))?;
    if !is_active_employment_status(&row.try_get::<String>("", "status")?) {
        return Err(KabiPayError::Validation(
            "every selected employee must be active in this company".into(),
        ));
    }
    Ok(row.try_get("", "user_id")?)
}
pub async fn event(
    tx: &DatabaseTransaction,
    tenant: Uuid,
    assignment: &Assignment,
    action: &str,
    actor: Uuid,
    request: Uuid,
    reason: &str,
) -> KabiPayResult<()> {
    tx.execute(sql("INSERT INTO training_assignment_event(id,tenant_id,assignment_id,revision,action,actor_user_id,request_id,reason,snapshot) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",vec![Uuid::new_v4().into(),tenant.into(),assignment.id.into(),assignment.revision.into(),action.to_owned().into(),actor.into(),request.into(),reason.to_owned().into(),serde_json::to_value(assignment)?.into()])).await?;
    Ok(())
}
