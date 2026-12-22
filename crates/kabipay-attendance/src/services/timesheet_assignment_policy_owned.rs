//! Real entry/update/submission writers in a separate random owned migration schema.
#[path = "../../../kabipay-leave/tests/support/attendance_controls.rs"]
mod owned;
use crate::services::{
    attendance_service as entries, hrms_master_service as master,
    timesheet_project_assignment_service as assignments,
};
use chrono::{Datelike, Duration};
use kabipay_db_entities::tenant::{
    d0007_employee_core::employee,
    d0010_time_shift_roster::{
        timesheet_entry, timesheet_project_assignment, timesheet_week_batch,
    },
    d0028_master_data::master_data,
};
use owned::{execute, table, value};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use uuid::Uuid;
async fn employee_row(db: &DatabaseConnection, tenant: Uuid, id: Uuid, user: Uuid) {
    execute(db,"INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining,is_deleted,created_at,updated_at) VALUES($1,$2,$3,$4,'Owned','Controls','ACTIVE','2020-01-01',false,NOW(),NOW())",vec![id.into(),tenant.into(),user.into(),id.to_string().into()]).await;
}
#[tokio::test]
#[ignore = "explicit owned controls PostgreSQL manifest required"]
async fn strict_assignment_guards_real_entry_writers_and_submission() {
    let (db, owner, schema) = owned::fixture("migration").await;
    table(&db, employee::Entity).await;
    table(&db, master_data::Entity).await;
    table(&db, timesheet_entry::Entity).await;
    table(&db, timesheet_project_assignment::Entity).await;
    table(&db, timesheet_week_batch::Entity).await;
    let tenant = Uuid::new_v4();
    let employee = Uuid::new_v4();
    employee_row(&db, tenant, employee, Uuid::new_v4()).await;
    let today = chrono::Utc::now().date_naive();
    master::upsert_catalog_row(
        &db,
        tenant,
        master::CAT_TIMESHEET_PROJECT,
        "CLIENT",
        "Client",
        None,
    )
    .await
    .unwrap();
    master::upsert_catalog_row(
        &db,
        tenant,
        master::CAT_TIMESHEET_TASK,
        "CLIENT",
        r#"["DEV"]"#,
        None,
    )
    .await
    .unwrap();
    master::upsert_policy_json(&db,tenant,master::CAT_TIMESHEET_LOCK,r#"{"editableWeekSpan":2,"lockApprovedEntries":true,"projectAssignmentMode":"ASSIGNED_ONLY"}"#).await.unwrap();
    let create = || {
        entries::create_timesheet_entry(
            &db,
            tenant,
            employee,
            today,
            Decimal::ONE,
            Some("CLIENT".into()),
            Some("[task:DEV] work".into()),
        )
    };
    assert!(create().await.is_err());
    assignments::set_assignments_for_employee(&db, tenant, employee, vec!["CLIENT".into()], None)
        .await
        .unwrap();
    assert!(entries::create_timesheet_entry(
        &db,
        tenant,
        employee,
        today,
        Decimal::ONE,
        Some("CLIENT".into()),
        Some("[task:OTHER] work".into())
    )
    .await
    .is_err());
    let held = db.begin().await.unwrap();
    super::lock_employee_use(&held, tenant, employee)
        .await
        .unwrap();
    super::assert_entry_catalogue(
        &held,
        tenant,
        employee,
        Some("CLIENT"),
        Some("[task:DEV] work"),
    )
    .await
    .unwrap();
    let concurrent = db.clone();
    let mut deactivate = tokio::spawn(async move {
        concurrent
            .execute_unprepared(
                "UPDATE master_data SET is_active=false WHERE category='TIMESHEET_PROJECT'",
            )
            .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), &mut deactivate)
            .await
            .is_err(),
        "catalogue deactivation must wait for an in-flight entry validation"
    );
    held.commit().await.unwrap();
    deactivate.await.unwrap().unwrap();
    assert!(create().await.is_err());
    execute(
        &db,
        "UPDATE master_data SET is_active=true WHERE category='TIMESHEET_PROJECT'",
        vec![],
    )
    .await;
    let row = create().await.unwrap();
    assignments::set_assignments_for_employee(&db, tenant, employee, vec![], None)
        .await
        .unwrap();
    assert!(entries::update_timesheet_entry(
        &db,
        tenant,
        employee,
        row.id,
        today,
        Decimal::ONE,
        Some("CLIENT".into()),
        Some("[task:DEV] work".into())
    )
    .await
    .is_err());
    let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
    assert!(
        crate::services::timesheet_batch_service::submit_timesheet_week(
            &db, &db, tenant, employee, monday
        )
        .await
        .is_err()
    );
    assert_eq!(
        value::<i64>(
            &db,
            "SELECT COUNT(*) AS value FROM timesheet_week_batch",
            vec![]
        )
        .await,
        0
    );
    master::upsert_policy_json(
        &db,
        tenant,
        master::CAT_TIMESHEET_LOCK,
        r#"{"editableWeekSpan":2,"lockApprovedEntries":true}"#,
    )
    .await
    .unwrap();
    assert!(create().await.is_ok());
    execute(
        &db,
        "UPDATE master_data SET is_active=false WHERE category='TIMESHEET_PROJECT'",
        vec![],
    )
    .await;
    assert!(create().await.is_err());
    assert_eq!(
        value::<i64>(
            &db,
            "SELECT COUNT(*) AS value FROM timesheet_entry WHERE NOT is_deleted",
            vec![]
        )
        .await,
        2
    );
    owned::cleanup(db, owner, schema).await;
}
