use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("llm_requests", |table| {
            table.id();
            table.string("key_prefix").length(16);
            table.string("model");
            table.string("endpoint");
            table.integer("status_code");
            table.string("outcome").length(32);
            table.big_integer("input_tokens").nullable();
            table.big_integer("output_tokens").nullable();
            table.big_integer("duration_ms");
            table.timestamp("created_at").use_current().index();
        })
        .await
}
