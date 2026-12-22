//! Attendance domain library used by the subgraph binary and integration tests.

mod resolvers;
mod services;

pub use resolvers::{MutationRoot, QueryRoot};
pub use services::attendance_day;
pub use services::attendance_day_runtime::{sweep_expired_attendance, sweep_expired_attendance_batch, ExpirySweepResult};
pub use services::comp_off_evidence;

/// Public attendance-management types supported for integration consumers.
///
/// Keep this facade intentionally narrow. Task 4B may add only the
/// regularization-specific types or functions its integration tests require.
pub mod attendance_management {
    pub use crate::services::attendance_management_service::AttendancePage;
    pub use crate::services::attendance_regularization_service::{
        create_managed_attendance_segment_in_transaction, ManagedCreateCommand, SegmentInstants,
        SegmentTimes,
    };
}



pub mod organization;
pub mod email_alerts;

mod timesheet_email;
