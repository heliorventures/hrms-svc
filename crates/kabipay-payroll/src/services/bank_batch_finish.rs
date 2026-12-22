use super::{
    bank_authority::{BankActor, BankPermission},
    bank_templates::{hash, reason, stmt},
    bank_types::ReconcileBatch,
};
use kabipay_common::{KabiPayError, KabiPayResult};
use kabipay_payables::{ConclusiveFailure, Owner, OwnerKind, PaymentAmount};
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, TransactionTrait};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

async fn replay(
    tx: &DatabaseTransaction,
    actor: &BankActor,
    request: Uuid,
    fingerprint: &str,
    kind: &str,
) -> KabiPayResult<bool> {
    let Some(row)=tx.query_one(stmt("SELECT payload_hash,actor_id,kind FROM bank_payment_event WHERE tenant_id=$1 AND request_id=$2",vec![actor.tenant().into(),request.into()])).await? else {return Ok(false);};
    if row.try_get::<String>("", "payload_hash")? != fingerprint
        || row.try_get::<Uuid>("", "actor_id")? != actor.user()
        || row.try_get::<String>("", "kind")? != kind
    {
        return Err(KabiPayError::Conflict(
            "Bank command request ID already identifies another outcome".into(),
        ));
    }
    Ok(true)
}
async fn event(
    tx: &DatabaseTransaction,
    actor: &BankActor,
    batch: Uuid,
    item: Option<Uuid>,
    request: Uuid,
    fingerprint: String,
    kind: &str,
    reason: &str,
    evidence: Value,
) -> KabiPayResult<()> {
    tx.execute(stmt("INSERT INTO bank_payment_event(tenant_id,id,batch_id,item_id,request_id,payload_hash,kind,actor_id,reason,evidence) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",vec![actor.tenant().into(),Uuid::new_v4().into(),batch.into(),item.into(),request.into(),fingerprint.into(),kind.into(),actor.user().into(),reason.into(),evidence.into()])).await?;
    Ok(())
}

pub async fn export(
    db: &DatabaseConnection,
    actor: &BankActor,
    batch: Uuid,
    request: Uuid,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::Export)?;
    if request.is_nil() {
        return Err(KabiPayError::Validation(
            "Bank export request identifier is required".into(),
        ));
    }
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    let row=tx.query_one(stmt("SELECT month,year,status,csv_content,checksum,control_count,total_minor::text AS total_minor FROM bank_payment_batch WHERE tenant_id=$1 AND id=$2 FOR UPDATE",vec![actor.tenant().into(),batch.into()])).await?.ok_or_else(||KabiPayError::Validation("Bank batch is unavailable".into()))?;
    if !matches!(
        row.try_get::<String>("", "status")?.as_str(),
        "PREPARED" | "EXPORTED"
    ) {
        return Err(KabiPayError::Conflict("This batch has reconciliation activity; do not re-upload its original payment instructions".into()));
    }
    let invalid=tx.query_one(stmt("SELECT 1 AS invalid FROM bank_payment_item i JOIN employee_liability_allocation a ON a.tenant_id=i.tenant_id AND a.id=i.allocation_id WHERE i.tenant_id=$1 AND i.batch_id=$2 AND (a.state<>'PAYMENT_HELD' OR a.settled_minor<>0 OR a.reversed_minor<>0) LIMIT 1",vec![actor.tenant().into(),batch.into()])).await?;
    if invalid.is_some() {
        return Err(KabiPayError::Conflict("Payment outcomes changed; reconcile this batch instead of exporting already processed amounts".into()));
    }
    let content: String = row.try_get("", "csv_content")?;
    let checksum: String = row.try_get("", "checksum")?;
    if hex::encode(Sha256::digest(content.as_bytes())) != checksum {
        return Err(KabiPayError::Conflict(
            "Frozen bank file failed its integrity check".into(),
        ));
    }
    let fingerprint = hash(&(batch, request))?;
    if !replay(&tx, actor, request, &fingerprint, "EXPORT").await? {
        event(
            &tx,
            actor,
            batch,
            None,
            request,
            fingerprint,
            "EXPORT",
            "Downloaded frozen bank instructions",
            json!({"checksum":checksum}),
        )
        .await?;
    }
    tx.execute(stmt("UPDATE bank_payment_batch SET status='EXPORTED',exported_at=COALESCE(exported_at,NOW()),updated_at=NOW() WHERE tenant_id=$1 AND id=$2",vec![actor.tenant().into(),batch.into()])).await?;
    let result = json!({"filename":format!("salary-bank-{}-{:02}-{}.csv",row.try_get::<i32>("","year")?,row.try_get::<i32>("","month")?,batch),"content":content,"checksum":checksum,"count":row.try_get::<i32>("","control_count")?,"totalMinor":row.try_get::<String>("","total_minor")?});
    tx.commit().await?;
    Ok(result)
}

async fn update_status(tx: &DatabaseTransaction, tenant: Uuid, batch: Uuid) -> KabiPayResult<()> {
    let row=tx.query_one(stmt("SELECT COUNT(*) FILTER(WHERE a.state='PAYMENT_HELD') AS held,COALESCE(SUM(a.settled_minor-a.reversed_minor),0)::bigint AS paid FROM bank_payment_item i JOIN employee_liability_allocation a ON a.tenant_id=i.tenant_id AND a.id=i.allocation_id WHERE i.tenant_id=$1 AND i.batch_id=$2",vec![tenant.into(),batch.into()])).await?.ok_or_else(||KabiPayError::Internal("Bank reconciliation control totals are unavailable".into()))?;
    let held: i64 = row.try_get("", "held")?;
    let paid: i64 = row.try_get("", "paid")?;
    let status = if held > 0 {
        "RECONCILING"
    } else if paid > 0 {
        "COMPLETE"
    } else {
        "CANCELLED"
    };
    tx.execute(stmt(
        "UPDATE bank_payment_batch SET status=$3,updated_at=NOW() WHERE tenant_id=$1 AND id=$2",
        vec![tenant.into(), batch.into(), status.into()],
    ))
    .await?;
    Ok(())
}

