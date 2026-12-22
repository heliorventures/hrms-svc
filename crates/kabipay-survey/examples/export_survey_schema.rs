//! Export the actual survey schema without database or server startup.
#![allow(dead_code)]
use kabipay_survey::resolvers::{MutationRoot, QueryRoot};

fn main() {
    print!(
        "{}",
        async_graphql::Schema::build(QueryRoot, MutationRoot, async_graphql::EmptySubscription)
            .enable_federation()
            .finish()
            .sdl()
    );
}
