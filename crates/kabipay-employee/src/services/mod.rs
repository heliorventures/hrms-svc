//! Business logic for kabipay-employee.
//!
//! Resolvers call these functions. Services are the only layer that touches SeaORM.

pub mod company_document_service;
pub mod document_file_service;
pub mod document_service;
pub mod directory_service;
pub mod employee_service;
pub mod employee_esic_service;
#[cfg(test)]
mod employee_esic_tests;
pub mod marital_status;
pub mod employee_uan_service;
#[cfg(test)]
mod employee_uan_tests;
pub mod employment_history_service;
pub mod guidance_service;
/// Pluggable file backends: `LOCAL` disk, S3/R2/MinIO (`s3_compat`), future Azure
pub mod object_store;
pub mod offboarding_fnf_service;
pub mod onboarding_service;
pub mod org_service;
pub mod department_service;
pub mod department_repository;
#[cfg(test)]
mod department_tests;
pub mod profile_extras_service;
pub mod imported_profile;
pub mod profile_change_service;
pub mod profile_payload_crypto;
pub mod profile_record_service;
pub mod rbac_admin_service;
pub mod rbac_access_policy;
pub mod separation_service;
pub mod finance_operation;
pub mod private_delivery;
pub mod private_ownership;
mod private_egress_policy;
mod private_delivery_policy;
pub mod funding_context;
pub mod exit_approval;
pub mod prejoining;
#[cfg(test)]
mod prejoining_tests;
pub mod company_location_service;
pub mod company_location_repository;
pub mod company_location_assignment_reader;

pub mod reporting_display;
