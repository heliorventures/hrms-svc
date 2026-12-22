//! Actual GraphQL query on a fresh synthetic read-model schema; not full-chain proof.
#[path = "../../kabipay-auth/tests/support/mod.rs"]
mod support;
use sea_orm::ConnectionTrait;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires explicit owned loopback fixture manifest"]
async fn large_correction_queue_returns_a_page_instead_of_blocking_review() {
    let (_admin, db, schema) = support::owned_fixture().await;
    let tenant = Uuid::new_v4();
    let user = Uuid::new_v4();
    let employee = Uuid::new_v4();
    let role = Uuid::new_v4();
    let permission = Uuid::new_v4();
    let payslip = Uuid::new_v4();
    let cycle = Uuid::new_v4();
    let rejected = Uuid::new_v4();
    let superseded = Uuid::new_v4();
    let approved = Uuid::new_v4();
    db.execute_unprepared(&format!(r#"
INSERT INTO "user"(id,tenant_id,username,password_hash) VALUES('{user}','{tenant}','reviewer','unused');
INSERT INTO role(id,tenant_id,name) VALUES('{role}','{tenant}','reviewer');
INSERT INTO user_role(user_id,role_id) VALUES('{user}','{role}');
INSERT INTO permission(id,resource,action) VALUES('{permission}','payroll','approve');
INSERT INTO role_permission(role_id,permission_id) VALUES('{role}','{permission}');
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES(gen_random_uuid(),'{tenant}','{role}','payroll','approve','ALL');
CREATE TABLE employee_liability(id uuid,tenant_id uuid,employee_id uuid,created_at timestamptz);
CREATE FUNCTION hrms_payable_balance_v1(uuid,uuid,uuid) RETURNS TABLE(outstanding_minor bigint,available_minor bigint) LANGUAGE sql AS $$ SELECT 0::bigint,0::bigint $$;
CREATE TABLE employee_salary_prepayment(id uuid,tenant_id uuid,employee_id uuid,created_at timestamptz);
CREATE TABLE employee_salary_prepayment_application(tenant_id uuid,prepayment_id uuid);
CREATE TABLE payroll_cycle(id uuid,tenant_id uuid,year integer,month integer,status text);
CREATE TABLE payslip(id uuid,tenant_id uuid,employee_id uuid,payroll_cycle_id uuid);
CREATE TABLE payroll_lwp_proposal(tenant_id uuid,id uuid,original_payslip_id uuid,source_version text,assessment jsonb,reason text,created_by uuid,created_at timestamptz);
CREATE TABLE payroll_lwp_adjustment(id uuid,tenant_id uuid,proposal_id uuid);
CREATE TABLE payroll_lwp_proposal_resolution(tenant_id uuid,proposal_id uuid,state text,superseding_proposal_id uuid,reason text,actor_id uuid,created_at timestamptz);
INSERT INTO payroll_cycle VALUES('{cycle}','{tenant}',2026,12,'PROCESSED');
INSERT INTO payslip VALUES('{payslip}','{tenant}','{employee}','{cycle}');
INSERT INTO payroll_lwp_proposal SELECT '{tenant}',gen_random_uuid(),'{payslip}',repeat('a',64),'{{}}','Awaiting independent assessment','{user}',now()+n*interval '1 second' FROM generate_series(1,201) n;
INSERT INTO payroll_lwp_proposal VALUES
 ('{tenant}','{rejected}','{payslip}',repeat('b',64),'{{}}','Rejected','{user}',now()-interval '3 seconds'),
 ('{tenant}','{superseded}','{payslip}',repeat('c',64),'{{}}','Superseded','{user}',now()-interval '2 seconds'),
 ('{tenant}','{approved}','{payslip}',repeat('d',64),'{{}}','Approved','{user}',now()-interval '1 second');
INSERT INTO payroll_lwp_proposal_resolution VALUES
 ('{tenant}','{rejected}','REJECTED',NULL,'Reviewed and rejected','{user}',now()),
 ('{tenant}','{superseded}','SUPERSEDED','{approved}','Newer assessment','{user}',now());
INSERT INTO payroll_lwp_adjustment VALUES(gen_random_uuid(),'{tenant}','{approved}');
"#)).await.unwrap();
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(std::env::var("KABIPAY_CLIENT_SESSION_FIXTURE_MANIFEST").unwrap())
            .unwrap()
            .trim_start_matches('\u{feff}'),
    )
    .unwrap();
    let port = manifest["port"].as_u64().unwrap() as u16;
    let database = manifest["databases"]["auth"].as_str().unwrap();
    let url = format!("postgres://controls_fixture@127.0.0.1:{port}/{database}?sslmode=disable");
    let binding = kabipay_common::db::BoundTenantDatabase::from_values(
        Some(&tenant.to_string()),
        Some(&url),
        Some(&schema),
    )
    .unwrap()
    .unwrap();
    let claims:kabipay_common::context::ClientClaims=serde_json::from_value(json!({"sub":user,"iss":"kabipay-client","iat":0,"exp":0,"tenant_id":tenant,"permissions":["payroll:approve"],"permission_scopes":{"payroll:approve":"ALL"}})).unwrap();
    let graphql = async_graphql::Schema::build(
        kabipay_payroll::resolvers::liabilities::LiabilityQuery,
        async_graphql::EmptyMutation,
        async_graphql::EmptySubscription,
    )
    .data(kabipay_common::db::TenantDbCache::with_binding(binding))
    .data(kabipay_common::db::TenantDbConfig {
        db_host: "127.0.0.1".into(),
        db_port: port,
        db_name: database.into(),
        db_user: "controls_fixture".into(),
        db_password: String::new(),
        schema_name: schema.clone(),
    })
    .data(sea_orm::DatabaseConnection::Disconnected)
    .data(kabipay_common::subgraph::TenantId(tenant))
    .data(claims)
    .finish();
    let result = graphql
        .execute(format!("{{ employeePayables(employeeId:\"{employee}\") }}"))
        .await;
    assert!(
        result.errors.is_empty(),
        "large pending queue must remain reviewable: {:?}",
        result.errors
    );
    let value = result.data.into_json().unwrap();
    assert_eq!(
        value["employeePayables"]["correction_proposals"]
            .as_array()
            .unwrap()
            .len(),
        200
    );
    assert!(!value["employeePayables"]["correction_next_cursor"].is_null());
    let first_rows = value["employeePayables"]["correction_proposals"]
        .as_array()
        .unwrap();
    assert!(first_rows.iter().all(|row| row["state"] == "PENDING"));
    let cursor = &value["employeePayables"]["correction_next_cursor"];
    let date = serde_json::to_string(cursor["created_at"].as_str().unwrap()).unwrap();
    let id = serde_json::to_string(cursor["id"].as_str().unwrap()).unwrap();
    let page_two_query = format!("{{ lateLwpCorrectionProposals(employeeId:\"{employee}\",afterCreatedAt:{date},afterId:{id},first:200) }}");
    let page_two = graphql.execute(page_two_query.as_str()).await;
    assert!(
        page_two.errors.is_empty(),
        "page two: {:?}",
        page_two.errors
    );
    let page_two = page_two.data.into_json().unwrap();
    let page_two = &page_two["lateLwpCorrectionProposals"];
    let remaining = page_two["rows"].as_array().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["state"], "PENDING");
    assert!(first_rows.iter().all(|row| row["id"] != remaining[0]["id"]));
    assert!(page_two["next_cursor"].is_null());

    let all = graphql
        .execute(format!(
            "{{ lateLwpCorrectionProposals(employeeId:\"{employee}\",state:\"ALL\",first:200) }}"
        ))
        .await;
    assert!(all.errors.is_empty(), "all states: {:?}", all.errors);
    let all = all.data.into_json().unwrap();
    let all_rows = all["lateLwpCorrectionProposals"]["rows"]
        .as_array()
        .unwrap();
    for (proposal, state) in [
        (rejected, "REJECTED"),
        (superseded, "SUPERSEDED"),
        (approved, "APPROVED"),
    ] {
        let row = all_rows
            .iter()
            .find(|row| row["id"] == proposal.to_string())
            .expect("terminal proposal in ALL page");
        assert_eq!(row["state"], state);
    }
    assert_eq!(
        all_rows
            .iter()
            .find(|row| row["id"] == rejected.to_string())
            .unwrap()["resolution"]["state"],
        "REJECTED"
    );
    assert_eq!(
        all_rows
            .iter()
            .find(|row| row["id"] == superseded.to_string())
            .unwrap()["resolution"]["superseding_proposal_id"],
        approved.to_string()
    );
    assert!(!all_rows
        .iter()
        .find(|row| row["id"] == approved.to_string())
        .unwrap()["approved_adjustment_id"]
        .is_null());

    for args in [
        format!("afterId:{id}"),
        format!("afterCreatedAt:{date}"),
        format!("afterCreatedAt:{date},afterId:\"not-a-uuid\""),
        format!("afterCreatedAt:\"not-a-date\",afterId:{id}"),
        "first:0".to_string(),
        "state:\"REJECTED\"".to_string(),
    ] {
        let invalid = graphql
            .execute(format!(
                "{{ lateLwpCorrectionProposals(employeeId:\"{employee}\",{args}) }}"
            ))
            .await;
        assert!(
            !invalid.errors.is_empty(),
            "invalid arguments must fail: {args}"
        );
    }

    // The schema retains the original JWT claims; the database authority changes.
    db.execute_unprepared(&format!(
        "DELETE FROM role_permission WHERE role_id='{role}' AND permission_id='{permission}'"
    ))
    .await
    .unwrap();
    let revoked = graphql.execute(page_two_query.as_str()).await;
    assert!(
        !revoked.errors.is_empty(),
        "revoked reviewer must not fetch another page"
    );
    eprintln!("retained correction queue fixture {schema}");
}
