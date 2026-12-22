//! Export the actual tax schema without database or server startup.
#![allow(dead_code)]
use kabipay_tax::resolvers::{MutationRoot, QueryRoot};

fn main() {
    print!(
        "{}",
        async_graphql::Schema::build(QueryRoot, MutationRoot, async_graphql::EmptySubscription)
            .enable_federation()
            .finish()
            .sdl()
    );
}
