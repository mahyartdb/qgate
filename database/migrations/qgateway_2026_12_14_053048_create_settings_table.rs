use laravel::db::Transaction;

/// The Settings table (DESIGN.md §7): every editable Setting, read fresh
/// on each use. `.env` is never rewritten by the Settings page, so a
/// Setting that cannot apply live still lives here, and says so on the
/// page.
///
/// The key is unique: one value per Setting, replaced when saved again.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("settings", |table| {
            table.id();
            table.string("key").unique();
            table.text("value");
            table.timestamps();
        })
        .await
}
