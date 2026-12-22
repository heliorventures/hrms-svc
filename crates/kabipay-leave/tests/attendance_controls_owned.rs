//! Actual service acceptance in random schemas of the explicit owned controls DBs.
//! Prerequisite tables come from entity shapes; 0139 and 0151 SQL run unchanged.
//! This is not acceptance of the complete tenant Liquibase chain or deployed ACLs.
#[path = "support/attendance_controls.rs"]
mod owned;
use chrono::{Datelike, Duration, NaiveDate};

use kabipay_common::tenant_business_clock::TenantBusinessClock;
use kabipay_db_entities::tenant::{
    d0005_auth_rbac::{
        permission, permission_scope, role, role_permission, user as account, user_role,
    },
    d0007_employee_core::employee,
    d0010_time_shift_roster::*,
    d0011_leave::leave_type,
    d0028_master_data::master_data,
    d0078_comp_off::*,
    d0097_location_working_calendar::*,
};
use kabipay_leave::services::{
    comp_off, comp_off_automatic as automatic,
    comp_off_earning_approval::{decide, EarningDecision},
};
use owned::{execute, table, value};
use rust_decimal::Decimal;
use sea_orm::{
    AccessMode, ConnectionTrait, DatabaseConnection, DbBackend, IsolationLevel, Statement,
    TransactionTrait,
};
use serde_json::Value;
use uuid::Uuid;

async fn employee_row(db: &DatabaseConnection, tenant: Uuid, id: Uuid, user: Uuid) {
    execute(db,"INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining,is_deleted,created_at,updated_at) VALUES($1,$2,$3,$4,'Owned','Controls','ACTIVE','2020-01-01',false,NOW(),NOW())",vec![id.into(),tenant.into(),user.into(),id.to_string().into()]).await;
}
fn cdata(xml: &str, schema: &str, index: usize) -> String {
    xml.split("<![CDATA[")
        .nth(index)
        .unwrap()
        .split("]]>")
        .next()
        .unwrap()
        .replace("${schema}", schema)
}
async fn collect(
    db: &DatabaseConnection,
    tenant: Uuid,
    employee: Uuid,
    date: NaiveDate,
    clock: TenantBusinessClock,
) {
    let tx = db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadWrite),
        )
        .await
        .unwrap();
    automatic::lock_employee_for_reconciliation(&tx, tenant, employee)
        .await
        .unwrap();
    let evidence = kabipay_attendance::comp_off_evidence::read_evidence(
        &tx,
        tenant,
        employee,
        date,
        clock,
        chrono::Utc::now(),
    )
    .await
    .unwrap();
    automatic::reconcile_evidence_in_transaction(
        &tx,
        tenant,
        employee,
        date,
        clock.now_date(),
        clock,
        evidence.half_units,
        evidence.review_required,
        evidence.snapshot,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
async fn reviewed(db: &DatabaseConnection) -> (Uuid, i64, Value) {
    let row = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT id,version,snapshot FROM comp_off_auto_source",
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "id").unwrap(),
        row.try_get("", "version").unwrap(),
        row.try_get("", "snapshot").unwrap(),
    )
}

