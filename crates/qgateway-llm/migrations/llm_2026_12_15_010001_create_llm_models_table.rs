use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("llm_models", |table| {
            table.id();
            table.foreign_id("endpoint_id");
            table.foreign(["endpoint_id"]).references("llm_endpoints", ["id"]).cascade_on_delete();
            table.string("model_id");
            table.text("levels_json").default("[]");
            table.boolean("enabled").default(true);
            table.timestamps();
            table.unique(["endpoint_id", "model_id"]);
        })
        .await
}
