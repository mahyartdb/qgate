use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("llm_keys", |table| {
            table.id();
            table.string("name");
            table.string("prefix").length(16);
            table.string("key_hash").length(64).unique();
            table.text("allowed_models_json").nullable();
            table.timestamp("expires_at").nullable();
            table.boolean("disabled").default(false);
            table.timestamps();
        })
        .await
}
