use laravel::db::Transaction;

/// The Proxies table (DESIGN.md §6 and §10): one row per imported Proxy.
///
/// `config_sealed` holds the sealed Proxy configuration (or vault reference
/// when sealed through the application's `SecretStore`). No credential or
/// private key is ever stored in plaintext here.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("proxies", |table| {
            table.id();
            table.string("name").unique();
            table.string("kind");
            table.boolean("enabled").default(true);
            table.boolean("ready").default(false);
            table.integer("listen_port").unique();
            table.string("region").nullable();
            table.text("config_sealed");
            table.text("upstream_chain_json").nullable();
            table.boolean("last_check_ok").nullable();
            table.big_integer("last_check_ms").nullable();
            table.text("last_error").nullable();
            table.timestamps();
        })
        .await
}
