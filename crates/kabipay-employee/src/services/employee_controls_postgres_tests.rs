//! Current fullchain acceptance; the legacy allocator-only fixture is separate.
use super::{
    employee_code_service,
    employee_create::{create_for_actor, EmployeeCreateCommand},
    employee_service::{self, NewEmployee},
    probation_admission, probation_policy, rbac_admin_service, tenant_role_delegation,
    tenant_role_lifecycle as roles,
};
use chrono::NaiveDate;
use kabipay_common::entitlements::Entitlements;
use kabipay_organization_tenant::statement;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QuerySelect,
    TransactionTrait,
};
use uuid::Uuid;

#[path = "../../examples/support/owned_employee_controls.rs"]
mod owned_controls;
use owned_controls::OwnedControls;

fn denied<T>(result: kabipay_common::KabiPayResult<T>, expected: &str) {
    match result {
        Err(error) => assert_eq!(error.code(), expected, "functional refusal: {error}"),
        Ok(_) => panic!("expected {expected} refusal"),
    }
}

async fn evidence(db: &DatabaseConnection, tenant: Uuid) -> serde_json::Value {
    db.query_one(statement("SELECT jsonb_build_object('employees',(SELECT count(*) FROM employee WHERE tenant_id=$1),'admissions',(SELECT count(*) FROM probation_admission WHERE tenant_id=$1),'codeAudits',(SELECT count(*) FROM employee_code_audit WHERE tenant_id=$1),'roleAudits',(SELECT count(*) FROM tenant_role_audit WHERE tenant_id=$1),'receipts',(SELECT count(*) FROM employee_create_receipt WHERE tenant_id=$1)) AS evidence",vec![tenant.into()])).await.unwrap().unwrap().try_get("","evidence").unwrap()
}

async fn historical(
    db: &DatabaseConnection,
    f: &OwnedControls,
    code: &str,
    joining: &str,
    today: NaiveDate,
) -> crate::entities::d0007_employee_core::employee::Model {
    let tx = db.begin().await.unwrap();
    let tenant = f.tenant().unwrap();
    let id = Uuid::new_v4();
    probation_admission::record_historical_import(
        &tx,
        tenant,
        id,
        f.id("importer").unwrap(),
        today,
        None,
    )
    .await
    .unwrap();
    employee_code_service::lock_allocation(&tx, tenant)
        .await
        .unwrap();
    let mut employee = data(code, joining);
    employee.status = "ACTIVE".into();
    let result = employee_service::create_with_id(&tx, tenant, id, employee)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    result
}

