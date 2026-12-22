use crate::{LoanModuleError, LoanResult};
use kabipay_common::context::{ClientClaims, ScopeType};
use uuid::Uuid;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoanPermission {
    Read,
    Submit,
    Approve,
    Disburse,
    Repay,
    Manage,
    Policy,
    Correct,
    ExitReview,
    Export,
    PayrollPreparation,
    PayrollRecovery,
    FnfPreparation,
    FnfReview,
    FnfRecovery,
    HrExitApproval,
}
impl LoanPermission {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Read => "loan:read",
            Self::Submit => "loan:submit",
            Self::Approve => "loan:approve",
            Self::Disburse => "loan:disburse",
            Self::Repay => "loan:repay",
            Self::Manage => "loan:manage",
            Self::Policy => "loan:policy",
            Self::Correct => "loan:correct",
            Self::ExitReview => "loan:exit-review",
            Self::Export => "loan:export",
            Self::PayrollPreparation => "payroll:prepare",
            Self::PayrollRecovery => "payroll:generate",
            Self::FnfPreparation => "payroll:fnf_prepare",
            Self::FnfReview => "payroll:fnf_approve",
            Self::FnfRecovery => "payroll:fnf_recovery",
            Self::HrExitApproval => "onboarding:manage",
        }
    }
}
/// Constructed at the authenticated service boundary, never deserialized from browser input.
#[derive(Clone, Debug)]
pub struct LoanActorScope {
    pub(crate) tenant_id: Uuid,
    pub(crate) user_id: Option<Uuid>,
    pub(crate) principal_id: Option<Uuid>,
    pub(crate) tenant_entitlements: Option<kabipay_common::entitlements::Entitlements>,
    pub(crate) organization_fence: Option<kabipay_organization_tenant::VerifiedPayrollFence>,
    pub(crate) permission: LoanPermission,
    pub(crate) scope: ScopeType,
    pub(crate) can_correct_company_payments: bool,
}
impl LoanActorScope {
    pub fn from_verified_claims(
        claims: &ClientClaims,
        tenant: Uuid,
        permission: LoanPermission,
    ) -> LoanResult<Self> {
        if tenant.is_nil()
            || claims.sub.is_nil()
            || claims.tenant_id != tenant
            || claims.iss != kabipay_common::context::CLIENT_JWT_ISSUER
        {
            return Err(LoanModuleError::Forbidden);
        }
        let scope = kabipay_common::client_data_scope::data_scope_from_claims(
            Some(claims),
            permission.wire(),
        )?;
        if matches!(permission, LoanPermission::PayrollPreparation | LoanPermission::PayrollRecovery | LoanPermission::FnfPreparation | LoanPermission::FnfReview | LoanPermission::FnfRecovery | LoanPermission::HrExitApproval)
            && scope != ScopeType::All
        {
            return Err(LoanModuleError::Forbidden);
        }
        Ok(Self {
            tenant_id: tenant,
            user_id: Some(claims.sub),
            principal_id: None,
            tenant_entitlements: None,
            organization_fence: None,
            permission,
            scope,
            can_correct_company_payments: kabipay_common::client_data_scope::data_scope_from_claims(
                Some(claims),
                "loan:correct",
            )
            .ok() == Some(ScopeType::All),
        })
    }
    /// Only the source runtime can construct this unforgeable proof after live
    /// company authorization and its local installation fence are checked.
    pub fn from_verified_organization_payroll(
        proof: &kabipay_organization_tenant::VerifiedPayrollAuthority<'_>,
    ) -> Self {
        Self {
            tenant_id: proof.tenant_id(),
            user_id: proof.local_user_id(),
            principal_id: proof
                .local_user_id()
                .is_none()
                .then(|| proof.principal_id()),
            tenant_entitlements: Some(proof.entitlements().clone()),
            organization_fence: Some(proof.fence()),
            permission: match proof.operation() {
                kabipay_organization_protocol::OrganizationOperation::PayrollDraft => LoanPermission::PayrollPreparation,
                _ => LoanPermission::PayrollRecovery,
            },
            scope: ScopeType::All,
            can_correct_company_payments: false,
        }
    }
    /// Bind metadata loaded by the trusted control-plane connection. Never use a
    /// company data transaction to construct this snapshot.
    pub fn with_tenant_entitlements(
        mut self,
        entitlements: kabipay_common::entitlements::Entitlements,
    ) -> LoanResult<Self> {
        entitlements.require_tenant(self.tenant_id)?;
        self.tenant_entitlements = Some(entitlements);
        Ok(self)
    }
    pub(crate) fn entitlements(&self) -> LoanResult<&kabipay_common::entitlements::Entitlements> {
        let context = self.tenant_entitlements
            .as_ref()
            .ok_or(LoanModuleError::PolicyUnavailable)?;
        context.require_tenant(self.tenant_id)?;
        Ok(context)
    }
    pub(crate) fn local_user(&self) -> LoanResult<Uuid> {
        self.user_id.ok_or(LoanModuleError::Forbidden)
    }
    pub(crate) async fn revalidate_organization(&self, tx: &sea_orm::DatabaseTransaction) -> LoanResult<()> {
        if let Some(fence) = &self.organization_fence {
            fence.revalidate(tx).await?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    fn claims() -> ClientClaims {
        ClientClaims {
            sub: Uuid::new_v4(),
            tenant_id: Uuid::new_v4(),
            iss: kabipay_common::context::CLIENT_JWT_ISSUER.into(),
            exp: 0,
            iat: 0,
            email: String::new(),
            employee_id: None,
            must_change_password: false,
            roles: vec!["ADMIN".into()],
            permissions: vec!["loan:read".into()],
            permission_scopes: HashMap::from([("loan:read".into(), "SELF".into())]),
            resource_scopes: HashMap::new(),
        }
    }
    #[test]
    fn fnf_recovery_requires_its_financial_capability_instead_of_hr_management() {
        let mut c=claims();
        c.permissions=vec!["onboarding:manage".into()];
        c.permission_scopes=HashMap::from([("onboarding:manage".into(),"ALL".into())]);
        assert!(LoanActorScope::from_verified_claims(&c,c.tenant_id,LoanPermission::FnfRecovery).is_err());
        c.permissions=vec!["payroll:fnf_recovery".into()];
        c.permission_scopes=HashMap::from([("payroll:fnf_recovery".into(),"ALL".into())]);
        assert!(LoanActorScope::from_verified_claims(&c,c.tenant_id,LoanPermission::FnfRecovery).is_ok());
        c.permission_scopes.insert("payroll:fnf_recovery".into(),"SELF".into());
        assert!(LoanActorScope::from_verified_claims(&c,c.tenant_id,LoanPermission::FnfRecovery).is_err());
    }
    #[test]
    fn exact_permission_and_tenant_are_required() {
        let c = claims();
        assert!(
            LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::Read).is_ok()
        );
        assert!(
            LoanActorScope::from_verified_claims(&c, Uuid::new_v4(), LoanPermission::Read).is_err()
        );
        assert!(
            LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::Approve).is_err()
        );
    }
    #[test]
    fn admin_role_and_resource_scope_cannot_supply_a_missing_exact_scope() {
        let mut c = claims();
        c.permission_scopes.clear();
        c.resource_scopes.insert("loan".into(), "ALL".into());
        assert!(
            LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::Read).is_err()
        );
    }

    #[test]
    fn payroll_posting_requires_generation_authority_instead_of_setup_authority() {
        let mut c = claims();
        c.permissions = vec!["payroll:manage".into()];
        c.permission_scopes = HashMap::from([("payroll:manage".into(), "ALL".into())]);
        assert!(LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::PayrollRecovery).is_err());
        c.permissions = vec!["payroll:generate".into()];
        c.permission_scopes = HashMap::from([("payroll:generate".into(), "ALL".into())]);
        assert!(LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::PayrollRecovery).is_ok());
    }

    #[test]
    fn payroll_preparation_has_separate_company_scope_and_cannot_construct_posting_authority() {
        let mut c = claims();
        c.permissions = vec!["payroll:prepare".into()];
        c.permission_scopes = HashMap::from([("payroll:prepare".into(), "ALL".into())]);
        assert!(LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::PayrollPreparation).is_ok());
        assert!(LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::PayrollRecovery).is_err());
        c.permission_scopes.insert("payroll:prepare".into(), "TEAM".into());
        assert!(LoanActorScope::from_verified_claims(&c, c.tenant_id, LoanPermission::PayrollPreparation).is_err());
    }
}
