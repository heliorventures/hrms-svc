pub mod mutation;
pub mod query;
pub mod types;
pub mod bank;
pub mod liabilities;
pub mod salary_prepayment_correction;

#[derive(async_graphql::MergedObject)]
pub struct QueryRoot(
    pub query::PayrollQueryRoot,
    pub crate::loans::LoanQuery,
    pub crate::fnf::exit_resolvers::ExitReviewQuery,
    pub crate::fnf::resolvers::FnfQuery,
    pub crate::fnf::workspace_resolvers::FnfWorkspaceQuery,
    pub bank::BankQuery,
    pub liabilities::LiabilityQuery,
);
impl Default for QueryRoot {
    fn default() -> Self {
        Self(
            query::PayrollQueryRoot,
            crate::loans::LoanQuery,
            crate::fnf::exit_resolvers::ExitReviewQuery,
            crate::fnf::resolvers::FnfQuery,
            crate::fnf::workspace_resolvers::FnfWorkspaceQuery,
            bank::BankQuery,
            liabilities::LiabilityQuery,
        )
    }
}
#[derive(async_graphql::MergedObject)]
pub struct MutationRoot(
    pub mutation::PayrollMutationRoot,
    pub crate::loans::LoanMutation,
    pub crate::fnf::exit_resolvers::ExitReviewMutation,
    pub crate::fnf::resolvers::FnfMutation,
    pub crate::fnf::workspace_resolvers::FnfWorkspaceMutation,
    pub bank::BankMutation,
    pub liabilities::LiabilityMutation,
    pub salary_prepayment_correction::SalaryPrepaymentCorrectionMutation,
);
impl Default for MutationRoot {
    fn default() -> Self {
        Self(
            mutation::PayrollMutationRoot,
            crate::loans::LoanMutation,
            crate::fnf::exit_resolvers::ExitReviewMutation,
            crate::fnf::resolvers::FnfMutation,
            crate::fnf::workspace_resolvers::FnfWorkspaceMutation,
            bank::BankMutation,
            liabilities::LiabilityMutation,
            salary_prepayment_correction::SalaryPrepaymentCorrectionMutation,
        )
    }
}
