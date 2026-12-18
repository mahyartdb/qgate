use laravel::db::Transaction;

/// The Proxy Checks table (GLOSSARY.md): one probe of a Proxy, with a time
/// and an outcome. Never stores a prompt, an answer, or a secret.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("proxy_checks", |table| {
            table.id();
            table.string("proxy_name");
            table.boolean("ok");
            table.string("exit_ip").nullable();
            table.big_integer("latency_ms");
            table.text("error").nullable();
            table.string("checked_at");
            table.index(["proxy_name", "checked_at"]);
        })
        .await
}
