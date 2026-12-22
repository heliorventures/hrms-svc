use super::payroll_approval;
use kabipay_common::{
    context::ClientClaims, entitlements::Entitlements, KabiPayError, KabiPayResult,
};
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BankPermission {
    Prepare,
    Export,
    Reconcile,
    Configure,
    FnfCash,
    SalaryPaymentRefund,
}
impl BankPermission {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Prepare => "payroll:bank_prepare",
            Self::Export => "payroll:bank_export",
            Self::Reconcile => "payroll:bank_reconcile",
            Self::Configure => "payroll:bank_configure",
            Self::FnfCash => "payroll:fnf_cash_settle",
            Self::SalaryPaymentRefund => "payroll:salary_payment_refund",
        }
    }
}
pub struct BankActor {
    claims: ClientClaims,
    tenant: Uuid,
    permission: BankPermission,
}
impl BankActor {
    pub fn new(
        claims: &ClientClaims,
        tenant: Uuid,
        permission: BankPermission,
        entitlements: &Entitlements,
    ) -> KabiPayResult<Self> {
        payroll_approval::require_claims(claims, tenant, permission.wire())?;
        entitlements.require_tenant(tenant)?;
        entitlements.require("PAYROLL")?;
        if entitlements.currency() != Some("INR") {
            return Err(KabiPayError::Validation(
                "Payment operations currently require configured INR currency".into(),
            ));
        }
        Ok(Self {
            claims: claims.clone(),
            tenant,
            permission,
        })
    }
    pub fn tenant(&self) -> Uuid {
        self.tenant
    }
    pub fn user(&self) -> Uuid {
        self.claims.sub
    }
    pub fn require(&self, permission: BankPermission) -> KabiPayResult<()> {
        if self.permission != permission {
            return Err(KabiPayError::Forbidden(format!(
                "{} is required for this bank operation",
                permission.wire()
            )));
        }
        Ok(())
    }
    pub async fn lock(&self, tx: &DatabaseTransaction) -> KabiPayResult<()> {
        kabipay_payables::lock_current_identity(tx, self.tenant, self.user()).await?;
        kabipay_payables::lock(tx, self.tenant).await?;
        payroll_approval::require_current(tx, self.tenant, self.user(), self.permission.wire())
            .await
    }
    pub fn payable(&self) -> KabiPayResult<kabipay_payables::PayableAuthority> {
        let action = match self.permission {
            BankPermission::Prepare => kabipay_payables::Action::BankPrepare,
            BankPermission::Reconcile => kabipay_payables::Action::BankReconcile,
            BankPermission::FnfCash => kabipay_payables::Action::FnfCashSettle,
            BankPermission::SalaryPaymentRefund => kabipay_payables::Action::SalaryPaymentRefund,
            _ => {
                return Err(KabiPayError::Forbidden(
                    "Bank export/configuration cannot allocate or settle money".into(),
                ))
            }
        };
        kabipay_payables::PayableAuthority::local(&self.claims, self.tenant, action)
    }
}
