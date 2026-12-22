use super::{inputs::TrainingArrangementInput, owned_fixture as owned};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use uuid::Uuid;
pub(super) async fn account(db: &DatabaseConnection, tenant: Uuid, actor: Uuid, name: &str) {
    owned::execute(db,"INSERT INTO \"user\"(id,tenant_id,username,password_hash,must_change_password,is_active,mfa_enabled,is_deleted,created_at,updated_at) VALUES($1,$2,$3,'fixture-not-a-password',false,true,false,false,now(),now())",vec![actor.into(),tenant.into(),name.to_owned().into()]).await;
}
pub(super) async fn staff(db: &DatabaseConnection, tenant: Uuid, actor: Uuid, employee: Uuid) {
    let tx = db.begin().await.unwrap();
    let statement = |source: &str, values| Statement::from_sql_and_values(DbBackend::Postgres, source, values);
    let existing = tx.query_one(statement("SELECT id,applicability_mode FROM probation_policy_version WHERE tenant_id=$1 AND effective_from<=CURRENT_DATE ORDER BY effective_from DESC,version DESC LIMIT 1", vec![tenant.into()])).await.unwrap();
    let policy = if let Some(row) = existing {
        assert_eq!(row.try_get::<String>("", "applicability_mode").unwrap(), "NO_NEW_HIRES", "training fixture requires a NO_NEW_HIRES policy");
        row.try_get::<Uuid>("", "id").unwrap()
    } else {
        let count = tx.query_one(statement("SELECT count(*) AS value FROM probation_policy_version WHERE tenant_id=$1", vec![tenant.into()])).await.unwrap().unwrap().try_get::<i64>("", "value").unwrap();
        assert_eq!(count, 0, "training fixture will not replace an existing probation policy");
        let policy = Uuid::new_v4();
        tx.execute(statement("INSERT INTO probation_policy_version(id,tenant_id,version,duration_months,topology,workflow_id,effective_from,reason,created_by,applicability_mode,employment_types) VALUES($1,$2,1,3,'HR_ONLY',NULL,CURRENT_DATE,'Synthetic training fixture',$3,'NO_NEW_HIRES','[]'::jsonb)", vec![policy.into(),tenant.into(),actor.into()])).await.unwrap();
        policy
    };
    tx.execute(statement("INSERT INTO probation_admission(id,tenant_id,employee_id,policy_id,business_date,employment_type,result,actor_kind,actor_user_id) VALUES($1,$2,$3,$4,CURRENT_DATE,NULL,'NOT_APPLICABLE','LOCAL',$5)", vec![Uuid::new_v4().into(),tenant.into(),employee.into(),policy.into(),actor.into()])).await.unwrap();
    tx.execute(statement("INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining,employment_type,is_deleted,created_at,updated_at) VALUES($1,$2,$3,$4,'Training','Fixture','ACTIVE','2020-01-01',NULL,false,now(),now())",vec![employee.into(),tenant.into(),actor.into(),employee.to_string().into()])).await.unwrap();
    tx.commit().await.unwrap();
}
pub(super) async fn grant(
    db: &DatabaseConnection,
    tenant: Uuid,
    actor: Uuid,
    code: &str,
    scope: &str,
) -> Uuid {
    let (resource, action) = code.split_once(':').unwrap();
    assert_eq!(
        owned::value::<i64>(
            db,
            "SELECT count(*) AS value FROM permission WHERE resource=$1 AND action=$2",
            vec![resource.to_owned().into(), action.to_owned().into()]
        )
        .await,
        1,
        "fullchain permission catalogue must contain one canonical action"
    );
    let role = Uuid::new_v4();
    owned::execute(db,"INSERT INTO role(id,tenant_id,name,is_system_role,is_deleted,created_at,updated_at) VALUES($1,$2,$3,false,false,now(),now())",vec![role.into(),tenant.into(),role.to_string().into()]).await;
    owned::execute(db,"INSERT INTO role_permission(role_id,permission_id,created_at) SELECT $1,id,now() FROM permission WHERE resource=$2 AND action=$3",vec![role.into(),resource.to_owned().into(),action.to_owned().into()]).await;
    owned::execute(db,"INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type,created_at) VALUES($1,$2,$3,$4,$5,$6,now())",vec![Uuid::new_v4().into(),tenant.into(),role.into(),resource.to_owned().into(),action.to_owned().into(),scope.to_owned().into()]).await;
    owned::execute(
        db,
        "INSERT INTO user_role(user_id,role_id,assigned_at) VALUES($1,$2,now())",
        vec![actor.into(), role.into()],
    )
    .await;
    role
}
pub(super) fn arrangement() -> TrainingArrangementInput {
    TrainingArrangementInput {
        due_date: Some("2026-12-18".into()),
        planned_start_at: None,
        planned_end_at: None,
        facilitator_user_id: None,
    }
}
pub(super) fn request() -> String {
    Uuid::new_v4().to_string()
}
pub(super) fn rollback(schema: &str) -> String {
    let path=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../hrms-database/changelog/migrations/0150_training_programmes/training_programmes.xml");
    let source = std::fs::read_to_string(path).unwrap();
    let parts = source
        .split("<![CDATA[")
        .skip(1)
        .map(|part| {
            part.split("]]>")
                .next()
                .unwrap()
                .replace("${schema}", schema)
        })
        .collect::<Vec<_>>();
    parts[1].clone()
}
