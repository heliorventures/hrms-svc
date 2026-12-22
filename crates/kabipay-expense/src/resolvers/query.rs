//! Root query resolvers for kabipay-expense.

use async_graphql::{Context, Object, Result, ID};
use kabipay_common::{
    client_data_scope::{
        data_scope_from_claims, resolve_employee_scope_filter, resolve_viewer_employee,
    },
    context::{
        ClientClaims, ScopeType, PERM_EXPENSE_APPROVE, PERM_EXPENSE_MANAGE,
        PERM_EXPENSE_PAY, PERM_EXPENSE_READ, PERM_EXPENSE_SUBMIT, PERM_TRAVEL_APPROVE,
        PERM_TRAVEL_MANAGE, PERM_TRAVEL_READ, PERM_TRAVEL_SUBMIT,
    },
    subgraph::{require_tenant_id, resolve_client_employee_id, tenant_db},
    KabiPayError, KabiPayResult,
};

use crate::resolvers::types::{
    ExpenseCategoryDto, ExpenseDto, ExpensePolicyDto, ExpenseSubmissionHints, TravelRequestDto,
};
use crate::services::{expense_service, travel_request_service};
use uuid::Uuid;

pub(crate) fn parse_uuid(id: &ID, field: &'static str) -> Result<Uuid> {
    Uuid::parse_str(id.as_str())
        .map_err(|e| KabiPayError::Validation(format!("invalid {field}: {e}")).into_graphql())
}

#[cfg(test)]
fn expense_read_scope_from_claims(claims: Option<&ClientClaims>) -> KabiPayResult<ScopeType> {
    data_scope_from_claims(claims, PERM_EXPENSE_READ)
}

#[cfg(test)]
fn travel_read_scope_from_claims(claims: Option<&ClientClaims>) -> KabiPayResult<ScopeType> {
    data_scope_from_claims(claims, PERM_TRAVEL_READ)
}

fn request_list_scope_from_claims(
    claims: Option<&ClientClaims>,
    permissions: &[&str],
    resource: &str,
) -> KabiPayResult<ScopeType> {
    let claims = claims.ok_or(KabiPayError::Unauthorised)?;
    let assigned: Vec<_> = permissions
        .iter()
        .copied()
        .filter(|permission| claims.has_any_permission(&[*permission]))
        .collect();
    if assigned.is_empty() {
        return Err(KabiPayError::Forbidden(format!(
            "a scoped {resource} permission is required"
        )));
    }
    assigned
        .into_iter()
        .filter_map(|permission| claims.scope_for_permission(permission))
        .max_by_key(|scope| scope.rank())
        .ok_or_else(|| {
            KabiPayError::Forbidden(format!(
                "assigned {resource} permissions require an explicit valid scope"
            ))
        })
}

fn expense_list_scope_from_claims(claims: Option<&ClientClaims>) -> KabiPayResult<ScopeType> {
    request_list_scope_from_claims(
        claims,
        &[
            PERM_EXPENSE_READ,
            PERM_EXPENSE_SUBMIT,
            PERM_EXPENSE_APPROVE,
            PERM_EXPENSE_MANAGE,
            PERM_EXPENSE_PAY,
        ],
        "expense",
    )
}

fn travel_list_scope_from_claims(claims: Option<&ClientClaims>) -> KabiPayResult<ScopeType> {
    request_list_scope_from_claims(
        claims,
        &[
            PERM_TRAVEL_READ,
            PERM_TRAVEL_SUBMIT,
            PERM_TRAVEL_APPROVE,
            PERM_TRAVEL_MANAGE,
        ],
        "travel",
    )
}

fn expense_submit_scope(ctx: &Context<'_>) -> Result<ScopeType> {
    let scope = data_scope_from_claims(ctx.data_opt::<ClientClaims>(), PERM_EXPENSE_SUBMIT)
        .map_err(KabiPayError::into_graphql)?;
    if scope != ScopeType::Self_ {
        return Err(KabiPayError::Forbidden(format!(
            "{PERM_EXPENSE_SUBMIT} permission requires SELF scope"
        ))
        .into_graphql());
    }
    Ok(scope)
}

fn expense_list_scope(ctx: &Context<'_>) -> Result<ScopeType> {
    expense_list_scope_from_claims(ctx.data_opt::<ClientClaims>())
        .map_err(KabiPayError::into_graphql)
}

