//! Shared payroll domain used by the subgraph and local tenant importer.
pub mod resolvers;
pub mod services;
pub mod loans;
pub mod fnf;



pub mod organization;
pub mod email_alerts;
pub mod organization_jobs;
pub mod organization_job_state;
pub mod organization_job_worker;

#[cfg(test)]
mod metadata_test_support;

#[cfg(test)]
mod salary_correction_contract_tests;

mod email_emit;
