//! Sole financial writer for final settlements; Employee owns employment and clearance.
pub mod calculation;
pub(crate) mod coordination;
mod decision_authority;
pub mod draft;
mod empty_review;
pub mod exit_resolvers;
pub mod finalize;
pub mod http;
mod integrity;
pub mod legacy;
pub mod model;
pub mod payroll_context;
pub mod policy;
pub mod resolvers;
mod review;
pub(crate) mod source;
mod statement_finalize;
mod statement_loan_projection;
mod statement_loans;
pub mod statement_math;
pub mod statement_model;
mod statement_prepare;
pub mod statement_review;
mod statement_sources;
mod types;
pub mod valuation_command;
pub mod valuation_facts;
pub mod valuation_model;
pub mod worker;
mod workspace_access;
pub mod workspace_resolvers;

#[cfg(test)]
mod operation_date_tests;
