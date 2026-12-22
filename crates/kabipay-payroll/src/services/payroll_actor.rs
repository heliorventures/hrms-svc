//! Verified payroll attribution shared by local and organization execution.
use kabipay_common::{context::ClientClaims, KabiPayResult};
use kabipay_loans::LoanActorScope;
use uuid::Uuid;
pub struct PayrollActor {
    pub(crate) tenant: Uuid,
    pub(crate) local_user: Option<Uuid>,
    pub(crate) principal: Option<Uuid>,
    pub(crate) loans: LoanActorScope,
    pub(crate) payables: Option<kabipay_payables::PayableAuthority>,
    pub(crate) business_date: chrono::NaiveDate,
}
impl PayrollActor {
    pub fn local_prepare(
        claims: &ClientClaims,
        tenant: Uuid,
        entitlements: &kabipay_common::entitlements::Entitlements,
    ) -> KabiPayResult<Self> {
        Self::local_for(claims, tenant, entitlements, kabipay_loans::LoanPermission::PayrollPreparation)
    }
    pub fn local_generate(
        claims: &ClientClaims,
        tenant: Uuid,
        entitlements: &kabipay_common::entitlements::Entitlements,
    ) -> KabiPayResult<Self> {
        Self::local_for(claims, tenant, entitlements, kabipay_loans::LoanPermission::PayrollRecovery)
    }
    fn local_for(
        claims: &ClientClaims,
        tenant: Uuid,
        entitlements: &kabipay_common::entitlements::Entitlements,
        permission: kabipay_loans::LoanPermission,
    ) -> KabiPayResult<Self> {
        Ok(Self {
            tenant,
            local_user: Some(claims.sub),
            principal: None,
            payables: Some(kabipay_payables::PayableAuthority::local(claims, tenant, if permission == kabipay_loans::LoanPermission::PayrollPreparation { kabipay_payables::Action::PayrollPrepare } else { kabipay_payables::Action::PayrollGenerate })?),
            loans: super::loan_recovery::actor(claims, tenant, permission)?
                .with_tenant_entitlements(entitlements.clone())
                .map_err(|error| match error {
                    kabipay_loans::LoanModuleError::Authority(error) => error,
                    _ => kabipay_common::KabiPayError::Unauthorised,
                })?,
            business_date: entitlements.business_date(),
        })
    }
    pub fn organization(proof: &kabipay_organization_tenant::VerifiedPayrollAuthority<'_>) -> Self {
        Self {
            tenant: proof.tenant_id(),
            local_user: proof.local_user_id(),
            principal: proof
                .local_user_id()
                .is_none()
                .then(|| proof.principal_id()),
            loans: LoanActorScope::from_verified_organization_payroll(proof),
            payables: Some(kabipay_payables::PayableAuthority::organization(proof)),
            business_date: proof.entitlements().business_date(),
        }
    }
    pub(crate) fn payables(&self) -> KabiPayResult<&kabipay_payables::PayableAuthority> {
        self.payables.as_ref().ok_or_else(|| kabipay_common::KabiPayError::Forbidden("verified dedicated organization payable capability is required".into()))
    }
}
