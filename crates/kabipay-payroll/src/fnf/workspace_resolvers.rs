//! Financial-only FNF workspace. Configure-only callers cannot query employees or amounts.
use super::{
    policy, statement_review, valuation_command, valuation_model, workspace_access as access,
};
use async_graphql::{Context, Json, Object, Result};
use kabipay_common::{
    KabiPayError,
    subgraph::{require_client_claims, tenant_db},
};
use kabipay_payables::Action;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

pub struct FnfWorkspaceQuery;
#[Object]
impl FnfWorkspaceQuery {
    async fn fnf_valuation_basis(
        &self,
        ctx: &Context<'_>,
        input: Json<Value>,
    ) -> Result<Json<Value>> {
        let actor = access::read(ctx)?;
        let request: valuation_model::Request = serde_json::from_value(input.0).map_err(|_| {
            KabiPayError::Validation("actual FNF valuation input is incomplete".into())
                .into_graphql()
        })?;
        let subject = super::resolvers::subject(ctx, request.separation_id).await?;
        let tx = access::transaction(ctx, &actor).await?;
        let (facts, policy) = super::valuation_facts::load(
            &tx,
            &actor,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?,
            &subject,
            request.basis_date,
            request.salary_payslip_id,
            request.leave_type_id,
            None,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        let (gross, basis) = valuation_model::basis(&request, &facts, &policy)
            .map_err(KabiPayError::into_graphql)?;
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(
            json!({"grossMinor":gross,"basis":basis,"taxClassification":"UNRESOLVED_UNTIL_PROPOSED_AND_INDEPENDENTLY_APPROVED"}),
        ))
    }
    async fn fnf_financial_cases(
        &self,
        ctx: &Context<'_>,
        after: Option<Uuid>,
        #[graphql(default = 25)] first: i32,
    ) -> Result<Json<Value>> {
        let actor = access::read(ctx)?;
        if !(1..=100).contains(&first) {
            return Err(
                KabiPayError::Validation("choose a page size from 1 to 100".into()).into_graphql(),
            );
        }
        let tx = access::transaction(ctx, &actor).await?;
        let rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT jsonb_build_object('separationId',s.id,'employeeId',e.id,'employeeCode',e.employee_code,'employeeName',concat_ws(' ',e.first_name,e.last_name),'lastWorkingDate',s.last_working_date,'fnfId',f.id,'status',COALESCE(r.status,'UNPREPARED'),'revision',r.revision,'fingerprint',r.fingerprint) AS node FROM separation s JOIN employee e ON e.tenant_id=s.tenant_id AND e.id=s.employee_id AND NOT e.is_deleted LEFT JOIN fnf_settlement f ON f.tenant_id=s.tenant_id AND f.separation_id=s.id LEFT JOIN fnf_review_stage r ON r.tenant_id=f.tenant_id AND r.fnf_id=f.id WHERE s.tenant_id=$1 AND s.status='APPROVED' AND ($2::uuid IS NULL OR s.id>$2) ORDER BY s.id LIMIT $3",
            [actor.tenant().into(),after.into(),i64::from(first+1).into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        let has_next = rows.len() > first as usize;
        let nodes = rows
            .into_iter()
            .take(first as usize)
            .map(|row| row.try_get::<Value>("", "node"))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(
            json!({"endCursor":nodes.last().map(|n|n["separationId"].clone()),"hasNextPage":has_next,"nodes":nodes}),
        ))
    }
    async fn fnf_policy(&self, ctx: &Context<'_>, date: chrono::NaiveDate) -> Result<Json<Value>> {
        let actor = access::read(ctx).or_else(|_| access::require(ctx, Action::FnfConfigure))?;
        let tx = access::transaction(ctx, &actor).await?;
        let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT to_jsonb(p) AS snapshot FROM fnf_policy_version p WHERE tenant_id=$1 AND effective_from<=$2 ORDER BY effective_from DESC,revision DESC LIMIT 1",[actor.tenant().into(),date.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        let value = row
            .map(|r| r.try_get::<Value>("", "snapshot"))
            .transpose()
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        let latest=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT COALESCE(MAX(revision),0) AS revision FROM fnf_policy_version WHERE tenant_id=$1",[actor.tenant().into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?.ok_or_else(||KabiPayError::Internal("policy revision unavailable".into()).into_graphql())?.try_get::<i32>("","revision").map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        let leave=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT jsonb_build_object('id',id,'name',name,'code',code) AS node FROM leave_type WHERE tenant_id=$1 AND NOT is_deleted ORDER BY name,id LIMIT 1001",[actor.tenant().into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        if leave.len() > 1000 {
            return Err(KabiPayError::Validation(
                "leave type catalogue exceeds the bounded selection limit".into(),
            )
            .into_graphql());
        }
        let leave_types = leave
            .into_iter()
            .map(|r| r.try_get::<Value>("", "node"))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(
            json!({"policy":value,"latestRevision":latest,"leaveTypes":leave_types}),
        ))
    }
    async fn fnf_source_candidates(
        &self,
        ctx: &Context<'_>,
        separation_id: Uuid,
    ) -> Result<Json<Value>> {
        let actor = access::read(ctx)?;
        let subject = super::resolvers::subject(ctx, separation_id).await?;
        let tx = access::transaction(ctx, &actor).await?;
        let valuations=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT jsonb_build_object('valuation',to_jsonb(v),'approval',to_jsonb(a)) AS node FROM fnf_valuation v LEFT JOIN fnf_valuation_approval a ON a.tenant_id=v.tenant_id AND a.valuation_id=v.id WHERE v.tenant_id=$1 AND v.employee_id=$2 AND v.separation_id=$3 AND NOT EXISTS(SELECT 1 FROM fnf_valuation later WHERE later.tenant_id=v.tenant_id AND later.identity_id=v.identity_id AND later.revision>v.revision) ORDER BY v.kind,v.id LIMIT 2001",
            [actor.tenant().into(),subject.employee_id.into(),separation_id.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        let sources=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT to_jsonb(l)||jsonb_build_object('outstanding_minor',b.outstanding_minor,'available_minor',b.available_minor) AS node FROM employee_liability l CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=$1 AND l.employee_id=$2 AND l.status='APPROVED' AND l.source_kind IN ('PAYROLL','EXPENSE_ACTUAL','LWP_REFUND','LWP_RECOVERY','SALARY_PAYMENT_REFUND') AND b.outstanding_minor>0 ORDER BY l.created_at,l.id LIMIT 2001",
            [actor.tenant().into(),subject.employee_id.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        if valuations.len() > 2000 || sources.len() > 2000 {
            return Err(KabiPayError::Validation("source list exceeds 2000; resolve existing liabilities before preparing a bounded statement".into()).into_graphql());
        }
        let decode = |rows: Vec<sea_orm::QueryResult>| {
            rows.into_iter()
                .map(|r| r.try_get::<Value>("", "node"))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(KabiPayError::from)
                .map_err(KabiPayError::into_graphql)
        };
        let payroll_context =
            super::payroll_context::read(&tx, actor.tenant(), subject.employee_id)
                .await
                .map_err(KabiPayError::into_graphql)?;
        let stage = match super::source::find(&tx, actor.tenant(), separation_id, false)
            .await
            .map_err(KabiPayError::into_graphql)?
        {
            Some(f) => statement_review::load(&tx, actor.tenant(), f.id, false)
                .await
                .map_err(KabiPayError::into_graphql)?,
            None => None,
        };
        let leave_types=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT jsonb_build_object('id',id,'name',name,'code',code) AS node FROM leave_type WHERE tenant_id=$1 AND NOT is_deleted ORDER BY name,id LIMIT 1001",[actor.tenant().into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        if leave_types.len() > 1000 {
            return Err(KabiPayError::Validation(
                "leave type catalogue exceeds the bounded selection limit".into(),
            )
            .into_graphql());
        }
        let result = json!({"valuations":decode(valuations)?,"liabilities":decode(sources)?,"payrollContext":payroll_context,"stage":stage,"leaveTypes":decode(leave_types)?});
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(result))
    }
    async fn fnf_statement(&self, ctx: &Context<'_>, separation_id: Uuid) -> Result<Json<Value>> {
        let actor = access::read(ctx)?;
        let subject = super::resolvers::subject(ctx, separation_id).await?;
        let tx = access::transaction(ctx, &actor).await?;
        let row=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT s.projection,s.fnf_id FROM fnf_statement s JOIN fnf_settlement f ON f.tenant_id=s.tenant_id AND f.id=s.fnf_id WHERE s.tenant_id=$1 AND f.separation_id=$2",[actor.tenant().into(),separation_id.into()])).await.map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?;
        let result = if let Some(row) = row {
            let fnf: Uuid = row
                .try_get("", "fnf_id")
                .map_err(KabiPayError::from)
                .map_err(KabiPayError::into_graphql)?;
            let liability = kabipay_payables::find_generated(
                &tx,
                actor.tenant(),
                subject.employee_id,
                kabipay_payables::GeneratedKind::Fnf,
                fnf,
            )
            .await
            .map_err(KabiPayError::into_graphql)?;
            let remaining =
                kabipay_payables::remaining(&tx, actor.tenant(), subject.employee_id, liability.id)
                    .await
                    .map_err(KabiPayError::into_graphql)?;
            json!({"statement":row.try_get::<Value>("","projection").map_err(KabiPayError::from).map_err(KabiPayError::into_graphql)?,"cash":{"liabilityId":liability.id,"issuedMinor":liability.amount_minor,"outstandingMinor":remaining,"status":if liability.amount_minor==0{"NO_CASH_DUE"}else if remaining==0{"PAID"}else{"UNPAID"}}})
        } else {
            Value::Null
        };
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(result))
    }
}

