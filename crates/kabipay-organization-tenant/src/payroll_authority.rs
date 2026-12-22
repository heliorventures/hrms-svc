//! Sealed, operation-bound financial authority retained within one transaction.
use crate::{VerifiedRuntimeAuthorization, statement, unavailable};
use kabipay_common::KabiPayResult;
use kabipay_organization_protocol::{OrganizationOperation, RuntimeAuthorization, PayrollReviewIdentityRequest, PayrollReviewIdentityResponse};
use kabipay_organization_security::{AuthorityKind, command_body_hash};
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use uuid::Uuid;

pub(crate) fn is_payroll_policy(operation: OrganizationOperation, policy: &RuntimeAuthorization) -> bool {
    matches!(operation, OrganizationOperation::PayrollDraft | OrganizationOperation::PayrollFinalize)
        && policy.capability == operation.capability()
        && policy.employee_scope == "ALL"
        && policy.authority_kind == AuthorityKind::OrganizationGrant
        && policy.employee_id.is_none()
        && policy.scope_employee_id.is_none()
}

#[derive(Clone, Debug)]
pub(crate) struct TransactionBinding(String);
impl TransactionBinding {
    pub(crate) async fn load(tx: &DatabaseTransaction) -> KabiPayResult<Self> {
        let value = tx.query_one(statement("SELECT current_database()::text||':'||pg_backend_pid()::text||':'||pg_current_xact_id()::text AS binding", vec![])).await?
            .ok_or_else(unavailable)?.try_get("", "binding")?;
        Ok(Self(value))
    }
    async fn require(&self, tx: &DatabaseTransaction) -> KabiPayResult<()> {
        if self.0.is_empty() || Self::load(tx).await?.0 != self.0 { return Err(unavailable()); }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn invalid() -> Self { Self(String::new()) }
}

/// Minted only by an already verified payroll proof. No public fields or Deserialize.
#[derive(Clone, Debug)]
pub struct VerifiedPayrollFence {
    authorization: VerifiedRuntimeAuthorization,
}
impl VerifiedPayrollFence {
    pub(crate) fn new(authorization: VerifiedRuntimeAuthorization) -> Self {
        Self { authorization }
    }
    pub fn tenant_id(&self) -> Uuid { self.authorization.tenant_id }
    pub fn local_user_id(&self) -> Option<Uuid> { self.authorization.local_user_id }
    pub fn principal_id(&self) -> Uuid { self.authorization.principal_id }
    pub fn operation(&self) -> OrganizationOperation { self.authorization.operation }
    pub fn command_id(&self) -> Uuid { self.authorization.command_id }
    pub fn context(&self) -> serde_json::Value {
        let p = &self.authorization;
        serde_json::json!({"kind":"organization_grant","organization_id":p.organization_id,
            "membership_id":p.membership_id,"membership_version":p.membership_version,
            "principal_id":p.principal_id,"source_tenant_id":p.source_tenant_id,"source_user_id":p.source_user_id,
            "identity_version":p.identity_version,"source_link_version":p.source_link_version,
            "authority_id":p.authority_id,"authority_version":p.authority_version,
            "capability":p.capability,"operation":p.operation,"command_id":p.command_id,"request_hash":p.request_hash})
    }
    /// Membership first; account authority before any Loans, input or payable lock.
    /// A proof cannot escape the transaction that performed its live policy lookup.
    pub async fn revalidate(&self, tx: &DatabaseTransaction) -> KabiPayResult<()> {
        let p = &self.authorization;
        p.transaction_binding.require(tx).await?;
        let command = crate::parse_command(&p.request_body)?;
        if !is_payroll_policy(p.operation, &p.policy)
            || command.operation != p.operation || command.command_id != p.command_id
            || command_body_hash(&p.request_body) != p.request_hash {
            return Err(unavailable());
        }
        crate::membership_lifecycle::require_active(tx, p.tenant_id, p.membership_id, p.organization_id, p.membership_version).await?;
        tx.query_one(statement("SELECT pg_advisory_xact_lock(hashtextextended($1,0))", vec![format!("company-account-admin:{}",p.tenant_id).into()])).await?;
        crate::transport::local_authority(tx, &p.policy, None).await?;
        crate::installation::require_actor(tx, p.tenant_id, &p.actor).await?;
        if let Some(user) = p.local_user_id {
            if p.source_tenant_id != p.tenant_id || user != p.source_user_id
                || tx.query_one(statement("SELECT id FROM \"user\" WHERE tenant_id=$1 AND id=$2 AND is_active AND NOT is_deleted FOR SHARE",vec![p.tenant_id.into(),user.into()])).await?.is_none() {
                return Err(unavailable());
            }
        } else if p.source_tenant_id == p.tenant_id {
            return Err(unavailable());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "payroll_authority_native_tests.rs"]
mod native_tests;

/// Live identity comparison; a stored target-user snapshot cannot establish independence.
pub async fn payroll_checker_same_identity(tenant: Uuid, principal: Uuid, checker: Uuid) -> KabiPayResult<bool> {
    if [tenant, principal, checker].iter().any(Uuid::is_nil) { return Err(unavailable()); }
    let request = PayrollReviewIdentityRequest { tenant_id:tenant, principal_id:principal, checker_user_id:checker, nonce:Uuid::new_v4() };
    let response: PayrollReviewIdentityResponse = crate::transport::policy_post(tenant, "/internal/organization/payroll-review/identity", &request).await?;
    if response.tenant_id != tenant || response.principal_id != principal
        || response.checker_user_id != checker || response.nonce != request.nonce { return Err(unavailable()); }
    Ok(response.same_identity)
}
