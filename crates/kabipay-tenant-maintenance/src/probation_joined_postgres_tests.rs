//! Actual HOD -> HR producer and durable consumer, using restricted logins.
use chrono::NaiveDate;
use kabipay_common::context::ScopeType;
use kabipay_employee::services::{probation_case, probation_decision, probation_policy};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use uuid::Uuid;

async fn sql(db: &DatabaseConnection, text: String) {
    db.execute(Statement::from_string(DbBackend::Postgres, text))
        .await
        .unwrap();
}
#[tokio::test]
#[ignore = "requires current restricted roles on explicitly receipted full-chain Leave fixture"]
async fn restricted_hod_hr_confirmation_releases_backdated_june_once() {
    let (owner, tenant) = super::probation_owned_fixture::connect("controls_fixture").await;
    let manager = Uuid::new_v4();
    let hod = Uuid::new_v4();
    let hr = Uuid::new_v4();
    let subject_user = Uuid::new_v4();
    let employee = Uuid::new_v4();
    let hod_employee = Uuid::new_v4();
    let department = Uuid::new_v4();
    let workflow = Uuid::new_v4();
    let hod_step = Uuid::new_v4();
    let hr_step = Uuid::new_v4();
    for user in [manager, hod, hr, subject_user] {
        sql(&owner,format!("INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES('{user}','{tenant}','probation-{user}','synthetic-not-a-login')")).await;
    }
    for (actor, action) in [
        (manager, "probation_manage"),
        (hod, "probation_hod"),
        (hr, "probation_hr"),
    ] {
        let role = Uuid::new_v4();
        let scope = if action == "probation_hod" {
            "DEPARTMENT"
        } else {
            "ALL"
        };
        sql(&owner,format!("INSERT INTO permission(id,resource,action,module_id) SELECT '{}','employee','{action}',module_id FROM permission WHERE resource='employee' AND action='read' AND NOT EXISTS(SELECT 1 FROM permission WHERE resource='employee' AND action='{action}') ORDER BY id LIMIT 1",Uuid::new_v4())).await;
        sql(&owner,format!("INSERT INTO role(id,tenant_id,name) VALUES('{role}','{tenant}','Synthetic probation {role}')")).await;
        sql(
            &owner,
            format!("INSERT INTO user_role(user_id,role_id) VALUES('{actor}','{role}')"),
        )
        .await;
        sql(&owner,format!("INSERT INTO role_permission(role_id,permission_id) SELECT '{role}',id FROM permission WHERE resource='employee' AND action='{action}'")).await;
        sql(&owner,format!("INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES('{}','{tenant}','{role}','employee','{action}','{scope}')",Uuid::new_v4())).await;
    }
    sql(&owner,format!("INSERT INTO department(id,tenant_id,code,name) VALUES('{department}','{tenant}','J-{}','Synthetic joined probation {department}')",&department.to_string()[..8])).await;
    sql(&owner,format!("INSERT INTO employee(id,tenant_id,user_id,department_id,employee_code,first_name,last_name,status,date_of_joining) VALUES('{hod_employee}','{tenant}','{hod}','{department}','H-{hod_employee}','Synthetic','HOD','ACTIVE','2020-01-01'),('{employee}','{tenant}','{subject_user}','{department}','J-{employee}','Synthetic','June','PROBATION','2026-06-15')")).await;
    sql(&owner,format!("UPDATE department SET head_employee_id='{hod_employee}' WHERE tenant_id='{tenant}' AND id='{department}'")).await;
    sql(&owner,format!("INSERT INTO workflow(id,tenant_id,name,entity_type) VALUES('{workflow}','{tenant}','Synthetic joined probation','PROBATION_CONFIRMATION')")).await;
    sql(&owner,format!("INSERT INTO workflow_step(id,tenant_id,workflow_id,sequence_order,step_name,approver_type,approver_permission,can_skip) VALUES('{hod_step}','{tenant}','{workflow}',1,'HOD assessment','PERMISSION','employee:probation_hod',false)")).await;
    let (producer, _) = super::probation_owned_fixture::connect("employee").await;
    let (consumer, _) = super::probation_owned_fixture::connect("maintenance").await;
    let current = probation_policy::current(&producer, tenant)
        .await
        .unwrap()
        .map_or(0, |p| p.version);
    let date = |month, day| NaiveDate::from_ymd_opt(2026, month, day).unwrap();
    assert!(probation_policy::configure(
        &producer,
        tenant,
        manager,
        current,
        3,
        "HOD_HR",
        workflow,
        date(1, 1),
        "Synthetic incomplete topology must fail"
    )
    .await
    .is_err());
    sql(&owner,format!("INSERT INTO workflow_step(id,tenant_id,workflow_id,sequence_order,step_name,approver_type,approver_permission,can_skip) VALUES('{hr_step}','{tenant}','{workflow}',2,'HR confirmation','PERMISSION','employee:probation_hr',false)")).await;
    probation_policy::configure(
        &producer,
        tenant,
        manager,
        current,
        3,
        "HOD_HR",
        workflow,
        date(1, 1),
        "Synthetic joined confirmation policy",
    )
    .await
    .unwrap();
    let case = probation_case::start(
        &producer,
        tenant,
        manager,
        ScopeType::All,
        employee,
        0,
        date(9, 14),
    )
    .await
    .unwrap();
    assert_eq!(case.eligible_from, date(9, 15));
    assert!(probation_decision::decide(
        &producer,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        hr_step,
        "CONFIRM",
        Some(date(9, 15)),
        "Out of order",
        date(9, 15)
    )
    .await
    .is_err());
    probation_decision::assess(
        &producer,
        tenant,
        hod,
        ScopeType::Department,
        case.id,
        case.revision,
        hod_step,
        "Meets expectations",
        "CONFIRM",
        "Synthetic HOD review",
        date(9, 15),
    )
    .await
    .unwrap();
    let before = super::probation_release_jobs::run(&consumer, tenant, date(9, 15))
        .await
        .unwrap();
    assert_eq!(
        before.processed, 0,
        "HOD approval alone cannot release leave"
    );
    probation_decision::decide(
        &producer,
        tenant,
        hr,
        ScopeType::All,
        case.id,
        case.revision,
        hr_step,
        "CONFIRM",
        Some(date(9, 15)),
        "Synthetic HR confirmation",
        date(9, 15),
    )
    .await
    .unwrap();
    let first = super::probation_release_jobs::run(&consumer, tenant, date(9, 30))
        .await
        .unwrap();
    assert_eq!(first.failed, 0);
    assert_eq!(first.processed, 1);
    let row=owner.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT e.status,e.confirmation_provenance,o.release_status,(SELECT count(*) FROM leave_accrual_period p WHERE p.tenant_id=e.tenant_id AND p.employee_id=e.id) AS periods,(SELECT bool_and(balance_days=5) FROM leave_balance b WHERE b.tenant_id=e.tenant_id AND b.employee_id=e.id) AS days_ok,(SELECT count(*) FROM probation_outcome_event x WHERE x.tenant_id=e.tenant_id AND x.employee_id=e.id AND x.outcome='CONFIRMED') AS outcomes FROM employee e JOIN probation_outcome_event o ON o.tenant_id=e.tenant_id AND o.employee_id=e.id WHERE e.tenant_id='{tenant}' AND e.id='{employee}'"))).await.unwrap().unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "ACTIVE");
    assert_eq!(
        row.try_get::<String>("", "confirmation_provenance")
            .unwrap(),
        "HR_CONFIRMED"
    );
    assert_eq!(
        row.try_get::<String>("", "release_status").unwrap(),
        "COMPLETED"
    );
    assert_eq!(row.try_get::<i64>("", "outcomes").unwrap(), 1);
    assert_eq!(row.try_get::<i64>("", "periods").unwrap(), 4);
    assert!(row.try_get::<bool>("", "days_ok").unwrap());
    sql(&owner,format!("UPDATE probation_outcome_event SET release_status='PENDING',next_year=NULL WHERE tenant_id='{tenant}' AND employee_id='{employee}' AND outcome='CONFIRMED'")).await;
    let retry = super::probation_release_jobs::run(&consumer, tenant, date(9, 30))
        .await
        .unwrap();
    assert_eq!(retry.failed, 0);
    assert_eq!(retry.processed, 1);
    let repeated=owner.query_one(Statement::from_string(DbBackend::Postgres,format!("SELECT count(*) AS periods, sum(days) AS days FROM leave_accrual_period WHERE tenant_id='{tenant}' AND employee_id='{employee}'"))).await.unwrap().unwrap();
    assert_eq!(repeated.try_get::<i64>("", "periods").unwrap(), 4);
    assert_eq!(
        repeated
            .try_get::<rust_decimal::Decimal>("", "days")
            .unwrap(),
        rust_decimal::Decimal::from(5)
    );
}
