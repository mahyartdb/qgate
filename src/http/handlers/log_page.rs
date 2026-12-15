use laravel::db;
use laravel::inertia::{self, Page, props};
use serde_json::json;

/// The Log page: the Owner's actions, newest first (DESIGN.md §10).
///
/// The rows say what was done and from which surface. They never carry
/// a prompt, an answer, a body, or a secret, so the page has nothing to
/// hide and shows everything it holds.
pub async fn show() -> laravel::Result<Page> {
    let rows = db::query!("SELECT action, surface, created_at FROM requests_log ORDER BY id DESC LIMIT 200")
        .select()
        .await?;

    let actions: Vec<_> = rows
        .iter()
        .map(|row| {
            json!({
                "action": row.try_get::<String>("action").unwrap_or_default(),
                "surface": row.try_get::<String>("surface").unwrap_or_default(),
                "at": row
                    .try_get::<String>("created_at")
                    .unwrap_or_default(),
            })
        })
        .collect();

    Ok(inertia::render("Log", props! { actions => actions }))
}
