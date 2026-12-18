use laravel::db;
use laravel::http::{IntoResponse, Json, Next, Request, Response, StatusCode};

use crate::http::handlers::client_keys;

/// Setting key controlling whether local Clients must present a Client Key.
pub const REQUIRE_KEY_SETTING: &str = "home.require_key";

/// Enforce Client Key authentication on `/api/*` requests whenever the Owner
/// has enabled `home.require_key = "true"` in `settings`.
///
/// Read fresh from `settings` on every `/api/*` request so toggling the switch
/// applies immediately without restarting the Host (DESIGN.md §7).
///
/// When enabled:
/// - `/api/version` is always allowed so probes and status checks keep working.
/// - `/api/mail/ingest` is always allowed so Cloudflare Mail Workers
///   authenticate with `X-Qgateway-Mail-Secret` instead of a Client Key.
/// - Requests carrying an authenticated Owner `Session` are allowed (the
///   Console uses the same `/api/*` routes).
/// - Requests carrying a valid `X-Qgateway-Key` or
///   `Authorization: Bearer qgc_...` Client Key (verified in constant time
///   against `client_keys`) are allowed.
/// - All other `/api/*` requests receive `401` JSON
///   `{"error": "Client Key required"}`.
#[laravel::http::middleware]
pub async fn require_key_if_enabled(request: Request, next: Next) -> laravel::Result<Response> {
    let path = request.uri().path();
    if !path.starts_with("/api/") || matches!(path, "/api/version" | "/api/mail/ingest") {
        return Ok(next.run(request).await);
    }

    let key = REQUIRE_KEY_SETTING;
    let setting = db::query!("SELECT value FROM settings WHERE key = {key} LIMIT 1")
        .select_one()
        .await?;

    let enabled = setting
        .and_then(|row| row.try_get::<String>("value").ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));

    if !enabled {
        return Ok(next.run(request).await);
    }

    if request.extension::<laravel::session::Session>().is_some() && request.authenticated().await? {
        return Ok(next.run(request).await);
    }

    if let Some(candidate) = client_keys::extract_from_request(&request)
        && client_keys::verify_key(&candidate).await?
    {
        return Ok(next.run(request).await);
    }

    let mut response = Json(serde_json::json!({ "error": "Client Key required" })).into_response();
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    Ok(response)
}