fn travel_list_scope(ctx: &Context<'_>) -> Result<ScopeType> {
    travel_list_scope_from_claims(ctx.data_opt::<ClientClaims>())
        .map_err(KabiPayError::into_graphql)
}

fn expense_manage_all_scope_from_claims(
    claims: Option<&ClientClaims>,
) -> KabiPayResult<ScopeType> {
    let scope = data_scope_from_claims(claims, PERM_EXPENSE_MANAGE)?;
    if scope != ScopeType::All {
        return Err(KabiPayError::Forbidden(format!(
            "{PERM_EXPENSE_MANAGE} permission requires ALL scope"
        )));
    }
    Ok(scope)
}

fn require_expense_configuration(ctx: &Context<'_>) -> Result<()> {
    expense_manage_all_scope_from_claims(ctx.data_opt::<ClientClaims>())
        .map(|_| ())
        .map_err(KabiPayError::into_graphql)
}

pub struct QueryRoot;

impl QueryRoot {
    async fn request_attachment(
        &self, ctx: &Context<'_>, request_id: ID, scope: ScopeType,
        kind: crate::services::request_attachment_service::RequestKind,
    ) -> Result<Option<crate::services::request_attachment_service::RequestAttachment>> {
        let tenant_id = require_tenant_id(ctx)?;
        let id = parse_uuid(&request_id, "requestId")?;
        let db = tenant_db(ctx, tenant_id).await?;
        let viewer = resolve_viewer_employee(ctx, &db, tenant_id).await?;
        let filter = resolve_employee_scope_filter(&db, tenant_id, scope, viewer)
            .await.map_err(KabiPayError::into_graphql)?;
        crate::services::request_attachment_service::load_attachment(&db, tenant_id, id, kind, &filter)
            .await.map_err(KabiPayError::into_graphql)
    }
}