pub struct FnfWorkspaceMutation;
#[Object]
impl FnfWorkspaceMutation {
    async fn publish_fnf_policy(
        &self,
        ctx: &Context<'_>,
        input: Json<Value>,
    ) -> Result<Json<Value>> {
        let actor = access::require(ctx, Action::FnfConfigure)?;
        let tx = access::transaction(ctx, &actor).await?;
        let request: policy::Publish = serde_json::from_value(input.0).map_err(|_| {
            KabiPayError::Validation("effective FNF policy input is incomplete".into())
                .into_graphql()
        })?;
        let result = policy::publish(&tx, &actor, &request)
            .await
            .map_err(KabiPayError::into_graphql)?;
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(json!(result)))
    }
    async fn propose_fnf_valuation(
        &self,
        ctx: &Context<'_>,
        input: Json<Value>,
        expected_revision: i32,
    ) -> Result<Json<Value>> {
        let actor = access::require(ctx, Action::FnfPrepare)?;
        let request: valuation_model::Request = serde_json::from_value(input.0).map_err(|_| {
            KabiPayError::Validation("actual FNF valuation input is incomplete".into())
                .into_graphql()
        })?;
        let subject = super::resolvers::subject(ctx, request.separation_id).await?;
        let tx = access::transaction(ctx, &actor).await?;
        let result = valuation_command::propose(
            &tx,
            &actor,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?,
            &subject,
            &request,
            expected_revision,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(json!(result)))
    }
    async fn decide_fnf_valuation(
        &self,
        ctx: &Context<'_>,
        separation_id: Uuid,
        valuation_id: Uuid,
        source_version: String,
        approve: bool,
        reason: String,
        evidence: Json<Value>,
    ) -> Result<Json<Value>> {
        let actor = access::require(ctx, Action::FnfApprove)?;
        let subject = super::resolvers::subject(ctx, separation_id).await?;
        let tx = access::transaction(ctx, &actor).await?;
        let result = valuation_command::decide(
            &tx,
            &actor,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?,
            &subject,
            valuation_id,
            &source_version,
            approve,
            &reason,
            evidence.0,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        tx.commit()
            .await
            .map_err(KabiPayError::from)
            .map_err(KabiPayError::into_graphql)?;
        Ok(Json(result))
    }
    async fn review_fnf_statement(
        &self,
        ctx: &Context<'_>,
        separation_id: Uuid,
        fnf_id: Uuid,
        revision: i64,
        fingerprint: String,
        command: String,
        reason: String,
    ) -> Result<Json<Value>> {
        let actor = if command == "SUBMIT" {
            access::require(ctx, Action::FnfPrepare)?
        } else {
            access::require(ctx, Action::FnfApprove)?
        };
        let subject = super::resolvers::subject(ctx, separation_id).await?;
        let db = tenant_db(ctx, actor.tenant()).await?;
        let result = statement_review::transition(
            &db,
            actor.tenant(),
            require_client_claims(ctx)?,
            ctx.data::<kabipay_common::entitlements::Entitlements>()?,
            &subject,
            fnf_id,
            revision,
            &fingerprint,
            &command,
            &reason,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(Json(json!(result)))
    }
}
