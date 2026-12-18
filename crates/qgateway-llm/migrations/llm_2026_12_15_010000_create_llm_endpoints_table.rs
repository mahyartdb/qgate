use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("llm_endpoints", |table| {
            table.id();
            table.string("name").unique();
            table.text("base_url");
            table.enumeration("shape", ["openai", "anthropic"]);
            table.text("credential_sealed").nullable();
            table.string("credential_last4").length(16).nullable();
            table.boolean("owner_owned").default(true);
            table.string("client_namespace").nullable();
            table.string("exit_name").nullable();
            table.boolean("enabled").default(true);
            table.timestamps();
        })
        .await
}
