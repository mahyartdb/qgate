use laravel::db::Transaction;

/// The Proxy Subscriptions table (GLOSSARY.md): remote lists that Proxies
/// fetches and turns into Proxies.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("proxy_subscriptions", |table| {
            table.id();
            table.string("name").unique();
            table.text("url");
            table.boolean("enabled").default(true);
            table.big_integer("node_count").default(0);
            table.string("last_refreshed_at").nullable();
            table.timestamps();
        })
        .await
}
