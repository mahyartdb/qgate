use laravel::prelude::*;
use serde_json::json;

/// How a Qgateway Host answers `GET /__qgateway`.
///
/// `qgateway status`, `qgateway stop` and a second `qgateway start` ask
/// this to tell Qgateway from any other program holding the port. The
/// marker header is what they look for. The framework's `/up` route runs
/// before any middleware and cannot carry it, so Qgateway answers a path
/// of its own.
///
/// It says only the Version, which `GET /api/version` already tells anyone.
pub const HOST_MARKER: &str = "x-qgateway-host";

pub async fn show() -> laravel::Result<laravel::http::Response> {
    Ok(Json(json!({
        "name": "qgateway",
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .with_header(HOST_MARKER, "1")
    .into_response())
}
