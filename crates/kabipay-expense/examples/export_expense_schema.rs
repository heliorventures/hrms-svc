//! Export the actual expense/travel contract without database access.
use kabipay_expense::resolvers::{MutationRoot, QueryRoot};

fn main() {
    print!(
        "{}",
        async_graphql::Schema::build(QueryRoot, MutationRoot, async_graphql::EmptySubscription)
            .finish()
            .sdl()
    );
}
