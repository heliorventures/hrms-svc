pub mod query;
pub mod types;

pub mod mutation;

#[derive(async_graphql::MergedObject, Default)]
pub struct QueryRoot(query::QueryRoot, crate::training::api::TrainingQueryRoot);
#[derive(async_graphql::MergedObject, Default)]
pub struct MutationRoot(
    mutation::MutationRoot,
    crate::training::api::TrainingMutationRoot,
);
