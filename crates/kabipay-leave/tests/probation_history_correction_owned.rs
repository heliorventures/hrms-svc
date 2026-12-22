//! Opt-in native command acceptance, isolated from the retained release cases.
#[path = "../../kabipay-tenant-maintenance/src/probation_owned_fixture.rs"]
mod owned_probation;
use kabipay_leave::services::{
    history_correction::{self, Review},
    policy_history::{review_policy_correction, PolicyCorrectionReview},
};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use uuid::Uuid;

async fn statement(db: &DatabaseConnection, sql: String) {
    db.execute(Statement::from_string(DbBackend::Postgres, sql))
        .await
        .unwrap();
}

async fn clone_posted_employee(db: &DatabaseConnection, tenant: Uuid) -> Uuid {
    let employee = Uuid::new_v4();
    let case = Uuid::new_v4();
    let event = Uuid::new_v4();
    let original = "c0050000-0000-4000-8000-000000000101";
    statement(db, format!(r#"DO $seed$ BEGIN
      IF NOT EXISTS(SELECT 1 FROM employee WHERE tenant_id='{tenant}' AND id='{original}' AND confirmation_provenance='HR_CONFIRMED') THEN
        RAISE EXCEPTION 'retained full-chain release acceptance is required first';
      END IF;
      INSERT INTO employee(id,tenant_id,employee_code,first_name,last_name,status,date_of_joining)
        SELECT '{employee}',tenant_id,'HIST-'||substr('{employee}',1,8),'Synthetic','Correction','ACTIVE',date_of_joining FROM employee WHERE tenant_id='{tenant}' AND id='{original}';
      INSERT INTO probation_case_revision SELECT (jsonb_populate_record(NULL::probation_case_revision,to_jsonb(c)||jsonb_build_object('id','{case}','employee_id','{employee}'))).* FROM probation_case_revision c WHERE c.tenant_id='{tenant}' AND c.employee_id='{original}' AND c.state='CONFIRMED';
      INSERT INTO probation_outcome_event SELECT (jsonb_populate_record(NULL::probation_outcome_event,to_jsonb(e)||jsonb_build_object('id','{event}','employee_id','{employee}','case_revision_id','{case}','release_status','COMPLETED'))).* FROM probation_outcome_event e WHERE e.tenant_id='{tenant}' AND e.employee_id='{original}' AND e.outcome='CONFIRMED';
      UPDATE employee e SET confirmation_date=o.confirmation_date,confirmation_provenance='HR_CONFIRMED',probation_classification='REQUIRED',probation_revision=o.probation_revision FROM employee o WHERE e.tenant_id='{tenant}' AND e.id='{employee}' AND o.id='{original}' AND o.tenant_id=e.tenant_id;
      INSERT INTO leave_balance SELECT (jsonb_populate_record(NULL::leave_balance,to_jsonb(b)||jsonb_build_object('id',gen_random_uuid(),'employee_id','{employee}'))).* FROM leave_balance b WHERE b.tenant_id='{tenant}' AND b.employee_id='{original}';
      INSERT INTO leave_accrual_enrollment SELECT (jsonb_populate_record(NULL::leave_accrual_enrollment,to_jsonb(b)||jsonb_build_object('employee_id','{employee}'))).* FROM leave_accrual_enrollment b WHERE b.tenant_id='{tenant}' AND b.employee_id='{original}';
      INSERT INTO leave_accrual_period SELECT (jsonb_populate_record(NULL::leave_accrual_period,to_jsonb(b)||jsonb_build_object('employee_id','{employee}'))).* FROM leave_accrual_period b WHERE b.tenant_id='{tenant}' AND b.employee_id='{original}';
      INSERT INTO leave_accrual_period_policy_evidence SELECT (jsonb_populate_record(NULL::leave_accrual_period_policy_evidence,to_jsonb(b)||jsonb_build_object('employee_id','{employee}'))).* FROM leave_accrual_period_policy_evidence b WHERE b.tenant_id='{tenant}' AND b.employee_id='{original}';
      INSERT INTO leave_carry_transfer SELECT (jsonb_populate_record(NULL::leave_carry_transfer,to_jsonb(b)||jsonb_build_object('employee_id','{employee}'))).* FROM leave_carry_transfer b WHERE b.tenant_id='{tenant}' AND b.employee_id='{original}';
      INSERT INTO leave_accrual_year_close_evidence SELECT (jsonb_populate_record(NULL::leave_accrual_year_close_evidence,to_jsonb(b)||jsonb_build_object('id',gen_random_uuid(),'employee_id','{employee}'))).* FROM leave_accrual_year_close_evidence b WHERE b.tenant_id='{tenant}' AND b.employee_id='{original}';
      INSERT INTO probation_release_reconciliation SELECT (jsonb_populate_record(NULL::probation_release_reconciliation,to_jsonb(b)||jsonb_build_object('id',gen_random_uuid(),'employee_id','{employee}','case_revision_id','{case}'))).* FROM probation_release_reconciliation b WHERE b.tenant_id='{tenant}' AND b.employee_id='{original}';
    END $seed$"#)).await;
    employee
}

#[tokio::test]
#[ignore = "requires explicitly receipted local full-chain Leave fixture"]
async fn probation_history_correction_is_atomic_linked_and_idempotent() {
    let (owner, tenant) = owned_probation::connect("controls_fixture").await;
    let employee = clone_posted_employee(&owner, tenant).await;
    let (db, _) = owned_probation::connect("leave").await;
    let actor = Uuid::parse_str("c0050000-0000-4000-8000-000000000007").unwrap();
    let leave_type = Uuid::parse_str("c0050000-0000-4000-8000-000000000002").unwrap();
    let version = Uuid::parse_str("c0050000-0000-4000-8000-000000000108").unwrap();
    let correction = review_policy_correction(
        &db,
        tenant,
        actor,
        PolicyCorrectionReview {
            original_version: version,
            mode: "MONTHLY",
            rate: Decimal::from(2),
            applicable_to: "ALL",
            carry_enabled: true,
            max_carry_days: Some(Decimal::ONE),
            expiry_mode: "CONFIRMATION_DELAYED",
            reason: "Synthetic reviewed corrected rate",
        },
    )
    .await
    .unwrap();
    let selections = [correction];
    let input = || Review {
        employee,
        leave_type,
        policy_corrections: &selections,
    };
    let reviewed = history_correction::preview(&db, tenant, actor, input())
        .await
        .expect("reviewed all-years preview must exist");
    assert_eq!(reviewed["years"].as_array().unwrap().len(), 3);
    let request = Uuid::new_v4();
    assert_eq!(
        history_correction::apply(
            &db,
            tenant,
            actor,
            request,
            input(),
            "Synthetic full history review",
            &reviewed
        )
        .await
        .unwrap(),
        request
    );
    assert_eq!(
        history_correction::apply(
            &db,
            tenant,
            actor,
            request,
            input(),
            "Synthetic full history review",
            &reviewed
        )
        .await
        .unwrap(),
        request
    );
    let posted = db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT (SELECT count(*) FROM leave_history_correction WHERE tenant_id='{tenant}' AND employee_id='{employee}') AS batches,(SELECT count(*) FROM probation_release_reconciliation WHERE tenant_id='{tenant}' AND employee_id='{employee}' AND revision=2) AS years,(SELECT count(*) FROM leave_history_balance_movement WHERE tenant_id='{tenant}' AND employee_id='{employee}') AS movements,(SELECT balance_days=3 FROM leave_balance WHERE tenant_id='{tenant}' AND employee_id='{employee}' AND year=2024) AS joining_ok,(SELECT carried_forward_days=3 FROM leave_balance WHERE tenant_id='{tenant}' AND employee_id='{employee}' AND year=2025) AS carry_ok"))).await.unwrap().unwrap();
    assert_eq!(posted.try_get::<i64>("", "batches").unwrap(), 1);
    assert_eq!(posted.try_get::<i64>("", "years").unwrap(), 3);
    assert_eq!(posted.try_get::<i64>("", "movements").unwrap(), 3);
    assert!(posted.try_get::<bool>("", "joining_ok").unwrap());
    assert!(posted.try_get::<bool>("", "carry_ok").unwrap());
    statement(&owner,format!("UPDATE leave_balance SET used_days=used_days+0.5,balance_days=balance_days-0.5 WHERE tenant_id='{tenant}' AND employee_id='{employee}' AND leave_type_id='{leave_type}' AND year=2024")).await;
    assert!(
        history_correction::preview(&db, tenant, actor, input())
            .await
            .is_err(),
        "later closed-year consumption must require a new close review before replaying carry"
    );
    statement(&owner,format!("UPDATE leave_balance SET used_days=used_days-0.5,balance_days=balance_days+0.5 WHERE tenant_id='{tenant}' AND employee_id='{employee}' AND leave_type_id='{leave_type}' AND year=2024")).await;
    assert!(
        history_correction::apply(
            &db,
            tenant,
            actor,
            request,
            Review {
                employee,
                leave_type,
                policy_corrections: &[]
            },
            "Synthetic full history review",
            &reviewed
        )
        .await
        .is_err(),
        "a request receipt must bind its canonical policy selection"
    );
    assert!(history_correction::apply(
        &db,
        tenant,
        actor,
        Uuid::new_v4(),
        input(),
        "Stale review",
        &reviewed
    )
    .await
    .is_err());
    assert!(
        history_correction::preview(&db, tenant, Uuid::new_v4(), input())
            .await
            .is_err()
    );
    let later_version = Uuid::parse_str("c0050000-0000-4000-8000-000000000008").unwrap();
    let reduction = review_policy_correction(
        &db,
        tenant,
        actor,
        PolicyCorrectionReview {
            original_version: later_version,
            mode: "MONTHLY",
            rate: Decimal::ONE,
            applicable_to: "ALL",
            carry_enabled: true,
            max_carry_days: Some(Decimal::ONE),
            expiry_mode: "STANDARD",
            reason: "Synthetic corrected later rate",
        },
    )
    .await
    .unwrap();
    let reductions = [reduction];
    let replacement = || Review {
        employee,
        leave_type,
        policy_corrections: &reductions,
    };
    let reduction_review = history_correction::preview(&db, tenant, actor, replacement())
        .await
        .unwrap();
    statement(&owner,format!("UPDATE leave_balance SET used_days=0.5,balance_days=balance_days-0.5 WHERE tenant_id='{tenant}' AND employee_id='{employee}' AND leave_type_id='{leave_type}' AND year=2026")).await;
    assert!(
        history_correction::apply(
            &db,
            tenant,
            actor,
            Uuid::new_v4(),
            replacement(),
            "Synthetic reduction review",
            &reduction_review
        )
        .await
        .is_err(),
        "a late-year consumed balance must reject the whole correction"
    );
    let unchanged=db.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT count(*) AS n FROM leave_history_balance_movement WHERE tenant_id='{tenant}' AND employee_id='{employee}'"))).await.unwrap().unwrap();
    assert_eq!(
        unchanged.try_get::<i64>("", "n").unwrap(),
        3,
        "no earlier year may post when a later-year safeguard rejects"
    );
}
