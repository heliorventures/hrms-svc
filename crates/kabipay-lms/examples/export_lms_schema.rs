//! Export the actual lms schema without database or server startup.
#![allow(dead_code)]
use kabipay_lms::resolvers::{MutationRoot, QueryRoot};

fn main() {
    print!(
        "{}",
        async_graphql::Schema::build(
            QueryRoot::default(),
            MutationRoot::default(),
            async_graphql::EmptySubscription
        )
        .enable_federation()
        .finish()
        .sdl()
    );
}
