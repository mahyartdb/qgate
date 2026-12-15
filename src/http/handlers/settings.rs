use laravel::db;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

/// The body of a Settings save: one key and its value, as JSON.
#[laravel::input]
#[validate(anyone)]
pub struct SaveSetting {
    #[validate(required)]
    key: String,
    #[validate(required)]
    value: String,
}

/// The Settings page: every editable Setting and the form to change one.
///
/// The values are read from the table when the page is rendered, never
/// held: a service that captured a setting at first resolve would say
/// "saved" while still sending the old value (DESIGN.md §7).
pub async fn show() -> laravel::Result<Page> {
    let rows = db::query!("SELECT key, value FROM settings ORDER BY key")
        .select()
        .await?;

    let settings: Vec<_> = rows
        .iter()
        .map(|row| {
            json!({
                "key": row.try_get::<String>("key").unwrap_or_default(),
                "value": row.try_get::<String>("value").unwrap_or_default(),
            })
        })
        .collect();

    Ok(inertia::render("Settings", props! { settings => settings }))
}

/// Save one Setting, replacing any earlier value for its key. The row is
/// written straight through, so the next read — this page, or a service —
/// sees it at once. The action is logged by middleware, which is why
/// this handler cannot forget it (DESIGN.md §10).
pub async fn save(save: ValidRequest<SaveSetting>) -> laravel::Result<Redirect> {
    let (save, _) = save.into_parts();

    let key = save.key;
    let value = save.value;
    let now = laravel::now();

    db::query!(
        "INSERT INTO settings (key, value, created_at, updated_at) \
         VALUES ({key}, {value}, {now}, {now}) \
         ON CONFLICT (key) DO UPDATE SET value = {value}, updated_at = {now}"
    )
    .statement()
    .await?;

    Ok(Redirect::to("/settings"))
}
