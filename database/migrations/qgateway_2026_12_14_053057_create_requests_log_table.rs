use laravel::db::Transaction;

/// The Owner's action log (DESIGN.md §10): one row per action, what the
/// Log page shows. No prompt, no answer, no body, no secret — the row
/// says what was done, never what was in it.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("requests_log", |table| {
            table.id();
            // `settings.update`, `login`, `logout`, and later a
            // Capability's Request name: the same word the surface used.
            table.string("action");
            // Which surface wrote the row: `interface`, `console` or
            // `command`.
            table.string("surface");
            table.timestamps();
        })
        .await
}
