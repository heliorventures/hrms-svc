use super::{assignment, dto::*, inputs::*, programme, progress, read};
use async_graphql::{Context, Object, Result};
use kabipay_common::{
    entitlements::Entitlements,
    subgraph::{require_client_claims, require_tenant_id, tenant_db},
    KabiPayError,
};
use sea_orm::DatabaseConnection;
use uuid::Uuid;

async fn request<'a>(
    ctx: &Context<'a>,
) -> Result<(DatabaseConnection, Uuid, Uuid, &'a Entitlements)> {
    let tenant = require_tenant_id(ctx)?;
    let actor = require_client_claims(ctx)?.sub;
    let entitlements = ctx.data_opt::<Entitlements>().ok_or_else(|| {
        KabiPayError::Forbidden("current tenant module entitlements required".into()).into_graphql()
    })?;
    entitlements
        .require_tenant(tenant)
        .map_err(KabiPayError::into_graphql)?;
    if !entitlements.allows("EMPLOYEE") {
        return Err(KabiPayError::ModuleNotSubscribed("EMPLOYEE".into()).into_graphql());
    }
    Ok((tenant_db(ctx, tenant).await?, tenant, actor, entitlements))
}
#[derive(Default)]
pub struct TrainingQueryRoot;
#[Object]
impl TrainingQueryRoot {
    async fn training_people(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = "")] search: String,
        #[graphql(default = 0)] offset: i32,
        #[graphql(default = false)] facilitators: bool,
    ) -> Result<Vec<TrainingPersonDto>> {
        let (db, tenant, actor, _) = request(ctx).await?;
        read::people(&db, tenant, actor, &search, offset, facilitators)
            .await
            .map_err(KabiPayError::into_graphql)
    }
    async fn training_content_tasks(&self, ctx: &Context<'_>) -> Result<Vec<TrainingTaskDto>> {
        let (db, tenant, actor, ent) = request(ctx).await?;
        read::tasks(&db, tenant, actor, &|module| ent.allows(module))
            .await
            .map_err(KabiPayError::into_graphql)
    }
    async fn training_programmes(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 20)] limit: i32,
        #[graphql(default = 0)] offset: i32,
    ) -> Result<Vec<TrainingProgrammeDto>> {
        let (db, tenant, actor, ent) = request(ctx).await?;
        read::programmes(&db, tenant, actor, limit, offset, &|module| {
            ent.allows(module)
        })
        .await
        .map_err(KabiPayError::into_graphql)
    }
    async fn my_training_assignments(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 20)] limit: i32,
        #[graphql(default = 0)] offset: i32,
    ) -> Result<Vec<TrainingAssignmentDto>> {
        let (db, tenant, actor, ent) = request(ctx).await?;
        read::assignments(
            &db,
            tenant,
            actor,
            true,
            limit,
            offset,
            ent.business_date(),
            &|module| ent.allows(module),
        )
        .await
        .map_err(KabiPayError::into_graphql)
    }
    async fn training_assignments(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 20)] limit: i32,
        #[graphql(default = 0)] offset: i32,
    ) -> Result<Vec<TrainingAssignmentDto>> {
        let (db, tenant, actor, ent) = request(ctx).await?;
        read::assignments(
            &db,
            tenant,
            actor,
            false,
            limit,
            offset,
            ent.business_date(),
            &|module| ent.allows(module),
        )
        .await
        .map_err(KabiPayError::into_graphql)
    }
}
#[derive(Default)]
pub struct TrainingMutationRoot;
#[Object]
impl TrainingMutationRoot {
    async fn publish_training_programme(
        &self,
        ctx: &Context<'_>,
        input: PublishTrainingProgrammeInput,
    ) -> Result<TrainingCommandResult> {
        let (db, tenant, actor, _) = request(ctx).await?;
        programme::publish(&db, tenant, actor, input)
            .await
            .map(Into::into)
            .map_err(KabiPayError::into_graphql)
    }
    async fn assign_training_programme(
        &self,
        ctx: &Context<'_>,
        input: AssignTrainingProgrammeInput,
    ) -> Result<TrainingCommandResult> {
        let (db, tenant, actor, _) = request(ctx).await?;
        assignment::assign(&db, tenant, actor, input)
            .await
            .map(Into::into)
            .map_err(KabiPayError::into_graphql)
    }
    async fn arrange_training_assignment(
        &self,
        ctx: &Context<'_>,
        input: ArrangeTrainingAssignmentInput,
    ) -> Result<TrainingCommandResult> {
        let (db, tenant, actor, _) = request(ctx).await?;
        assignment::arrange(&db, tenant, actor, input)
            .await
            .map(Into::into)
            .map_err(KabiPayError::into_graphql)
    }
    async fn cancel_training_assignment(
        &self,
        ctx: &Context<'_>,
        input: CancelTrainingAssignmentInput,
    ) -> Result<TrainingCommandResult> {
        let (db, tenant, actor, _) = request(ctx).await?;
        assignment::cancel(&db, tenant, actor, input)
            .await
            .map(Into::into)
            .map_err(KabiPayError::into_graphql)
    }
    async fn acknowledge_training_step(
        &self,
        ctx: &Context<'_>,
        input: CompleteTrainingStepInput,
    ) -> Result<TrainingCommandResult> {
        let (db, tenant, actor, ent) = request(ctx).await?;
        progress::complete(&db, tenant, actor, input, false, &|module| {
            ent.allows(module)
        })
        .await
        .map(Into::into)
        .map_err(KabiPayError::into_graphql)
    }
    async fn verify_training_step(
        &self,
        ctx: &Context<'_>,
        input: CompleteTrainingStepInput,
    ) -> Result<TrainingCommandResult> {
        let (db, tenant, actor, ent) = request(ctx).await?;
        progress::complete(&db, tenant, actor, input, true, &|module| {
            ent.allows(module)
        })
        .await
        .map(Into::into)
        .map_err(KabiPayError::into_graphql)
    }
}
