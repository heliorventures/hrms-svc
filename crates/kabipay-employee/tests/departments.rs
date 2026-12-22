//! Only runs against the synthetic disposable database from scripts/test-departments.ps1.
#[path = "support/department_fixture.rs"]
mod fixture;

use kabipay_employee::services::{department_repository as departments, org_service};
use uuid::Uuid;

use fixture::Fixture;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_create_persists_parent_audit_and_employee_reference() {
    let f = Fixture::new().await;
    let parent = f.seed(f.tenant, "OPS", false).await;
    let mut command = f.command(" hr ");
    command.parent_department_id = Some(parent);
    let row = departments::create(&f.db, f.tenant, f.actor, command)
        .await
        .unwrap();
    assert_eq!(row.name, "Human Resources");
    assert_eq!(row.code, "HR");
    assert_eq!(row.parent_department_id, Some(parent));
    assert_eq!(f.count(true).await, 1);
    let options = org_service::list_departments(&f.db, f.tenant, 100)
        .await
        .unwrap();
    assert!(options.iter().any(|option| option.id == row.id));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_duplicate_codes_include_legacy_and_deleted_rows() {
    let f = Fixture::new().await;
    f.seed(f.tenant, "\u{00a0}hr\u{3000}", false).await;
    f.seed(f.tenant, "eng", true).await;
    for code in ["HR", " ENG "] {
        let error = departments::create(&f.db, f.tenant, f.actor, f.command(code))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "DEPARTMENT_CODE_CONFLICT");
    }
    assert_eq!(f.count(true).await, 0);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_names_are_unique_across_writers_and_include_deleted_rows() {
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    let f = Fixture::new().await;
    f.seed(f.tenant, "EXISTING", true).await;
    f.sql(
        "UPDATE department SET name=' human resources ' WHERE tenant_id=$1 AND code='EXISTING'",
        vec![f.tenant.into()],
    )
    .await;
    let error = departments::create(&f.db, f.tenant, f.actor, f.command("NEW"))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "DEPARTMENT_NAME_CONFLICT");
    let error = f.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO department(id,tenant_id,name,code) VALUES($1,$2,'HUMAN RESOURCES','DIRECT')",
        [Uuid::new_v4().into(), f.tenant.into()],
    )).await.unwrap_err();
    assert_eq!(
        kabipay_common::db_constraint::constraint_name(&error),
        Some("uq_department_tenant_normalized_name")
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_concurrent_duplicate_creates_commit_once() {
    let f = Fixture::new().await;
    let (first, second) = tokio::join!(
        departments::create(&f.db, f.tenant, f.actor, f.command("HR")),
        departments::create(&f.db, f.tenant, f.actor, f.command(" hr ")),
    );
    assert_ne!(first.is_ok(), second.is_ok());
    let error = first.err().or_else(|| second.err()).unwrap();
    assert_eq!(error.code(), "DEPARTMENT_CODE_CONFLICT");
    assert_eq!(f.count(false).await, 1);
    assert_eq!(f.count(true).await, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_direct_writer_race_cannot_bypass_normalized_unique_index() {
    use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
    let f = Fixture::new().await;
    let import = f.db.begin().await.unwrap();
    import
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO department(id,tenant_id,name,code) VALUES($1,$2,'Imported',$3)",
            [
                Uuid::new_v4().into(),
                f.tenant.into(),
                "IMPORT_abcdef".into(),
            ],
        ))
        .await
        .unwrap();
    let create = departments::create(&f.db, f.tenant, f.actor, f.command("import_ABCDEF"));
    let commit = async {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        import.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(create, commit);
    assert_eq!(result.unwrap_err().code(), "DEPARTMENT_CODE_CONFLICT");
    // A writer bypassing the management service/lock is independently constrained.
    let bypass =
        f.db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO department(id,tenant_id,name,code) VALUES($1,$2,'Bypass',$3)",
            [
                Uuid::new_v4().into(),
                f.tenant.into(),
                "\u{00a0}import_ABCDEF\u{3000}".into(),
            ],
        ))
        .await
        .unwrap_err();
    assert_eq!(
        kabipay_common::db_constraint::constraint_name(&bypass),
        Some("uq_department_tenant_normalized_code")
    );
    assert_eq!(f.count(false).await, 1);
    assert_eq!(f.count(true).await, 0);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_parent_must_be_active_in_same_company() {
    let f = Fixture::new().await;
    let foreign = f.seed(Uuid::new_v4(), "FOREIGN", false).await;
    let deleted = f.seed(f.tenant, "DELETED", true).await;
    for parent in [foreign, deleted, Uuid::new_v4()] {
        let mut command = f.command("HR");
        command.parent_department_id = Some(parent);
        assert!(departments::create(&f.db, f.tenant, f.actor, command)
            .await
            .is_err());
    }
    assert_eq!(f.count(false).await, 1);
    assert_eq!(f.count(true).await, 0);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_audit_failure_rolls_back_create() {
    let f = Fixture::new().await;
    assert!(
        departments::create(&f.db, f.tenant, Uuid::new_v4(), f.command("HR"))
            .await
            .is_err()
    );
    assert_eq!(f.count(false).await, 0);
    assert_eq!(f.count(true).await, 0);
    departments::create(&f.db, f.tenant, f.actor, f.command("HR"))
        .await
        .unwrap();
    assert_eq!(f.count(false).await, 1);
    assert_eq!(f.count(true).await, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn department_search_is_paginated_literal_and_tenant_scoped() {
    let f = Fixture::new().await;
    for code in ["A", "B", "100%_\\", "100XX"] {
        f.seed(f.tenant, code, false).await;
    }
    f.sql(
        "UPDATE department SET name='Research' WHERE tenant_id=$1 AND code='B'",
        vec![f.tenant.into()],
    )
    .await;
    f.seed(f.tenant, "DELETED", true).await;
    f.seed(Uuid::new_v4(), "FOREIGN", false).await;
    let page = kabipay_common::PageInput {
        page: 2,
        per_page: 2,
    };
    let (rows, total) = departments::list(&f.db, f.tenant, page, None)
        .await
        .unwrap();
    assert_eq!(total, 4);
    assert_eq!(rows.len(), 2);
    let (rows, total) = departments::list(&f.db, f.tenant, page.clamp(), Some("100%_\\".into()))
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert!(rows.is_empty());
    let (rows, _) = departments::list(
        &f.db,
        f.tenant,
        kabipay_common::PageInput::default(),
        Some("100%_\\".into()),
    )
    .await
    .unwrap();
    assert_eq!(rows[0].code, "100%_\\");
    for search in ["Research", "B"] {
        let (rows, total) = departments::list(
            &f.db,
            f.tenant,
            kabipay_common::PageInput::default(),
            Some(search.into()),
        )
        .await
        .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].code, "B");
    }
    f.seed(f.tenant, "A!_%", false).await;
    let (rows, total) = departments::list(
        &f.db,
        f.tenant,
        kabipay_common::PageInput::default(),
        Some("!_%".into()),
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(rows[0].code, "A!_%");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn generated_department_code_skips_reserved_deleted_code_and_keeps_name_unique() {
    let f = Fixture::new().await;
    f.seed(f.tenant, "human_resources", true).await;
    let created =
        departments::create_generated(&f.db, f.tenant, f.actor, "Human Resources".into(), None)
            .await
            .unwrap();
    assert_eq!(created.code, "HUMAN_RESOURCES_2");
    let error =
        departments::create_generated(&f.db, f.tenant, f.actor, " human resources ".into(), None)
            .await
            .unwrap_err();
    assert_eq!(error.code(), "DEPARTMENT_NAME_CONFLICT");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixture"]
async fn rename_preserves_department_code_and_rejects_other_tenant() {
    let f = Fixture::new().await;
    let row = departments::create_generated(&f.db, f.tenant, f.actor, "People".into(), None)
        .await
        .unwrap();
    let renamed = departments::rename(&f.db, f.tenant, f.actor, row.id, "People Operations")
        .await
        .unwrap();
    assert_eq!(renamed.code, row.code);
    assert_eq!(renamed.name, "People Operations");
    assert!(
        departments::rename(&f.db, Uuid::new_v4(), f.actor, row.id, "Other")
            .await
            .is_err()
    );
}