#[tokio::test]
#[ignore = "explicit owned controls PostgreSQL manifest required"]
async fn pending_earning_fresh_review_and_atomic_audit_rollback() {
    let (db, owner, schema) = owned::fixture("leave").await;
    macro_rules! tables { ($($e:expr),*)=>{$(table(&db,$e).await;)*}; }
    tables!(
        account::Entity,
        role::Entity,
        permission::Entity,
        user_role::Entity,
        role_permission::Entity,
        permission_scope::Entity,
        employee::Entity,
        master_data::Entity,
        leave_type::Entity,
        comp_off_policy::Entity,
        comp_off_claim::Entity,
        comp_off_credit::Entity,
        comp_off_allocation::Entity,
        attendance::Entity,
        attendance_regularization::Entity,
        shift::Entity,
        employee_shift::Entity,
        roster_slot::Entity,
        working_calendar_profile::Entity,
        employee_location_assignment::Entity,
        weekly_off_policy_version::Entity,
        holiday_calendar::Entity,
        holiday::Entity
    );
    db.execute_unprepared("ALTER TABLE comp_off_policy DROP COLUMN auto_activated_at,DROP COLUMN earning_approval_mode; ALTER TABLE comp_off_credit DROP COLUMN auto_source_id; ALTER TABLE comp_off_credit ADD CONSTRAINT chk_comp_off_credit_units CHECK(earned_units IN(0.5,1));").await.unwrap();
    let automatic_xml=include_str!("../../../../hrms-database/changelog/migrations/0139_comp_off_automatic/comp_off_automatic.xml");
    db.execute_unprepared(&cdata(automatic_xml, &schema, 1))
        .await
        .unwrap();
    db.execute_unprepared("INSERT INTO comp_off_policy(id,tenant_id,leave_type_id,enabled,auto_activated_at,validity_days,claim_deadline_days,allow_approved_leave_cancellation,created_at,updated_at) VALUES(gen_random_uuid(),gen_random_uuid(),gen_random_uuid(),false,NOW(),30,7,false,NOW(),NOW())").await.unwrap();
    let xml=include_str!("../../../../hrms-database/changelog/migrations/0151_attendance_approval_controls/attendance_approval_controls.xml");
    let migration = cdata(xml, &schema, 1);
    let rollback = cdata(xml, &schema, 2);
    db.execute_unprepared(&migration).await.unwrap();
    assert_eq!(
        value::<String>(
            &db,
            "SELECT earning_approval_mode AS value FROM comp_off_policy",
            vec![]
        )
        .await,
        "AUTO_CREDIT"
    );
    db.execute_unprepared(&rollback).await.unwrap();
    db.execute_unprepared(&migration).await.unwrap();
    let tenant = Uuid::new_v4();
    let employee = Uuid::new_v4();
    let user = Uuid::new_v4();
    let actor = Uuid::new_v4();
    let actor_role = Uuid::new_v4();
    let actor_permission = Uuid::new_v4();
    execute(&db,"INSERT INTO \"user\"(id,tenant_id,username,password_hash,must_change_password,is_active,mfa_enabled,is_deleted,created_at,updated_at) VALUES($1,$2,'Owned comp-off reviewer','synthetic-unused',false,true,false,false,NOW(),NOW())",vec![actor.into(),tenant.into()]).await;
    execute(&db,"INSERT INTO role(id,tenant_id,name,is_system_role,is_deleted,created_at,updated_at) VALUES($1,$2,'Explicit owned comp-off authority',false,false,NOW(),NOW())",vec![actor_role.into(),tenant.into()]).await;
    execute(&db,"INSERT INTO permission(id,resource,action,module_id,created_at,updated_at) VALUES($1,'leave','manage',$2,NOW(),NOW())",vec![actor_permission.into(),Uuid::new_v4().into()]).await;
    execute(
        &db,
        "INSERT INTO user_role(user_id,role_id,assigned_at) VALUES($1,$2,NOW())",
        vec![actor.into(), actor_role.into()],
    )
    .await;
    execute(
        &db,
        "INSERT INTO role_permission(role_id,permission_id,created_at) VALUES($1,$2,NOW())",
        vec![actor_role.into(), actor_permission.into()],
    )
    .await;
    execute(&db,"INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type,created_at) VALUES($1,$2,$3,'leave','manage','ALL',NOW())",vec![Uuid::new_v4().into(),tenant.into(),actor_role.into()]).await;
    let leave_type = Uuid::new_v4();
    let shift = Uuid::new_v4();
    employee_row(&db, tenant, employee, user).await;
    let clock = TenantBusinessClock::from_name("UTC").unwrap();
    let today = clock.now_date();
    let date = today - Duration::days(i64::from(today.weekday().number_from_monday()));
    execute(&db,"INSERT INTO leave_type(id,tenant_id,name,code,is_paid,carry_forward,sandwich_rule,half_day_allowed,requires_document,is_deleted,created_at,updated_at) VALUES($1,$2,'Comp-off','COMP_OFF',true,false,false,true,false,false,NOW(),NOW())",vec![leave_type.into(),tenant.into()]).await;
    let policy = comp_off::upsert_policy(
        &db,
        tenant,
        None,
        None,
        Some(employee),
        true,
        30,
        7,
        None,
        None,
        None,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(policy.earning_approval_mode, "DISCOVER_THEN_HR_APPROVE");
    execute(
        &db,
        "UPDATE comp_off_policy SET auto_activated_at=$1::date::timestamptz",
        vec![(date - Duration::days(1)).into()],
    )
    .await;
    execute(
        &db,
        "INSERT INTO working_calendar_profile VALUES($1,$2,1,$3,NOW(),NOW())",
        vec![
            tenant.into(),
            (date - Duration::days(1)).into(),
            actor.into(),
        ],
    )
    .await;
    execute(&db,"INSERT INTO weekly_off_policy_version(id,tenant_id,effective_from,inherits_default,fixed_weekdays,saturday_ordinals,created_by,created_at) VALUES($1,$2,$3,false,'[7]','[]',$4,NOW())",vec![Uuid::new_v4().into(),tenant.into(),(date-Duration::days(1)).into(),actor.into()]).await;
    execute(&db,"INSERT INTO shift(id,tenant_id,name,work_hours,is_night_shift,created_at,updated_at) VALUES($1,$2,'Day',8,false,NOW(),NOW())",vec![shift.into(),tenant.into()]).await;
    execute(&db,"INSERT INTO employee_shift(id,tenant_id,employee_id,shift_id,effective_from,created_at,updated_at) VALUES($1,$2,$3,$4,$5,NOW(),NOW())",vec![Uuid::new_v4().into(),tenant.into(),employee.into(),shift.into(),date.into()]).await;
    execute(&db,"INSERT INTO attendance(id,tenant_id,employee_id,work_date,check_in_time,check_out_time,created_at,updated_at) VALUES($1,$2,$3,$4,'09:00','17:00',NOW(),NOW())",vec![Uuid::new_v4().into(),tenant.into(),employee.into(),date.into()]).await;
    db.execute_unprepared("CREATE TABLE attendance_day_window(tenant_id uuid,work_date date,starts_at timestamptz,ends_at timestamptz,timezone text,boundary_minutes int,policy_version_id uuid); CREATE TABLE attendance_day_profile(tenant_id uuid,revision bigint,legacy_activation_date date); CREATE TABLE attendance_day_policy_version(tenant_id uuid,id uuid,effective_work_date date,boundary_minutes int,timezone text,superseded_at timestamptz)").await.unwrap();
    execute(&db,"UPDATE comp_off_policy SET monthly_earning_limit=0.5,updated_at=clock_timestamp() WHERE tenant_id=$1",vec![tenant.into()]).await;
    collect(&db, tenant, employee, date, clock).await;
    assert_eq!(
        value::<String>(
            &db,
            "SELECT status AS value FROM comp_off_auto_source",
            vec![]
        )
        .await,
        "RETRY"
    );
    execute(&db,"UPDATE comp_off_policy SET monthly_earning_limit=NULL,validity_days=1,updated_at=clock_timestamp() WHERE tenant_id=$1",vec![tenant.into()]).await;
    collect(&db, tenant, employee, date, clock).await;
    assert_eq!(
        automatic::pending_units(&db, tenant, employee)
            .await
            .unwrap(),
        Decimal::ZERO
    );
    execute(&db,"UPDATE comp_off_policy SET validity_days=30,updated_at=clock_timestamp() WHERE tenant_id=$1",vec![tenant.into()]).await;
    collect(&db, tenant, employee, date, clock).await;
    assert_eq!(
        automatic::pending_units(&db, tenant, employee)
            .await
            .unwrap(),
        Decimal::ONE
    );
    assert_eq!(
        comp_off::balance(&db, tenant, employee, today)
            .await
            .unwrap()
            .0,
        Decimal::ZERO
    );
    let tx = db.begin().await.unwrap();
    assert!(comp_off::reserve_for_leave(
        &tx,
        tenant,
        employee,
        Uuid::new_v4(),
        leave_type,
        today,
        &[(today, Decimal::ONE)]
    )
    .await
    .is_err());
    tx.rollback().await.unwrap();
    let (id, version, snapshot) = reviewed(&db).await;

    // Direct service calls still enforce tenant and non-self safety.
    assert!(decide(
        &db,
        tenant,
        clock,
        EarningDecision {
            source_id: id,
            actor: user,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: true,
            reason: "Verified source"
        }
    )
    .await
    .is_err());
    assert!(decide(
        &db,
        Uuid::new_v4(),
        clock,
        EarningDecision {
            source_id: id,
            actor,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: true,
            reason: "Verified source"
        }
    )
    .await
    .is_err());
    decide(
        &db,
        tenant,
        clock,
        EarningDecision {
            source_id: id,
            actor,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: false,
            reason: "Evidence requires correction",
        },
    )
    .await
    .unwrap();
    collect(&db, tenant, employee, date, clock).await;
    assert_eq!(
        value::<String>(
            &db,
            "SELECT status AS value FROM comp_off_auto_source",
            vec![]
        )
        .await,
        "REJECTED"
    );
    execute(
        &db,
        "UPDATE attendance SET check_out_time='13:00',updated_at=NOW()",
        vec![],
    )
    .await;
    assert!(decide(
        &db,
        tenant,
        clock,
        EarningDecision {
            source_id: id,
            actor,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: true,
            reason: "Verified source"
        }
    )
    .await
    .is_err());
    assert_eq!(
        automatic::pending_units(&db, tenant, employee)
            .await
            .unwrap(),
        Decimal::new(5, 1)
    );
    assert_eq!(
        value::<i64>(&db, "SELECT COUNT(*) AS value FROM comp_off_credit", vec![]).await,
        0
    );
    let (id, version, snapshot) = reviewed(&db).await;
    db.execute_unprepared("CREATE FUNCTION reject_earning_audit() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RAISE EXCEPTION 'owned audit failure'; END$$; CREATE TRIGGER reject_earning_audit BEFORE INSERT ON comp_off_auto_event FOR EACH ROW WHEN(NEW.actor_user_id IS NOT NULL) EXECUTE FUNCTION reject_earning_audit()").await.unwrap();
    assert!(decide(
        &db,
        tenant,
        clock,
        EarningDecision {
            source_id: id,
            actor,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: true,
            reason: "Atomic rollback check"
        }
    )
    .await
    .is_err());
    assert_eq!(
        value::<i64>(&db, "SELECT COUNT(*) AS value FROM comp_off_credit", vec![]).await,
        0
    );
    assert_eq!(
        value::<String>(
            &db,
            "SELECT status AS value FROM comp_off_auto_source",
            vec![]
        )
        .await,
        "PENDING_APPROVAL"
    );
    db.execute_unprepared("DROP TRIGGER reject_earning_audit ON comp_off_auto_event; DROP FUNCTION reject_earning_audit()").await.unwrap();
    decide(
        &db,
        tenant,
        clock,
        EarningDecision {
            source_id: id,
            actor,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: true,
            reason: "Verified corrected shift",
        },
    )
    .await
    .unwrap();
    assert_eq!(
        comp_off::balance(&db, tenant, employee, today)
            .await
            .unwrap()
            .0,
        Decimal::new(5, 1)
    );
    assert_eq!(
        automatic::pending_units(&db, tenant, employee)
            .await
            .unwrap(),
        Decimal::ZERO
    );
    assert!(
        comp_off::submit_claim(&db, tenant, employee, today, date, Decimal::ONE, None)
            .await
            .is_err(),
        "manual claim cannot duplicate earned automatic credit"
    );
    comp_off::submit_claim(
        &db,
        tenant,
        employee,
        today,
        date,
        Decimal::new(5, 1),
        Some("remaining worked half".into()),
    )
    .await
    .unwrap();
    collect(&db, tenant, employee, date, clock).await;
    assert_eq!(
        value::<String>(
            &db,
            "SELECT status AS value FROM comp_off_auto_source",
            vec![]
        )
        .await,
        "HR_REVIEW",
        "manual claim changes must reopen approved earning evidence review"
    );
    assert!(
        comp_off::submit_claim(&db, tenant, employee, today, date, Decimal::new(5, 1), None)
            .await
            .is_err()
    );
    assert!(decide(
        &db,
        tenant,
        clock,
        EarningDecision {
            source_id: id,
            actor,
            expected_version: version,
            expected_snapshot: &snapshot,
            approve: true,
            reason: "Verified corrected shift"
        }
    )
    .await
    .is_err());
    assert_eq!(
        value::<i64>(
            &db,
            "SELECT COUNT(*) AS value FROM comp_off_auto_event WHERE actor_user_id IS NOT NULL",
            vec![]
        )
        .await,
        2
    );
    db.execute_unprepared("UPDATE comp_off_credit SET reserved_units=0.5; UPDATE attendance SET check_out_time='10:00',updated_at=NOW()").await.unwrap();
    collect(&db, tenant, employee, date, clock).await;
    assert_eq!(
        value::<String>(
            &db,
            "SELECT status AS value FROM comp_off_auto_source",
            vec![]
        )
        .await,
        "HR_REVIEW"
    );
    assert_eq!(
        value::<Decimal>(
            &db,
            "SELECT earned_units AS value FROM comp_off_credit",
            vec![]
        )
        .await,
        Decimal::new(5, 1)
    );
    assert!(db.execute_unprepared(&rollback).await.is_err());
    owned::cleanup(db, owner, schema).await;
}
