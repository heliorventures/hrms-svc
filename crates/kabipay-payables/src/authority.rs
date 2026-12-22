//! Opaque current local or sealed operation-specific organization authority.
use kabipay_common::{
    context::{ClientClaims, ScopeType, CLIENT_JWT_ISSUER},
    KabiPayError, KabiPayResult,
};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    PayrollPrepare,
    PayrollGenerate,
    PayrollReview,
    PayrollConfigure,
    ExpensePay,
    ExpenseTaxReview,
    ExpenseTaxConfigure,
    FnfPrepare,
    FnfApprove,
    FnfConfigure,
    FnfRecovery,
    FnfCashSettle,
    SalaryPaymentRefund,
    BankPrepare,
    BankReconcile,
}
impl Action {
    pub fn permission(self) -> &'static str {
        match self {
            Self::PayrollPrepare => "payroll:prepare",
            Self::PayrollGenerate => "payroll:generate",
            Self::PayrollReview => "payroll:approve",
            Self::PayrollConfigure => "payroll:review_configure",
            Self::ExpensePay => "expense:pay",
            Self::ExpenseTaxReview => "expense:tax_review",
            Self::ExpenseTaxConfigure => "expense:tax_configure",
            Self::FnfPrepare => "payroll:fnf_prepare",
            Self::FnfApprove => "payroll:fnf_approve",
            Self::FnfConfigure => "payroll:fnf_configure",
            Self::FnfRecovery => "payroll:fnf_recovery",
            Self::FnfCashSettle => "payroll:fnf_cash_settle",
            Self::SalaryPaymentRefund => "payroll:salary_payment_refund",
            Self::BankPrepare => "payroll:bank_prepare",
            Self::BankReconcile => "payroll:bank_reconcile",
        }
    }
}
pub struct PayableAuthority {
    tenant: Uuid,
    identity: AuthorityIdentity,
    action: Action,
}
enum AuthorityIdentity {
    Local(Uuid),
    Organization(kabipay_organization_tenant::VerifiedPayrollFence),
}
impl PayableAuthority {
    pub fn local(claims: &ClientClaims, tenant: Uuid, action: Action) -> KabiPayResult<Self> {
        if tenant.is_nil()
            || claims.sub.is_nil()
            || claims.tenant_id != tenant
            || claims.iss != CLIENT_JWT_ISSUER
            || kabipay_common::client_data_scope::data_scope_from_claims(
                Some(claims),
                action.permission(),
            )? != ScopeType::All
        {
            return Err(KabiPayError::Forbidden(format!(
                "{} requires verified ALL authority",
                action.permission()
            )));
        }
        Ok(Self {
            tenant,
            identity: AuthorityIdentity::Local(claims.sub),
            action,
        })
    }
    pub fn tenant(&self) -> Uuid {
        self.tenant
    }
    /// A delegated local account keeps its sealed grant authority kind.
    pub fn organization(proof: &kabipay_organization_tenant::VerifiedPayrollAuthority<'_>) -> Self {
        let action = match proof.operation() {
            kabipay_organization_protocol::OrganizationOperation::PayrollDraft => {
                Action::PayrollPrepare
            }
            _ => Action::PayrollGenerate,
        };
        Self {
            tenant: proof.tenant_id(),
            identity: AuthorityIdentity::Organization(proof.fence()),
            action,
        }
    }
    pub fn local_user(&self) -> Option<Uuid> {
        match &self.identity {
            AuthorityIdentity::Local(user) => Some(*user),
            AuthorityIdentity::Organization(fence) => fence.local_user_id(),
        }
    }
    pub fn principal_id(&self) -> Option<Uuid> {
        match &self.identity {
            AuthorityIdentity::Local(_) => None,
            AuthorityIdentity::Organization(fence) => fence
                .local_user_id()
                .is_none()
                .then(|| fence.principal_id()),
        }
    }
    pub fn require_local_user(&self) -> KabiPayResult<Uuid> {
        self.local_user().ok_or_else(|| {
            KabiPayError::Forbidden("this financial action requires a local user".into())
        })
    }
    pub fn context(&self) -> serde_json::Value {
        match &self.identity {
            AuthorityIdentity::Local(_) => serde_json::json!({}),
            AuthorityIdentity::Organization(fence) => fence.context(),
        }
    }
    pub(crate) fn is_organization(&self) -> bool {
        matches!(&self.identity, AuthorityIdentity::Organization(_))
    }
    pub fn action(&self) -> Action {
        self.action
    }
    pub async fn revalidate(&self, db: &DatabaseTransaction) -> KabiPayResult<()> {
        let user = match &self.identity {
            AuthorityIdentity::Organization(fence) => return fence.revalidate(db).await,
            AuthorityIdentity::Local(user) => *user,
        };
        lock_current_identity(db, self.tenant, user).await?;
        if kabipay_common::important_email::current_email_permission_scope(
            db,
            self.tenant,
            user,
            self.action.permission(),
        )
        .await?
            != Some(ScopeType::All)
        {
            return Err(KabiPayError::Forbidden(format!(
                "{} requires current ALL authority",
                self.action.permission()
            )));
        }
        Ok(())
    }
    pub(crate) fn require(&self, actions: &[Action]) -> KabiPayResult<()> {
        if !actions.contains(&self.action) {
            return Err(KabiPayError::Forbidden(
                "this capability cannot perform the payable transition".into(),
            ));
        }
        Ok(())
    }
}

/// Must precede Loans/input/payables locks. Serializes current account and employment changes.
pub async fn lock_current_identity(
    db: &DatabaseTransaction,
    tenant: Uuid,
    user_id: Uuid,
) -> KabiPayResult<()> {
    crate::store::lock_authority(db, tenant).await?;
    if user_id.is_nil() {
        return Err(KabiPayError::Unauthorised);
    }
    let user = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT is_active,is_deleted FROM \"user\" WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
            [tenant.into(), user_id.into()],
        ))
        .await?
        .ok_or(KabiPayError::Unauthorised)?;
    if !user.try_get::<bool>("", "is_active")? || user.try_get::<bool>("", "is_deleted")? {
        return Err(KabiPayError::Unauthorised);
    }
    let employees=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT id,status,is_deleted FROM employee WHERE tenant_id=$1 AND user_id=$2 ORDER BY id FOR UPDATE",[tenant.into(),user_id.into()])).await?;
    if employees.len() > 1 {
        return Err(KabiPayError::Forbidden(
            "ambiguous current employment cannot authorize a financial command".into(),
        ));
    }
    for row in employees {
        if row.try_get::<bool>("", "is_deleted")?
            || !matches!(
                row.try_get::<String>("", "status")?.as_str(),
                "ACTIVE" | "PROBATION" | "ON_LEAVE"
            )
        {
            return Err(KabiPayError::Forbidden(
                "current active employment or an unlinked company administrator is required".into(),
            ));
        }
    }
    Ok(())
}
