//! Export the leave contract without connecting to a database.
use kabipay_leave::resolvers;

fn main() {
    println!(
        "{}",
        async_graphql::Schema::build(
            resolvers::QueryRoot,
            resolvers::MutationRoot,
            async_graphql::EmptySubscription
        )
        .finish()
        .sdl()
    );
}
