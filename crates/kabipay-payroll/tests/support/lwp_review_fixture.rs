//! Real proposal commands in the new, receipt-bound financial fixture only.
use super::*;
use kabipay_payroll::services::{lwp_proposal_review, payroll_lwp_correction};

pub async fn verify_proposal_lifecycle(
    f: &Fixture,
    payslip: Uuid,
    maker: &ClientClaims,
    checker: &ClientClaims,
    context: &Entitlements,
) {
    let tenant = f.loan.tenant;
    let configure = PayableAuthority::local(maker, tenant, Action::PayrollConfigure).unwrap();
    let prepare = PayableAuthority::local(maker, tenant, Action::PayrollPrepare).unwrap();
    let review = PayableAuthority::local(checker, tenant, Action::PayrollReview).unwrap();
    let revision: i32 = f
        .admin
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT COALESCE(MAX(revision),0)::integer AS revision FROM payroll_liability_policy",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "revision")
        .unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    payroll_lwp_correction::save_policy(
        &tx,
        &configure,
        payroll_lwp_correction::Policy {
            revision: revision + 1,
            effective_from: f.loan.today - chrono::Duration::days(365),
            protected_salary_minor: 0,
            recovery_basis_points: 10000,
            recovery_order: "LWP_THEN_LOANS".into(),
            cutoff_days: 3650,
            policy_reference: "Synthetic reviewed late-LWP policy".into(),
            legal_reference: "Synthetic reviewed recovery assessment".into(),
            reason: "Exercise auditable proposal lifecycle".into(),
        },
        revision,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let preview = payroll_lwp_correction::preview(&tx, tenant, payslip, context.business_date())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let version = preview["source_version"].as_str().unwrap();
    assert_ne!(version, "0".repeat(64));
    let old = Uuid::new_v4();
    f.admin.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO payroll_lwp_proposal(tenant_id,id,original_payslip_id,source_version,assessment,reason,created_by) VALUES($1,$2,$3,$4,'{}','Synthetic obsolete source assessment',$5)",
        vec![tenant.into(),old.into(),payslip.into(),"0".repeat(64).into(),maker.sub.into()])).await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let proposal = payroll_lwp_correction::propose(
        &tx,
        &prepare,
        payslip,
        context.business_date(),
        version,
        json!({"assessment_reference":"Reviewed zero-difference assessment"}),
        "Current source review requires independent closure",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let resolved=f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT state,superseding_proposal_id FROM payroll_lwp_proposal_resolution WHERE tenant_id=$1 AND proposal_id=$2",[tenant.into(),old.into()])).await.unwrap().unwrap();
    assert_eq!(
        resolved.try_get::<String>("", "state").unwrap(),
        "SUPERSEDED"
    );
    assert_eq!(
        resolved
            .try_get::<Uuid>("", "superseding_proposal_id")
            .unwrap(),
        proposal
    );
    let tx = f.loan.db.begin().await.unwrap();
    assert!(
        payroll_lwp_correction::approve(&tx, &review, old, context.business_date())
            .await
            .unwrap_err()
            .to_string()
            .contains("rejected or superseded")
    );
    tx.rollback().await.unwrap();
    let self_review = PayableAuthority::local(maker, tenant, Action::PayrollReview).unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    assert!(lwp_proposal_review::reject(
        &tx,
        &self_review,
        proposal,
        "Maker cannot reject independently"
    )
    .await
    .is_err());
    tx.rollback().await.unwrap();
    let reason = "Independent review closes this zero-difference proposal";
    for _ in 0..2 {
        let tx = f.loan.db.begin().await.unwrap();
        assert_eq!(
            lwp_proposal_review::reject(&tx, &review, proposal, reason)
                .await
                .unwrap(),
            proposal
        );
        tx.commit().await.unwrap();
    }
    let tx = f.loan.db.begin().await.unwrap();
    assert!(lwp_proposal_review::reject(
        &tx,
        &review,
        proposal,
        "Different terminal evidence must conflict"
    )
    .await
    .is_err());
    tx.rollback().await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    assert!(
        payroll_lwp_correction::approve(&tx, &review, proposal, context.business_date())
            .await
            .unwrap_err()
            .to_string()
            .contains("rejected or superseded")
    );
    tx.rollback().await.unwrap();
    assert!(f.admin.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE payroll_lwp_proposal_resolution SET reason='Altered evidence' WHERE tenant_id=$1 AND proposal_id=$2",[tenant.into(),proposal.into()])).await.is_err());
    assert!(f
        .admin
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM payroll_lwp_proposal_resolution WHERE tenant_id=$1 AND proposal_id=$2",
            [tenant.into(), proposal.into()]
        ))
        .await
        .is_err());
    // Current authority is checked before replay, then restored exactly in this new fixture.
    let scopes:serde_json::Value=f.admin.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT COALESCE(jsonb_agg(to_jsonb(p)),'[]') AS scopes FROM permission_scope p JOIN user_role u ON u.role_id=p.role_id WHERE p.tenant_id=$1 AND u.user_id=$2 AND p.resource='payroll' AND p.action='approve'",[tenant.into(),checker.sub.into()])).await.unwrap().unwrap().try_get("","scopes").unwrap();
    assert!(!scopes.as_array().unwrap().is_empty());
    f.admin.execute(Statement::from_sql_and_values(DbBackend::Postgres,"DELETE FROM permission_scope p USING user_role u WHERE u.role_id=p.role_id AND p.tenant_id=$1 AND u.user_id=$2 AND p.resource='payroll' AND p.action='approve'",[tenant.into(),checker.sub.into()])).await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    assert!(lwp_proposal_review::reject(&tx, &review, proposal, reason)
        .await
        .is_err());
    tx.rollback().await.unwrap();
    f.admin.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO permission_scope SELECT * FROM jsonb_populate_recordset(NULL::permission_scope,$1)",[scopes.into()])).await.unwrap();
    let tx = f.loan.db.begin().await.unwrap();
    let race = payroll_lwp_correction::propose(
        &tx,
        &prepare,
        payslip,
        context.business_date(),
        version,
        json!({"assessment_reference":"Another current zero-difference assessment"}),
        "Concurrent independent terminal review",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let first = async {
        let tx = f.loan.db.begin().await.unwrap();
        let result =
            lwp_proposal_review::reject(&tx, &review, race, "Independent decision A").await;
        if result.is_ok() {
            tx.commit().await.unwrap();
        } else {
            tx.rollback().await.unwrap();
        }
        result
    };
    let second = async {
        let tx = f.loan.db.begin().await.unwrap();
        let result =
            lwp_proposal_review::reject(&tx, &review, race, "Independent decision B").await;
        if result.is_ok() {
            tx.commit().await.unwrap();
        } else {
            tx.rollback().await.unwrap();
        }
        result
    };
    let (a, b) = tokio::join!(first, second);
    assert!(
        a.is_ok() ^ b.is_ok(),
        "exactly one conflicting terminal decision may commit"
    );
    eprintln!("Actual late-LWP supersession, independent rejection, replay, immutability, revocation and concurrent decision passed");
}
