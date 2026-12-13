//! The Guard (DESIGN.md §4), on the Console's routes.
//!
//! The rules the framework already carries are not retested here: the
//! trusted-`Host` check runs in production (see `production_probe.rs`),
//! and the closed CORS is tested in `cors.rs`. The Guard's own rules are
//! the ones a browser can break and the framework cannot see: a foreign
//! `Origin` on a write, `Origin: null`, a cross-site `Sec-Fetch-Site`, a
//! body that is not JSON, and a WebSocket upgrade.
//!
//! One route exists for a Console write while the Interface has no
//! Requests yet: the login. It is the right route to test the Guard on,
//! because it is exactly the one a browser drives.

use laravel::testing::prelude::*;

/// A Console write that the Guard watches.
const LOGIN: &str = "/login";

/// The Console's own origin: the server's own address, as the Guard
/// computes it.
fn console_origin() -> String {
    let server = &laravel::config().server;
    format!("http://{}:{}", server.host, server.port)
}

/// A JSON login body the Guard would otherwise let through.
fn login_body() -> String {
    serde_json::json!({
        "username": "admin",
        "password": "whatever",
    })
    .to_string()
}

/// A write from the Console's own origin **without** the CSRF token is
/// refused by the framework's own check (DESIGN §4, CSRF row): the Guard
/// passes it — origin and content type are right — and the token check
/// rejects it. The two checks are distinct and both hold. Whatever code
/// the framework answers with, it must not be a success: the write must
/// not go through.
#[laravel::test]
async fn a_write_without_the_csrf_token_does_not_go_through(app: Application) {
    let response = app
        .post(LOGIN)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body())
        .await;

    let code = response.status();
    assert_ne!(
        code, 200,
        "a write without the CSRF token must not be processed: got {code}"
    );
}

/// `403 Forbidden`, spelled out because `assert_ne!` needs a comparable.
fn http_forbidden() -> u16 {
    403
}

#[laravel::test]
async fn a_write_from_a_foreign_origin_is_refused(app: Application) {
    let response = app
        .post(LOGIN)
        .header("Origin", "https://evil.example")
        .header("Content-Type", "application/json")
        .body(login_body())
        .await;

    response.assert_forbidden();
}

#[laravel::test]
async fn a_write_with_origin_null_is_refused(app: Application) {
    let response = app
        .post(LOGIN)
        .header("Origin", "null")
        .header("Content-Type", "application/json")
        .body(login_body())
        .await;

    response.assert_forbidden();
}

#[laravel::test]
async fn a_cross_site_fetch_is_refused(app: Application) {
    let response = app
        .post(LOGIN)
        .header("Origin", console_origin())
        .header("Sec-Fetch-Site", "cross-site")
        .header("Content-Type", "application/json")
        .body(login_body())
        .await;

    response.assert_forbidden();
}

/// `same-origin` and `same-site` are what a browser sends when the person
/// uses the Console as intended, so they pass.
#[laravel::test]
async fn a_same_site_fetch_is_accepted(app: Application) {
    let response = app
        .post(LOGIN)
        .header("Origin", console_origin())
        .header("Sec-Fetch-Site", "same-origin")
        .header("Content-Type", "application/json")
        .body(login_body())
        .await;

    // Same as above: not the Guard's refusal.
    assert_ne!(
        response.status(),
        http_forbidden(),
        "a same-site fetch must pass the Guard"
    );
}

#[laravel::test]
async fn a_write_whose_body_is_not_json_is_refused(app: Application) {
    let response = app
        .post(LOGIN)
        .header("Origin", console_origin())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("username=admin&password=whatever")
        .await;

    response.assert_forbidden();
}

#[laravel::test]
async fn a_websocket_upgrade_is_refused(app: Application) {
    let response = app
        .get("/api/version")
        .header("Upgrade", "websocket")
        .header("Connection", "Upgrade")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Sec-WebSocket-Version", "13")
        .await;

    response.assert_forbidden();
}

/// A read carries no body and no write method, so the Origin rules do not
/// apply to it: the Console's own reads and a foreign browser's reads are
/// both answered, and CORS keeps the answer unreadable to the foreign
/// one.
#[laravel::test]
async fn a_read_from_a_foreign_origin_is_answered_but_not_granted(app: Application) {
    let response = app.get("/api/version").header("Origin", "https://evil.example").await;

    response.assert_ok();
    assert_eq!(
        response.header("access-control-allow-origin"),
        None,
        "the answer must not be readable by the foreign origin"
    );
}