#[Object]
impl QueryRoot {
    async fn expense_tax_workbench(&self,ctx:&Context<'_>,category_id:Option<ID>,review_state:Option<String>,after_date:Option<chrono::NaiveDate>,after_id:Option<ID>,limit:Option<i32>,basis_date:Option<chrono::NaiveDate>)->Result<async_graphql::Json<serde_json::Value>>{
        use sea_orm::{ConnectionTrait,DbBackend,Statement,TransactionTrait};
        let tenant=require_tenant_id(ctx)?;let claims=ctx.data::<ClientClaims>()?;
        let review=kabipay_payables::PayableAuthority::local(claims,tenant,kabipay_payables::Action::ExpenseTaxReview).ok();
        let configure=kabipay_payables::PayableAuthority::local(claims,tenant,kabipay_payables::Action::ExpenseTaxConfigure).ok();
        let actor=review.as_ref().or(configure.as_ref()).ok_or_else(||KabiPayError::Unauthorised.into_graphql())?;
        let db=tenant_db(ctx,tenant).await?;let tx=db.begin().await.map_err(KabiPayError::from)?;actor.revalidate(&tx).await.map_err(KabiPayError::into_graphql)?;
        let categories=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT jsonb_build_object('id',c.id,'name',c.name,'policy',(SELECT to_jsonb(p) FROM expense_tax_policy p WHERE p.tenant_id=c.tenant_id AND p.category_id=c.id ORDER BY revision DESC LIMIT 1),'effective_policy',(SELECT to_jsonb(p) FROM expense_tax_policy p WHERE p.tenant_id=c.tenant_id AND p.category_id=c.id AND p.fiscal_year=(EXTRACT(YEAR FROM $2::date)::integer-CASE WHEN EXTRACT(MONTH FROM $2::date)<4 THEN 1 ELSE 0 END) AND p.effective_from<=$2::date AND (p.effective_until IS NULL OR p.effective_until>=$2::date) ORDER BY p.revision DESC LIMIT 1)) AS snapshot FROM expense_category c WHERE c.tenant_id=$1 AND NOT c.is_deleted ORDER BY c.name,c.id LIMIT 501",[tenant.into(),basis_date.into()])).await.map_err(KabiPayError::from)?;
        if categories.len()>500{return Err(KabiPayError::Validation("tax category limit exceeded; complete policy review is required".into()).into_graphql());}
        let categories=categories.into_iter().map(|r|r.try_get::<serde_json::Value>("","snapshot")).collect::<std::result::Result<Vec<_>,_>>().map_err(KabiPayError::from)?;
        let category = category_id.as_ref().map(|id| parse_uuid(id, "categoryId")).transpose()?;
        let after = after_id.as_ref().map(|id| parse_uuid(id, "afterId")).transpose()?;
        if after_date.is_some() != after.is_some() {
            return Err(KabiPayError::Validation("both cursor date and id are required".into()).into_graphql());
        }
        let review_state = review_state.unwrap_or_else(|| "ALL".into());
        if !matches!(review_state.as_str(), "ALL" | "UNREVIEWED" | "REVIEWED") {
            return Err(KabiPayError::Validation("invalid claim review filter".into()).into_graphql());
        }
        let limit = limit.unwrap_or(200);
        if !(1..=200).contains(&limit) {
            return Err(KabiPayError::Validation("claim page size must be between 1 and 200".into()).into_graphql());
        }
        let (claims, next_cursor) = if review.is_some() {
            let mut rows=tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT jsonb_build_object('id',e.id,'employee_id',e.employee_id,'category_id',e.expense_category_id,'title',e.title,'approved_amount',e.approved_amount::text,'expense_date',e.expense_date,'decision',d.snapshot) AS snapshot,e.expense_date,e.id FROM expense e LEFT JOIN LATERAL (SELECT to_jsonb(t) AS snapshot FROM expense_tax_decision t WHERE t.tenant_id=e.tenant_id AND t.expense_id=e.id ORDER BY t.revision DESC LIMIT 1) d ON true WHERE e.tenant_id=$1 AND NOT e.is_deleted AND e.status IN ('APPROVED','PARTIAL_APPROVED') AND e.approved_amount>0 AND e.payment_status<>'PAID' AND ($2::uuid IS NULL OR e.expense_category_id=$2) AND ($3='ALL' OR ($3='UNREVIEWED' AND d.snapshot IS NULL) OR ($3='REVIEWED' AND d.snapshot IS NOT NULL)) AND ($4::date IS NULL OR (e.expense_date,e.id)>($4::date,$5::uuid)) AND NOT EXISTS (SELECT 1 FROM employee_liability l CROSS JOIN LATERAL hrms_payable_balance_v1(l.tenant_id,l.employee_id,l.id) b WHERE l.tenant_id=e.tenant_id AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=e.id AND b.outstanding_minor<=0) ORDER BY e.expense_date,e.id LIMIT $6",[tenant.into(),category.into(),review_state.into(),after_date.into(),after.into(),(limit as i64 + 1).into()])).await.map_err(KabiPayError::from)?;
            let more = rows.len() > limit as usize;
            if more { rows.pop(); }
            let cursor = if more { let row=rows.last().ok_or_else(|| KabiPayError::Internal("claim page cursor unavailable".into()).into_graphql())?; Some(serde_json::json!({"date":row.try_get::<chrono::NaiveDate>("","expense_date").map_err(KabiPayError::from)?,"id":row.try_get::<Uuid>("","id").map_err(KabiPayError::from)?})) } else { None };
            let claims=rows.into_iter().map(|r|r.try_get::<serde_json::Value>("","snapshot")).collect::<std::result::Result<Vec<_>,_>>().map_err(KabiPayError::from)?;
            (claims,cursor)
        } else { (Vec::new(),None) };
        tx.commit().await.map_err(KabiPayError::from)?;Ok(async_graphql::Json(serde_json::json!({"categories":categories,"claims":claims,"next_cursor":next_cursor,"basis_date":basis_date})))
    }
    async fn expense_attachment(&self, ctx: &Context<'_>, expense_id: ID) -> Result<Option<crate::services::request_attachment_service::RequestAttachment>> {
        let scope = expense_list_scope(ctx)?;
        self.request_attachment(ctx, expense_id, scope, crate::services::request_attachment_service::RequestKind::Expense).await
    }

    async fn travel_request_attachment(&self, ctx: &Context<'_>, travel_request_id: ID) -> Result<Option<crate::services::request_attachment_service::RequestAttachment>> {
        let scope = travel_list_scope(ctx)?;
        self.request_attachment(ctx, travel_request_id, scope, crate::services::request_attachment_service::RequestKind::Travel).await
    }

