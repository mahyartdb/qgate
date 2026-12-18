use laravel::db::Transaction;

/// The Host metadata table: internal Host key-value facts such as
/// `schema_version` used by C11 database version compatibility checks before
/// migrations or Host start (DESIGN.md §7).
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("host_meta", |table| {
            table.id();
            table.string("key").unique();
            table.text("value");
            table.timestamps();
        })
        .await
}
