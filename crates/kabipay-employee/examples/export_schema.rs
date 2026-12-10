use kabipay_employee::resolvers::{MutationRoot, QueryRoot};

fn main() {
    let schema =
        async_graphql::Schema::build(QueryRoot, MutationRoot, async_graphql::EmptySubscription)
            .enable_federation()
            .finish();
    print!("{}", schema.sdl());
}