pub async fn reconcile(
    db: &DatabaseConnection,
    actor: &BankActor,
    input: ReconcileBatch,
) -> KabiPayResult<Value> {
    actor.require(BankPermission::Reconcile)?;
    reason(&input.reason)?;
    if input.request_id.is_nil()
        || !matches!(
            input.outcome.as_str(),
            "PAID" | "REJECTED" | "CANCELLED" | "NEVER_SUBMITTED" | "UNKNOWN"
        )
        || input
            .evidence
            .as_object()
            .is_none_or(|value| value.is_empty())
        || input.evidence.to_string().len() > 32000
    {
        return Err(KabiPayError::Validation(
            "Record a supported bank outcome, request identifier and bounded nonempty evidence"
                .into(),
        ));
    }
    if input.outcome != "PAID" && input.amount.is_some() {
        return Err(KabiPayError::Validation(
            "Only confirmed paid outcomes can record a cash amount".into(),
        ));
    }
    if matches!(input.outcome.as_str(), "REJECTED" | "CANCELLED" | "NEVER_SUBMITTED") {
        kabipay_payables::settlement::validate_failure_evidence(&input.evidence)?;
    }
    let fingerprint = hash(&input)?;
    let tx = db.begin().await?;
    actor.lock(&tx).await?;
    if replay(&tx, actor, input.request_id, &fingerprint, &input.outcome).await? {
        let current = super::bank_batch_read::detail(&tx, actor.tenant(), input.batch_id).await?;
        tx.commit().await?;
        return Ok(json!({"batch":current,"acceptedOutcome":input.outcome,"replayed":true}));
    }
    let header = tx
        .query_one(stmt(
            "SELECT exported_at FROM bank_payment_batch WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
            vec![actor.tenant().into(), input.batch_id.into()],
        ))
        .await?
        .ok_or_else(|| KabiPayError::Validation("Bank batch is unavailable".into()))?;
    let row=tx.query_one(stmt("SELECT i.allocation_id,a.state,a.settled_minor FROM bank_payment_item i JOIN employee_liability_allocation a ON a.tenant_id=i.tenant_id AND a.id=i.allocation_id WHERE i.tenant_id=$1 AND i.batch_id=$2 AND i.id=$3",vec![actor.tenant().into(),input.batch_id.into(),input.item_id.into()])).await?.ok_or_else(||KabiPayError::Validation("Payment item does not belong to this tenant and batch".into()))?;
    if row.try_get::<String>("", "state")? != "PAYMENT_HELD" {
        return Err(KabiPayError::Conflict(
            "This payment attempt is already completed or conclusively released".into(),
        ));
    }
    let allocation: Uuid = row.try_get("", "allocation_id")?;
    let owner = Owner {
        kind: OwnerKind::BankBatch,
        id: input.batch_id,
        revision: 1,
    };
    let authority = actor.payable()?;
    let key = format!("bank-reconcile:{}", input.request_id);
    if input.outcome == "PAID" {
        let amount = kabipay_payables::minor(
            input
                .amount
                .as_deref()
                .ok_or_else(|| {
                    KabiPayError::Validation("Enter the actual confirmed cash amount".into())
                })?
                .parse()
                .map_err(|_| {
                    KabiPayError::Validation("Enter a valid two-decimal paid amount".into())
                })?,
        )?;
        kabipay_payables::settle_payment(
            &tx,
            &authority,
            &owner,
            &[PaymentAmount {
                allocation_id: allocation,
                amount_minor: amount,
            }],
            input.account_reference.as_deref().ok_or_else(|| {
                KabiPayError::Validation("Payment account reference is required".into())
            })?,
            input.external_reference.as_deref().ok_or_else(|| {
                KabiPayError::Validation("Bank transaction reference is required".into())
            })?,
            json!({"reason":input.reason,"evidence":input.evidence}),
            &key,
        )
        .await?;
    } else if input.outcome != "UNKNOWN" {
        let outcome = match input.outcome.as_str() {
            "NEVER_SUBMITTED" => {
                if row.try_get::<i64>("", "settled_minor")? != 0 {
                    return Err(KabiPayError::Conflict("A payment with confirmed cash history cannot be classified as never submitted".into()));
                }
                if header
                    .try_get::<Option<chrono::DateTime<chrono::Utc>>>("", "exported_at")?
                    .is_some()
                {
                    return Err(KabiPayError::Conflict("An exported file has an uncertain submission outcome; provide conclusive bank rejection or cancellation evidence".into()));
                }
                ConclusiveFailure::NeverSubmitted
            }
            "REJECTED" => ConclusiveFailure::Rejected,
            _ => ConclusiveFailure::Cancelled,
        };
        kabipay_payables::release_payment(
            &tx,
            &authority,
            &owner,
            &[allocation],
            outcome,
            &input.reason,
            input.evidence.clone(),
            &key,
        )
        .await?;
    }
    event(
        &tx,
        actor,
        input.batch_id,
        Some(input.item_id),
        input.request_id,
        fingerprint,
        &input.outcome,
        input.reason.trim(),
        input.evidence.clone(),
    )
    .await?;
    update_status(&tx, actor.tenant(), input.batch_id).await?;
    let current = super::bank_batch_read::detail(&tx, actor.tenant(), input.batch_id).await?;
    tx.commit().await?;
    Ok(json!({"batch":current,"acceptedOutcome":input.outcome,"replayed":false}))
}