    async fn expense_health(&self) -> &'static str {
        "ok"
    }

    async fn expense_categories(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 100)] limit: u64,
    ) -> Result<Vec<ExpenseCategoryDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        expense_list_scope(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let rows = expense_service::list_categories(&db, tenant_id, limit)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows.into_iter().map(ExpenseCategoryDto::from).collect())
    }

    async fn expenses(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 100)] limit: u64,
    ) -> Result<Vec<ExpenseDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        let scope = expense_list_scope(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let viewer = resolve_viewer_employee(ctx, &db, tenant_id).await?;
        let filt = resolve_employee_scope_filter(&db, tenant_id, scope, viewer)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let rows = expense_service::list_expenses(&db, tenant_id, limit, &filt)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows.into_iter().map(ExpenseDto::from).collect())
    }

    /// Travel / trip requests for the caller's exact `travel:read` data scope.
    async fn travel_requests(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 100)] limit: u64,
    ) -> Result<Vec<TravelRequestDto>> {
        let tenant_id = require_tenant_id(ctx)?;
        let scope = travel_list_scope(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let viewer = resolve_viewer_employee(ctx, &db, tenant_id).await?;
        let filt = resolve_employee_scope_filter(&db, tenant_id, scope, viewer)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let rows = travel_request_service::list_travel_requests(&db, tenant_id, limit, &filt)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows.into_iter().map(TravelRequestDto::from).collect())
    }

    async fn expense_submission_hints(
        &self,
        ctx: &Context<'_>,
        expense_category_id: ID,
    ) -> Result<ExpenseSubmissionHints> {
        let tenant_id = require_tenant_id(ctx)?;
        expense_submit_scope(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let employee_id = resolve_client_employee_id(ctx, &db, tenant_id)
            .await
            .map_err(KabiPayError::into_graphql)?;
        let cid = parse_uuid(&expense_category_id, "expenseCategoryId")?;
        let cat =
            expense_service::get_expense_category(&db, tenant_id, cid).await?;

        let h = expense_service::resolve_expense_submit_constraints(
            &db,
            tenant_id,
            cid,
            employee_id,
            cat.max_amount_per_claim,
        )
        .await
        .map_err(KabiPayError::into_graphql)?;
        Ok(ExpenseSubmissionHints {
            expense_category_id,
            max_amount_per_claim: h.max_amount_per_claim.map(|d| d.to_string()),
            receipt_required: h.receipt_required,
            limit_per_month: h.limit_per_month.map(|d| d.to_string()),
            limit_per_day: h.limit_per_day.map(|d| d.to_string()),
        })
    }

    /// Scoped expense policies for a category (**`expense:manage`**).
    async fn expense_policies_for_admin(
        &self,
        ctx: &Context<'_>,
        expense_category_id: ID,
    ) -> Result<Vec<ExpensePolicyDto>> {
        require_expense_configuration(ctx)?;
        let tenant_id = require_tenant_id(ctx)?;
        let db = tenant_db(ctx, tenant_id).await?;
        let cid = parse_uuid(&expense_category_id, "expenseCategoryId")?;
        let rows = expense_service::list_expense_policies_for_category(&db, tenant_id, cid)
            .await
            .map_err(KabiPayError::into_graphql)?;
        Ok(rows.into_iter().map(ExpensePolicyDto::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_graphql::{EmptyMutation, EmptySubscription, Request, Schema};
    use kabipay_common::client_data_scope::EmployeeScopeFilter;
    use kabipay_common::context::{
        ClientClaims, ScopeType, CLIENT_JWT_ISSUER, PERM_EXPENSE_MANAGE, PERM_TRAVEL_READ,
    };
    use kabipay_common::subgraph::TenantId;
    use std::collections::HashMap;

    fn claims(permission: &str, scope: Option<&str>) -> ClientClaims {
        let permission_scopes = scope
            .map(|scope| HashMap::from([(permission.to_string(), scope.to_string())]))
            .unwrap_or_default();
        ClientClaims {
            sub: Uuid::new_v4(),
            iss: CLIENT_JWT_ISSUER.into(),
            exp: 0,
            iat: 0,
            tenant_id: Uuid::new_v4(),
            email: String::new(),
            employee_id: Some(Uuid::new_v4()),
            must_change_password: false,
            roles: vec![],
            permissions: vec![permission.into()],
            permission_scopes,
            resource_scopes: HashMap::new(),
        }
    }

    fn claims_without_permissions() -> ClientClaims {
        let mut claims = claims("unrelated:read", Some("ALL"));
        claims.permissions.clear();
        claims.permission_scopes.clear();
        claims
    }

    async fn execute_query(claims: ClientClaims, query: &str) -> async_graphql::Response {
        let tenant_id = claims.tenant_id;
        Schema::build(QueryRoot, EmptyMutation, EmptySubscription)
            .data(TenantId(tenant_id))
            .data(claims)
            .finish()
            .execute(Request::new(query))
            .await
    }

    fn assert_permission_denied_before_db(
        response: &async_graphql::Response,
        expected_message: &str,
    ) {
        assert_eq!(response.errors.len(), 1, "unexpected response: {response:?}");
        let message = &response.errors[0].message;
        assert!(
            message.contains(expected_message),
            "unexpected denial: {message}"
        );
        assert!(!message.contains("TenantDbCache"));
        assert!(!message.contains("database"));
    }

    #[tokio::test]
    async fn request_file_attachment_permissions_match_parent_domains_before_database_access() {
        for (query, denied, message) in [
            ("{ expenseAttachment(expenseId: \"00000000-0000-0000-0000-000000000000\") { fileName } }", PERM_TRAVEL_READ, "scoped expense permission"),
            ("{ travelRequestAttachment(travelRequestId: \"00000000-0000-0000-0000-000000000000\") { fileName } }", PERM_EXPENSE_READ, "scoped travel permission"),
        ] {
            let response = execute_query(claims(denied, Some("ALL")), query).await;
            assert_permission_denied_before_db(&response, message);
        }
        for permission in [PERM_EXPENSE_APPROVE, PERM_TRAVEL_APPROVE] {
            let scoped = claims(permission, Some("TEAM"));
            let gate = if permission == PERM_EXPENSE_APPROVE { expense_list_scope_from_claims } else { travel_list_scope_from_claims };
            assert_eq!(gate(Some(&scoped)).unwrap(), ScopeType::Team);
        }
    }

    #[test]
    fn expense_and_travel_read_gates_require_their_own_exact_scopes() {
        for (gate, permission) in [
            (
                expense_read_scope_from_claims
                    as fn(Option<&ClientClaims>) -> KabiPayResult<ScopeType>,
                PERM_EXPENSE_READ,
            ),
            (
                travel_read_scope_from_claims
                    as fn(Option<&ClientClaims>) -> KabiPayResult<ScopeType>,
                PERM_TRAVEL_READ,
            ),
        ] {
            for (wire_scope, expected) in [
                ("SELF", ScopeType::Self_),
                ("TEAM", ScopeType::Team),
                ("ALL", ScopeType::All),
            ] {
                assert_eq!(
                    gate(Some(&claims(permission, Some(wire_scope))))
                        .expect("valid exact read scope"),
                    expected
                );
            }

            assert!(matches!(
                gate(Some(&claims(permission, None))),
                Err(KabiPayError::Forbidden(_))
            ));
        }

        assert!(matches!(
            expense_read_scope_from_claims(Some(&claims(PERM_TRAVEL_READ, Some("ALL")))),
            Err(KabiPayError::Forbidden(_))
        ));
        assert!(matches!(
            travel_read_scope_from_claims(Some(&claims(PERM_EXPENSE_READ, Some("ALL")))),
            Err(KabiPayError::Forbidden(_))
        ));
    }

    #[test]
    fn approval_scope_can_open_its_matching_request_list_without_read_permission() {
        assert_eq!(
            expense_list_scope_from_claims(Some(&claims(PERM_EXPENSE_APPROVE, Some("TEAM"))))
                .expect("expense approver needs the scoped approval list"),
            ScopeType::Team
        );
        assert_eq!(
            travel_list_scope_from_claims(Some(&claims(PERM_TRAVEL_APPROVE, Some("ALL"))))
                .expect("travel approver needs the scoped approval list"),
            ScopeType::All
        );
        assert!(matches!(
            expense_list_scope_from_claims(Some(&claims(PERM_EXPENSE_APPROVE, None))),
            Err(KabiPayError::Forbidden(_))
        ));
        assert!(matches!(
            travel_list_scope_from_claims(Some(&claims(PERM_EXPENSE_APPROVE, Some("ALL")))),
            Err(KabiPayError::Forbidden(_))
        ));
    }

    #[test]
    fn expense_policy_admin_requires_exact_all_manage_scope() {
        assert!(expense_manage_all_scope_from_claims(Some(&claims(
            PERM_EXPENSE_MANAGE,
            Some("ALL"),
        )))
        .is_ok());

        for scope in [None, Some("INVALID"), Some("SELF"), Some("TEAM"), Some("DEPARTMENT")] {
            assert!(matches!(
                expense_manage_all_scope_from_claims(Some(&claims(PERM_EXPENSE_MANAGE, scope))),
                Err(KabiPayError::Forbidden(_))
            ));
        }

        assert!(matches!(
            expense_manage_all_scope_from_claims(Some(&claims(PERM_EXPENSE_READ, Some("ALL")))),
            Err(KabiPayError::Forbidden(_))
        ));
    }

    #[test]
    fn expense_and_travel_target_filters_enforce_self_recursive_team_and_all() {
        let viewer_id = Uuid::new_v4();
        let descendant_id = Uuid::new_v4();
        let outside_id = Uuid::new_v4();

        let self_filter = EmployeeScopeFilter::EmployeeIds(vec![viewer_id]);
        let team_filter = EmployeeScopeFilter::EmployeeIds(vec![viewer_id, descendant_id]);

        assert!(self_filter.allows_employee(viewer_id));
        assert!(!self_filter.allows_employee(descendant_id));
        assert!(team_filter.allows_employee(viewer_id));
        assert!(team_filter.allows_employee(descendant_id));
        assert!(!team_filter.allows_employee(outside_id));
        assert!(EmployeeScopeFilter::Unrestricted.allows_employee(outside_id));
    }

    #[tokio::test]
    async fn expense_submission_hints_and_configuration_use_their_exact_permissions() {
        let category_id = Uuid::new_v4();
        let fields = vec![
            (
                format!(
                    "{{ expenseSubmissionHints(expenseCategoryId: \"{category_id}\") {{ __typename }} }}"
                ),
                PERM_EXPENSE_SUBMIT,
                PERM_EXPENSE_READ,
                true,
            ),
            (
                format!(
                    "{{ expensePoliciesForAdmin(expenseCategoryId: \"{category_id}\") {{ __typename }} }}"
                ),
                PERM_EXPENSE_MANAGE,
                PERM_EXPENSE_READ,
                true,
            ),
        ];

        for (query, required_permission, sibling_permission, requires_scope) in fields {
            for denied_claims in [
                claims_without_permissions(),
                claims(sibling_permission, Some("ALL")),
            ] {
                let response = execute_query(denied_claims, &query).await;
                assert_permission_denied_before_db(
                    &response,
                    &format!("{required_permission} permission required"),
                );
            }

            if requires_scope {
                for scope in [None, Some("INVALID")] {
                    let response = execute_query(claims(required_permission, scope), &query).await;
                    assert_permission_denied_before_db(
                        &response,
                        &format!(
                            "{required_permission} permission requires an explicit valid scope"
                        ),
                    );
                }
            }

            if required_permission == PERM_EXPENSE_MANAGE {
                for scope in ["SELF", "TEAM", "DEPARTMENT"] {
                    let response =
                        execute_query(claims(required_permission, Some(scope)), &query).await;
                    assert_permission_denied_before_db(
                        &response,
                        &format!("{required_permission} permission requires ALL scope"),
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn request_lists_accept_matching_scoped_approval_authority_before_db_access() {
        for (query, permission, unrelated_permission, resource) in [
            (
                "{ expenseCategories { __typename } }",
                PERM_EXPENSE_APPROVE,
                PERM_TRAVEL_APPROVE,
                "expense",
            ),
            (
                "{ expenses { __typename } }",
                PERM_EXPENSE_APPROVE,
                PERM_TRAVEL_APPROVE,
                "expense",
            ),
            (
                "{ travelRequests { __typename } }",
                PERM_TRAVEL_APPROVE,
                PERM_EXPENSE_APPROVE,
                "travel",
            ),
        ] {
            let denied = execute_query(claims(unrelated_permission, Some("ALL")), query).await;
            assert_permission_denied_before_db(
                &denied,
                &format!("a scoped {resource} permission is required"),
            );

            let malformed = execute_query(claims(permission, None), query).await;
            assert_permission_denied_before_db(
                &malformed,
                &format!(
                    "assigned {resource} permissions require an explicit valid scope"
                ),
            );

            let accepted = execute_query(claims(permission, Some("TEAM")), query).await;
            assert!(
                accepted
                    .errors
                    .iter()
                    .all(|error| !error.message.contains("permission")),
                "matching action permission was rejected: {accepted:?}"
            );
        }
    }
}
