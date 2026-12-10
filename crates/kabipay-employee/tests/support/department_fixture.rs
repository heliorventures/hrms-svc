use chrono::Utc;
use kabipay_employee::services::department_repository::CreateDepartmentCommand;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement, Value,
};
use uuid::Uuid;

pub struct Fixture {
    pub db: DatabaseConnection,
    pub tenant: Uuid,
    pub actor: Uuid,
}

impl Fixture {
    pub async fn new() -> Self {
        let url = std::env::var("DEPARTMENT_TEST_DATABASE_URL")
            .expect("use scripts/test-departments.ps1");
        assert!(
            url.starts_with("postgresql://department_fixture:department_fixture@127.0.0.1:")
                && url.ends_with("/department_regression"),
            "refusing non-fixture database"
        );
        let schema = format!("department_fixture_{}", Uuid::new_v4().simple());
        let admin = Database::connect(url.clone()).await.unwrap();
        admin
            .execute_unprepared(&format!("CREATE SCHEMA {schema}"))
            .await
            .unwrap();
        let mut options = ConnectOptions::new(url);
        options
            .set_schema_search_path(format!("{schema},public"))
            .sqlx_logging(false);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared(include_str!("departments.sql"))
            .await
            .unwrap();
        let index_path = std::env::var("DEPARTMENT_INDEX_SQL_FILE")
            .expect("use scripts/test-departments.ps1 to supply the actual migration SQL");
        let index_sql = std::fs::read_to_string(index_path)
            .unwrap()
            .replace("\"${schema}\".", "");
        db.execute_unprepared(&index_sql).await.unwrap();
        let fixture = Self {
            db,
            tenant: Uuid::from_u128(8),
            actor: Uuid::new_v4(),
        };
        static CONFIG: std::sync::Once = std::sync::Once::new();
        CONFIG.call_once(|| {
            let path = std::env::temp_dir().join(format!("department-private-{}.json", Uuid::new_v4()));
            std::fs::write(&path, format!(r#"{{"schema_version":1,"keys":[{{"tenant_id":"{}","purpose":"audit","key_id":"test-v1","key_b64":"BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=","active":true}}]}}"#, fixture.tenant)).unwrap();
            std::env::set_var("KABIPAY_PRIVATE_EVENT_KEYS_FILE", path);
        });
        fixture
            .sql(
                "INSERT INTO private_source_cutover VALUES($1,1)",
                vec![fixture.tenant.into()],
            )
            .await;
        fixture
            .sql(
                "INSERT INTO \"user\" VALUES($1,$2)",
                vec![fixture.actor.into(), fixture.tenant.into()],
            )
            .await;
        admin.close().await.unwrap();
        fixture
    }

    pub fn command(&self, code: &str) -> CreateDepartmentCommand {
        CreateDepartmentCommand {
            name: "  Human   Resources ".into(),
            code: code.into(),
            parent_department_id: None,
        }
    }

    pub async fn sql(&self, sql: &str, values: Vec<Value>) {
        self.db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                values,
            ))
            .await
            .unwrap();
    }

    pub async fn seed(&self, tenant: Uuid, code: &str, deleted: bool) -> Uuid {
        let id = Uuid::new_v4();
        self.sql("INSERT INTO department(id,tenant_id,name,code,is_deleted,created_at,updated_at) VALUES($1,$2,$3,$4,$5,$6,$6)", vec![id.into(), tenant.into(), code.into(), code.into(), deleted.into(), Utc::now().into()]).await;
        id
    }

    pub async fn count(&self, audit: bool) -> i64 {
        let sql = if audit {
            "SELECT count(*) AS amount FROM company_event_outbox WHERE source_tenant_id=$1 AND event_stream='audit'"
        } else {
            "SELECT count(*) AS amount FROM department WHERE tenant_id=$1"
        };
        self.db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                [self.tenant.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "amount")
            .unwrap()
    }
}
