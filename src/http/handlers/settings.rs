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

/// The Settings page: every editable Setting, the local-Key switch,
/// retention days, and stored Client Key prefixes.
///
/// Values are read fresh from SQLite on every render, never captured in
/// a long-lived service (DESIGN.md §7).
pub async fn show() -> laravel::Result<Page> {
    let rows = db::query!("SELECT key, value FROM settings ORDER BY key")
        .select()
        .await?;

    let mut require_key = false;
    let mut retention_days: Option<i64> = None;

    let settings: Vec<_> = rows
        .iter()
        .map(|row| {
            let key = row.try_get::<String>("key").unwrap_or_default();
            let value = row.try_get::<String>("value").unwrap_or_default();
            if key == "home.require_key" {
                require_key = value.trim().eq_ignore_ascii_case("true");
            } else if key == "home.retention_days"
                && let Ok(parsed) = value.trim().parse::<i64>()
            {
                retention_days = Some(parsed);
            }
            json!({ "key": key, "value": value })
        })
        .collect();

    let client_keys: Vec<_> = db::query!("SELECT id, name, prefix FROM client_keys ORDER BY id DESC")
        .select()
        .await?
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<i64>("id").unwrap_or_default(),
                "name": row.try_get::<String>("name").unwrap_or_default(),
                "prefix": row.try_get::<String>("prefix").unwrap_or_default(),
            })
        })
        .collect();

    Ok(inertia::render(
        "Settings",
        props! {
            settings => settings,
            require_key => require_key,
            retention_days => retention_days,
            client_keys => client_keys,
        },
    ))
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
