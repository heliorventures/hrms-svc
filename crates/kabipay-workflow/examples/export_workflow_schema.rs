//! Export the actual workflow schema without database or server startup.
#![allow(dead_code)]
#[path = "../src/resolvers/mod.rs"]
mod resolvers;
use kabipay_workflow::services;
use resolvers::{MutationRoot, QueryRoot};

fn main() {
    print!(
        "{}",
        async_graphql::Schema::build(QueryRoot, MutationRoot, async_graphql::EmptySubscription)
            .enable_federation()
            .finish()
            .sdl()
    );
}
