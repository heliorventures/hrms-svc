//! Export the actual grievance schema without database or server startup.
#![allow(dead_code)]
#[path = "../src/entities/mod.rs"]
mod entities;
#[path = "../src/resolvers/mod.rs"]
mod resolvers;
#[path = "../src/services/mod.rs"]
mod services;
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
