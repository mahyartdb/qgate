use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("llm_failovers", |table| {
            table.id();
            table.foreign_id("key_id").nullable();
            table.integer("position");
            table.foreign_id("endpoint_id");
            table.string("model_id");
            table.string("level").nullable();
            table.timestamps();
            table.index(["key_id", "position"]);
        })
        .await
}