fn data(code: &str, date: &str) -> NewEmployee {
    NewEmployee {
        employee_code: code.into(),
        first_name: "Fixture".into(),
        last_name: Uuid::new_v4().to_string(),
        date_of_joining: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
        department_id: None,
        designation_id: None,
        reporting_manager_id: None,
        employment_type: None,
        status: "PROBATION".into(),
        user_id: None,
    }
}
fn command(key: Uuid, reason: Option<&str>) -> EmployeeCreateCommand {
    EmployeeCreateCommand {
        request_id: Some(key),
        override_reason: reason.map(str::to_owned),
        override_authorized: reason.is_some(),
    }
}
#[tokio::test]
#[ignore = "requires HRMS_CONTROLS_EMPLOYEE_CURRENT_RECEIPT for the reviewed actual final-chain continuation"]
async fn employee_controls_postgres_concurrency_retry_history_and_roles() {
    let f = OwnedControls::load().unwrap();
    assert!(
        !f.directory
            .join("employee-controls-acceptance.json")
            .exists(),
        "never rerun a consumed controls target"
    );
    let owner = f.connect(false).await.unwrap();
    let db = f.connect(true).await.unwrap();
    let tenant = f.tenant().unwrap();
    let actor = f.id("reviewer").unwrap();
    f.verify_witness().await.unwrap();
    let baseline = evidence(&owner, tenant).await;
    assert_eq!(
        baseline,
        serde_json::json!({"employees":0,"admissions":0,"codeAudits":0,"roleAudits":0,"receipts":0})
    );
    let entitlements = Entitlements::load(&owner, tenant).await.unwrap();
    assert!(entitlements.allows_module_id(f.id("employeeModule").unwrap()));
    assert!(!entitlements.allows_module_id(f.id("payrollModule").unwrap()));
    assert!(!entitlements.allows_module_id(Uuid::new_v4()));
    let today = entitlements.business_date();
    let policy = probation_policy::configure(
        &db,
        tenant,
        f.id("policyAdmin").unwrap(),
        0,
        3,
        "HR_ONLY",
        None,
        "NO_NEW_HIRES",
        &[],
        today,
        "Explicit controls acceptance new-hire policy",
    )
    .await
    .unwrap();
    historical(&db, &f, "LEGACY-42", "2020-01-01", today).await;
    let before_refusal = evidence(&owner, tenant).await;
    let mixed = create_for_actor(
        &db,
        tenant,
        actor,
        data("", "2026-01-01"),
        None,
        command(Uuid::new_v4(), None),
        &entitlements,
    )
    .await
    .unwrap_err();
    assert_eq!(mixed.code(), "EMPLOYEE_CODE_BOOTSTRAP_REVIEW");
    assert_eq!(evidence(&owner, tenant).await, before_refusal);
    let before_policy = employee_code_service::policy(&db, tenant).await.unwrap();
    assert!(before_policy.review_required);
    assert_eq!(before_policy.revision, 0);
    employee_code_service::configure(
        &db,
        tenant,
        actor,
        "EMP".into(),
        4,
        10,
        0,
        "Reviewed actual historical mixed identifier family".into(),
    )
    .await
    .unwrap();
    let after_bootstrap = create_for_actor(
        &db,
        tenant,
        actor,
        data("", "2026-01-01"),
        None,
        command(Uuid::new_v4(), None),
        &entitlements,
    )
    .await
    .unwrap();
    assert_eq!(after_bootstrap.employee_code, "EMP0011");
    let current = employee_code_service::policy(&db, tenant).await.unwrap();
    let format =
        employee_code_service::CodeFormat::new(current.prefix.clone(), current.padding as u32)
            .unwrap();
    let historical_code = format.next(current.high_water + 49).unwrap();
    let first_key = Uuid::new_v4();
    let first_data = data("", "2026-05-01");
    let first_last = first_data.last_name.clone();
    let (first, second, imported) = tokio::join!(
        create_for_actor(
            &db,
            tenant,
            actor,
            first_data,
            None,
            command(first_key, None),
            &entitlements
        ),
        create_for_actor(
            &db,
            tenant,
            actor,
            data("", "2026-05-01"),
            None,
            command(Uuid::new_v4(), None),
            &entitlements
        ),
        historical(&db, &f, &historical_code, "2020-05-01", today)
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_ne!(first.employee_code, second.employee_code);
    assert_ne!(first.employee_code, imported.employee_code);
    assert_ne!(second.employee_code, imported.employee_code);
    assert!(
        employee_code_service::policy(&db, tenant)
            .await
            .unwrap()
            .high_water
            >= current.high_water + 50
    );
    let before_replay = evidence(&owner, tenant).await;
    let mut retry = data("", "2026-05-01");
    retry.last_name = first_last;
    let replay = create_for_actor(
        &db,
        tenant,
        actor,
        retry,
        None,
        command(first_key, None),
        &entitlements,
    )
    .await
    .unwrap();
    assert_eq!(replay.id, first.id);
    let conflict = create_for_actor(
        &db,
        tenant,
        actor,
        data("", "2026-05-01"),
        None,
        command(first_key, None),
        &entitlements,
    )
    .await
    .unwrap_err();
    assert_eq!(conflict.code(), "EMPLOYEE_CREATE_RETRY_CONFLICT");
    assert_eq!(evidence(&owner, tenant).await, before_replay);
    let current = employee_code_service::policy(&db, tenant).await.unwrap();
    let override_code = format.next(current.high_water + 99).unwrap();
    let override_row = create_for_actor(
        &db,
        tenant,
        actor,
        data(&override_code, "2020-01-01"),
        None,
        command(Uuid::new_v4(), Some("Reviewed historical family override")),
        &entitlements,
    )
    .await
    .unwrap();
    assert_eq!(override_row.employee_code, override_code);
    let expected_next = format.next(current.high_water + 100).unwrap();
    let backdated = create_for_actor(
        &db,
        tenant,
        actor,
        data("", "2019-01-01"),
        None,
        command(Uuid::new_v4(), None),
        &entitlements,
    )
    .await
    .unwrap();
    assert_eq!(backdated.employee_code, expected_next);
    let high = employee_code_service::policy(&db, tenant)
        .await
        .unwrap()
        .high_water;
    let deleted_code = format.next(high + 10).unwrap();
    let deleted = historical(&db, &f, &deleted_code, "2026-01-01", today).await;
    // Explicit owner-only fixture condition: preserve this actual historical
    // admission/identifier while marking its employee soft-deleted.
    owner.execute(statement("UPDATE employee SET is_deleted=true,deleted_at=now(),deleted_by=$3 WHERE tenant_id=$1 AND id=$2",vec![tenant.into(),deleted.id.into(),actor.into()])).await.unwrap();
    let before_collision = evidence(&owner, tenant).await;
    let collision = create_for_actor(
        &db,
        tenant,
        actor,
        data(&deleted_code.to_ascii_lowercase(), "2026-01-01"),
        None,
        command(
            Uuid::new_v4(),
            Some("Collision with retained archived history"),
        ),
        &entitlements,
    )
    .await
    .unwrap_err();
    assert_eq!(collision.code(), "EMPLOYEE_CODE_CONFLICT");
    assert_eq!(evidence(&owner, tenant).await, before_collision);
    let immutable = owner
        .execute(statement(
            "UPDATE employee SET employee_code='CHANGED' WHERE tenant_id=$1 AND id=$2",
            vec![tenant.into(), first.id.into()],
        ))
        .await
        .unwrap_err();
    assert!(immutable
        .to_string()
        .contains("historical employee codes are immutable"));
    let no_admission = owner.query_one(statement("SELECT count(*) AS n FROM probation_admission WHERE tenant_id=$1 AND policy_id=$2 AND result='NOT_APPLICABLE'",vec![tenant.into(),policy.id.into()])).await.unwrap().unwrap().try_get::<i64>("","n").unwrap();
    assert_eq!(no_admission, 5);
    let custom = roles::change(
        &db,
        tenant,
        actor,
        None,
        Some("Fixture reviewer".into()),
        None,
        "Create test role".into(),
    )
    .await
    .unwrap();
    let renamed = roles::change(
        &db,
        tenant,
        actor,
        Some(custom.id),
        Some("Fixture reviewer renamed".into()),
        Some(custom.revision),
        "Rename test role".into(),
    )
    .await
    .unwrap();
    let snapshot = roles::access_snapshot(&db, tenant, actor, custom.id)
        .await
        .unwrap();
    assert_eq!(snapshot.revision, renamed.revision);
    assert!(snapshot.permissions.is_empty());
    assert!(snapshot.scopes.is_empty());
    denied(
        roles::change(
            &db,
            tenant,
            actor,
            Some(custom.id),
            Some("Stale rename".into()),
            Some(custom.revision),
            "Stale test".into(),
        )
        .await,
        "TENANT_ROLE_STALE",
    );
    denied(
        roles::change(
            &db,
            tenant,
            actor,
            Some(f.id("builtinRole").unwrap()),
            Some("Alter built-in".into()),
            Some(0),
            "Built-in test".into(),
        )
        .await,
        "FORBIDDEN",
    );
    let permission = db
        .query_one(statement(
            "SELECT id FROM permission WHERE resource='employee' AND action='read' AND module_id=$1",
            vec![f.id("employeeModule").unwrap().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<Uuid>("", "id")
        .unwrap();
    rbac_admin_service::set_role_access_controlled(
        &db,
        tenant,
        custom.id,
        Some(vec![permission]),
        Some(vec![("employee".into(), "read".into(), "SELF".into())]),
        rbac_admin_service::AccessControl {
            actor,
            entitlements: &entitlements,
            expected_revision: renamed.revision,
            reason: "Configure test role".into(),
        },
    )
    .await
    .unwrap();
    let revision = roles::revision(&db, tenant, custom.id).await.unwrap();
    assert_role_security(
        &f,
        &db,
        &owner,
        tenant,
        actor,
        custom.id,
        revision,
        permission,
        &entitlements,
    )
    .await;
    roles::change(
        &db,
        tenant,
        actor,
        Some(custom.id),
        None,
        Some(revision),
        "Archive role with retained alternative account role".into(),
    )
    .await
    .unwrap();
    denied(
        roles::assign_user_roles(&db, tenant, actor, actor, vec![custom.id], &entitlements).await,
        "NOT_FOUND",
    );
    let tx = db.begin().await.unwrap();
    assert!(tenant_role_delegation::validate_for_recipients(
        &tx,
        tenant,
        actor,
        &[("payroll".into(), "read".into(), "ALL".into())],
        &[],
        &entitlements
    )
    .await
    .is_err());
    tx.rollback().await.unwrap();
    assert!(
        employee_code_service::validate_override(Some("EMP9999"), Some("No authority"), false)
            .is_err()
    );
    assert_directory_pages(&db, &owner, tenant).await;
    assert_concurrent_last_admin(&f, &db, tenant, actor, &entitlements).await;
    let final_counts = evidence(&owner, tenant).await;
    assert!(
        final_counts["codeAudits"].as_i64().unwrap() > baseline["codeAudits"].as_i64().unwrap()
    );
    assert!(
        final_counts["roleAudits"].as_i64().unwrap() > baseline["roleAudits"].as_i64().unwrap()
    );
    for table in ["employee_code_audit", "tenant_role_audit"] {
        let update = db
            .execute(statement(
                &format!("UPDATE {table} SET snapshot=snapshot WHERE false"),
                vec![],
            ))
            .await
            .unwrap_err();
        assert!(update.to_string().contains("permission denied"));
        let delete = db
            .execute(statement(
                &format!("DELETE FROM {table} WHERE false"),
                vec![],
            ))
            .await
            .unwrap_err();
        assert!(delete.to_string().contains("permission denied"));
    }
    f.verify_witness().await.unwrap();
    f.seal(serde_json::json!({"baseline":baseline,"final":final_counts,"concurrent":[first.id,second.id,imported.id],"bootstrap":after_bootstrap.id,"backdated":backdated.id,"softDeletedHistorical":deleted.id,"policy":policy.id,"scenarios":["actual mixed-history import and reviewed bootstrap","concurrent automatic create and matching-family historical import","exact replay/conflict/override/backdated/reserved archived code","current restricted role lifecycle/catalogue/scope/orphan/archive protection","two-admin independent competing revocations","both directory cursor directions versus independent SQL","immutable audit ACLs and unchanged passed witness"]})).unwrap();
    db.close().await.unwrap();
    owner.close().await.unwrap();
}

async fn assert_role_security(
    f: &OwnedControls,
    db: &DatabaseConnection,
    owner: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    role: Uuid,
    revision: i64,
    employee_read: Uuid,
    entitlements: &Entitlements,
) {
    let foreign_module_permission = f.id("foreignPermission").unwrap();
    denied(
        rbac_admin_service::set_role_access_controlled(
            db,
            tenant,
            role,
            Some(vec![foreign_module_permission]),
            Some(vec![("employee".into(), "read".into(), "SELF".into())]),
            rbac_admin_service::AccessControl {
                actor,
                entitlements,
                expected_revision: revision,
                reason: "Reject actual unentitled module ownership".into(),
            },
        )
        .await,
        "FORBIDDEN",
    );
    assert_eq!(roles::revision(db, tenant, role).await.unwrap(), revision);
    let admin_role = f.id("reviewerRole").unwrap();
    let admin_revision = roles::revision(db, tenant, admin_role).await.unwrap();
    denied(
        rbac_admin_service::set_role_access_controlled(
            db,
            tenant,
            admin_role,
            Some(vec![employee_read]),
            Some(vec![("employee".into(), "read".into(), "ALL".into())]),
            rbac_admin_service::AccessControl {
                actor,
                entitlements,
                expected_revision: admin_revision,
                reason: "Cannot remove last effective administrator".into(),
            },
        )
        .await,
        "FORBIDDEN",
    );
    assert_eq!(
        roles::revision(db, tenant, admin_role).await.unwrap(),
        admin_revision
    );
    let target = f.id("targetUser").unwrap();
    let mut actor_data = data("", "2026-01-01");
    actor_data.user_id = Some(actor);
    create_for_actor(
        db,
        tenant,
        actor,
        actor_data,
        None,
        command(Uuid::new_v4(), None),
        entitlements,
    )
    .await
    .unwrap();
    let mut target_data = data("", "2026-01-01");
    target_data.user_id = Some(target);
    create_for_actor(
        db,
        tenant,
        actor,
        target_data,
        None,
        command(Uuid::new_v4(), None),
        entitlements,
    )
    .await
    .unwrap();
    // This temporary owner fixture condition affects only the newly reviewed
    // auxiliary role, never the prior setup's administration role or witness.
    owner.execute(statement("UPDATE permission_scope SET scope_type='TEAM' WHERE role_id=$1 AND resource='employee' AND action='read'",vec![f.id("auxiliaryRole").unwrap().into()])).await.unwrap();
    denied(
        roles::assign_user_roles(db, tenant, actor, target, vec![role], entitlements).await,
        "FORBIDDEN",
    );
    owner.execute(statement("UPDATE permission_scope SET scope_type='ALL' WHERE role_id=$1 AND resource='employee' AND action='read'",vec![f.id("auxiliaryRole").unwrap().into()])).await.unwrap();
    roles::assign_user_roles(db, tenant, actor, target, vec![role], entitlements)
        .await
        .unwrap();
    denied(
        roles::change(
            db,
            tenant,
            actor,
            Some(role),
            None,
            Some(revision),
            "Cannot orphan active login".into(),
        )
        .await,
        "FORBIDDEN",
    );
    let other = roles::change(
        db,
        tenant,
        actor,
        None,
        Some(format!("Other-{}", Uuid::new_v4())),
        None,
        "Safe empty custom role".into(),
    )
    .await
    .unwrap();
    roles::assign_user_roles(
        db,
        tenant,
        actor,
        target,
        vec![role, other.id],
        entitlements,
    )
    .await
    .unwrap();
}

async fn assert_concurrent_last_admin(
    f: &OwnedControls,
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    entitlements: &Entitlements,
) {
    let other_actor = f.id("secondAdmin").unwrap();
    let other = roles::change(
        db,
        tenant,
        actor,
        None,
        Some(format!("Admin-{}", Uuid::new_v4())),
        None,
        "Concurrency administrator fixture".into(),
    )
    .await
    .unwrap();
    let permission = db
        .query_one(statement(
            "SELECT id FROM permission WHERE resource='role' AND action='manage'",
            vec![],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<Uuid>("", "id")
        .unwrap();
    rbac_admin_service::set_role_access_controlled(
        db,
        tenant,
        other.id,
        Some(vec![permission]),
        Some(vec![("role".into(), "manage".into(), "ALL".into())]),
        rbac_admin_service::AccessControl {
            actor,
            entitlements,
            expected_revision: other.revision,
            reason: "Assign exact admin capability".into(),
        },
    )
    .await
    .unwrap();
    let revision = roles::revision(db, tenant, other.id).await.unwrap();
    roles::assign_user_roles(db, tenant, actor, other_actor, vec![other.id], entitlements)
        .await
        .unwrap();
    let original = f.id("reviewerRole").unwrap();
    let original_revision = roles::revision(db, tenant, original).await.unwrap();
    let (first, second) = tokio::join!(
        rbac_admin_service::set_role_access_controlled(
            db,
            tenant,
            original,
            Some(vec![]),
            Some(vec![]),
            rbac_admin_service::AccessControl {
                actor: other_actor,
                entitlements,
                expected_revision: original_revision,
                reason: "Concurrent revoke original administrator".into()
            }
        ),
        rbac_admin_service::set_role_access_controlled(
            db,
            tenant,
            other.id,
            Some(vec![]),
            Some(vec![]),
            rbac_admin_service::AccessControl {
                actor,
                entitlements,
                expected_revision: revision,
                reason: "Concurrent revoke other administrator".into()
            }
        )
    );
    assert_ne!(
        first.is_ok(),
        second.is_ok(),
        "exactly one competing revocation commits"
    );
    for refused in [first.as_ref().err(), second.as_ref().err()]
        .into_iter()
        .flatten()
    {
        assert_eq!(
            refused.code(),
            "FORBIDDEN",
            "last-admin contention must fail at current authority, not fixture ACLs: {refused}"
        );
    }
    let admins=db.query_one(statement("SELECT count(DISTINCT u.id) AS n FROM \"user\" u JOIN user_role ur ON ur.user_id=u.id JOIN role r ON r.id=ur.role_id AND r.tenant_id=$1 AND NOT r.is_deleted JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id AND p.resource='role' AND p.action='manage' JOIN permission_scope ps ON ps.role_id=r.id AND ps.resource='role' AND ps.action='manage' AND ps.scope_type='ALL' WHERE u.tenant_id=$1 AND u.is_active AND NOT u.is_deleted",vec![tenant.into()])).await.unwrap().unwrap().try_get::<i64>("","n").unwrap();
    assert_eq!(admins, 1);
}

async fn assert_directory_pages(db: &DatabaseConnection, owner: &DatabaseConnection, tenant: Uuid) {
    use crate::{
        entities::d0007_employee_core::employee,
        resolvers::directory_order::{ordered_query, DirectoryCursor, EmployeeDirectorySort},
    };
    for sort in [
        EmployeeDirectorySort::DojAsc,
        EmployeeDirectorySort::DojDesc,
    ] {
        let mut cursor: Option<DirectoryCursor> = None;
        let mut actual = Vec::new();
        let mut pages = 0;
        loop {
            pages += 1;
            assert!(
                pages < 100,
                "bounded owned directory pagination must advance"
            );
            let query = employee::Entity::find()
                .filter(employee::Column::TenantId.eq(tenant))
                .filter(employee::Column::IsDeleted.eq(false));
            let rows = ordered_query(query, sort, cursor.as_ref())
                .limit(2)
                .all(db)
                .await
                .unwrap();
            if rows.is_empty() {
                break;
            }
            actual.extend(rows.iter().map(|row| row.id));
            let last = rows.last().unwrap();
            let encoded = DirectoryCursor {
                version: 1,
                sort,
                date: Some(last.date_of_joining),
                code: last.employee_code.clone(),
                id: last.id,
            }
            .encode()
            .unwrap();
            cursor = Some(DirectoryCursor::decode(&encoded, sort).unwrap());
        }
        let direction = match sort {
            EmployeeDirectorySort::DojAsc => "ASC",
            EmployeeDirectorySort::DojDesc => "DESC",
        };
        let expected = owner.query_all(statement(&format!("SELECT id FROM employee WHERE tenant_id=$1 AND NOT is_deleted ORDER BY date_of_joining {direction} NULLS LAST,employee_code ASC,id ASC"), vec![tenant.into()]))
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<Uuid>("", "id").unwrap())
        .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        assert_eq!(
            actual
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            actual.len()
        );
    }
}

// Prejoining conversion acceptance moved to the actual final-chain integration
// test `probation_admission_owned::probation_admission_final_chain_owned`.
// The old 0080/0145 synthetic conversion result remains historical evidence;
// it cannot establish the current mandatory policy/admission transaction.
