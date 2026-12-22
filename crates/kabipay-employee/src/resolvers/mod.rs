//! GraphQL resolvers for kabipay-employee.
//!
//! Resolvers are the only place that imports `async_graphql`. Business logic lives
//! in `crate::services::*`. This keeps services unit-testable without a GraphQL ctx.

pub mod company_location_types;
#[cfg(test)]
mod department_tests;
pub mod department_types;
pub mod employee_export;
pub mod directory_order;
pub mod employee_controls;
pub mod tenant_roles;
#[cfg(test)]
mod guidance_tests;
pub mod mutation;
pub mod probation_policy;
pub mod probation_workflow;
pub mod probation_facts;
pub mod probation_tasks;
pub mod prejoining;
pub mod prejoining_options;
pub mod query;
pub mod scope;
pub mod types;

pub use mutation::MutationRoot;
pub use query::QueryRoot;
