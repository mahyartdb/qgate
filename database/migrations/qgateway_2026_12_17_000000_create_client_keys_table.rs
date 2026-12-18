use laravel::db::Transaction;

/// The Client Keys table: hashed local Client keys required when the Owner
/// enables `home.require_key` on the Interface (DESIGN.md §4).
///
/// Only the SHA-256 hex digest (`key_hash`) and a short display `prefix` are
/// stored. The plaintext `qgc_...` key is shown once at creation and never
/// persisted.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("client_keys", |table| {
            table.id();
            table.string("name");
            table.string("prefix");
            table.string("key_hash").unique();
            table.timestamps();
        })
        .await
}
