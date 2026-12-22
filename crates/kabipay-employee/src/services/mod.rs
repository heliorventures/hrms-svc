//! Business logic for kabipay-employee.
//!
//! Resolvers call these functions. Services are the only layer that touches SeaORM.

pub mod company_document_service;
pub mod company_location_assignment_reader;
pub mod company_location_repository;
pub mod company_location_service;
pub mod department_repository;
pub mod department_service;
#[cfg(test)]
mod department_tests;
pub mod directory_service;
pub mod document_file_service;
pub mod document_service;
pub mod employee_esic_service;
#[cfg(test)]
mod employee_esic_tests;
pub mod employee_export;
pub mod employee_service;
pub mod employee_code_service;
pub mod employee_create;
#[cfg(test)]
mod employee_controls_postgres_tests;
pub mod employee_uan_service;
#[cfg(test)]
mod employee_uan_tests;
pub mod employment_history_service;
pub mod exit_approval;
pub mod finance_operation;
pub mod funding_context;
pub mod guidance_service;
pub mod imported_profile;
pub mod marital_status;
/// Pluggable file backends: `LOCAL` disk, S3/R2/MinIO (`s3_compat`), future Azure
pub mod object_store;
pub mod offboarding_fnf_service;
pub mod onboarding_service;
pub mod org_service;
pub mod prejoining;
#[cfg(test)]
mod prejoining_tests;
pub mod private_delivery;
mod private_delivery_policy;
mod private_egress_policy;
pub mod private_ownership;
pub mod probation;
pub mod probation_admission;
pub mod probation_applicability;
#[cfg(test)]
mod probation_applicability_tests;
pub mod probation_authority;
pub mod probation_case;
pub mod probation_decision;
pub mod probation_facts;
pub mod probation_legacy;
pub mod probation_notifications;
pub mod probation_policy;
#[cfg(test)]
mod probation_policy_tests;
#[cfg(test)]
mod probation_postgres_tests;
pub mod profile_change_service;
pub mod profile_extras_service;
pub mod profile_payload_crypto;
pub mod profile_record_service;
pub mod rbac_access_policy;
pub mod rbac_admin_service;
pub mod tenant_role_delegation;
pub mod tenant_role_lifecycle;
pub mod separation_service;

pub mod reporting_display;
