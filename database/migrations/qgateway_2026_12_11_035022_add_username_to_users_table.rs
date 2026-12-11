use laravel::db::Transaction;

/// The Owner logs in as `admin`. The framework signs users in by email
/// unless a column is marked `#[auth(username)]` on the model.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("users", |table| {
            table.string("username").unique();
        })
        .await
}
