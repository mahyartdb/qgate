//! The registry (C1) and the parity (C2): one Request, three surfaces.
//!
//! C1: `identity/generate` appears exactly once as an Interface route
//! and once as a Command, with the same input — here, no input at all.
//! C2: the same Request through the Interface and the Console gives the
//! same Result shape; the Command is the same HTTP path, so its shape
//! is the Interface's by construction (DESIGN.md §3).
//!
//! The harness keeps no cookie jar: a request carries cookies only when
//! it says which earlier response to take them from.

mod common;

use common::owner::*;
use laravel::testing::prelude::*;
use serde_json::Value;

/// Unlock the vault for tests that exercise the stateless Interface
/// surface without going through the browser login form (in production the
/// Owner logs in once after `start` to unlock the Host; DESIGN.md §7).
async fn unlock_the_host() {
    make_the_owner_with_a_vault(PASSWORD).await;
    let vault: laravel::container::Inject<app::vault::Vault> =
        laravel::resolve().await.expect("the Vault service is registered");
    assert!(vault.unlock(PASSWORD.to_owned()).await.unwrap());
}

/// The four fields every surface's Result carries, whatever its values.
fn shape_of(body: &Value) -> Vec<String> {
    let mut keys: Vec<String> = body
        .as_object()
        .expect("the Result is a JSON object")
        .keys()
        .map(|key| key.to_owned())
        .collect();
    keys.sort();
    keys
}

/// C1: the registry lists identity/generate once as a route and once as
/// a Command. The registry is `src/capabilities.rs`; the boot check
/// asserts the Command's path is in `route:list`, and this test asserts
/// the Interface answers the Request the registry names.
#[laravel::test]
async fn the_registry_s_request_answers_on_the_interface(app: Application) {
    unlock_the_host().await;
    let reply = app
        .post("/api/identity/generate")
        .header("Content-Type", "application/json")
        .body("{}")
        .await;

    reply.assert_ok();
    let body = reply.json();
    let keys = shape_of(&body);
    assert_eq!(
        keys,
        vec![
            "first_name".to_owned(),
            "last_name".to_owned(),
            "password".to_owned(),
            "username".to_owned(),
        ],
        "the Interface's Result carries the four fields of a Generated Identity"
    );
}

/// C2, Interface side: a Client with no session gets the same shape once
/// the Host is unlocked.
#[laravel::test]
async fn the_interface_answers_a_client_with_no_session(app: Application) {
    unlock_the_host().await;
    let reply = app
        .post("/api/identity/generate")
        .header("Content-Type", "application/json")
        .body("{}")
        .await;

    reply.assert_ok();
    let body = reply.json();
    assert!(
        body["username"].is_string() && body["password"].is_string(),
        "the Client's Result is a Generated Identity: {body}"
    );
}

/// C2, Console side: the Owner's session gets the same shape from the
/// same handler.
#[laravel::test]
async fn the_console_answers_with_the_same_shape(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let page = app.get("/login").await;
    let logged_in = app
        .post("/login")
        .with_cookies_from(&page)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(PASSWORD))
        .await;
    logged_in.assert_authenticated();

    let reply = app
        .post("/api/identity/generate")
        .with_cookies_from(&logged_in)
        .from("/identity")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await;

    reply.assert_ok();
    let body = reply.json();
    let keys = shape_of(&body);
    assert_eq!(
        keys,
        vec![
            "first_name".to_owned(),
            "last_name".to_owned(),
            "password".to_owned(),
            "username".to_owned(),
        ],
        "the Console's Result has the Interface's shape"
    );
}

/// The write is logged as the Request's name, from whichever surface
/// sent it (DESIGN.md §10): the Log carries `identity.generate`.
#[laravel::test]
async fn the_request_writes_its_log_row(app: Application) {
    unlock_the_host().await;
    let reply = app
        .post("/api/identity/generate")
        .header("Content-Type", "application/json")
        .body("{}")
        .await;
    reply.assert_ok();

    let rows: i64 =
        laravel::db::query!("SELECT COUNT(*) AS count FROM requests_log WHERE action = 'identity.generate'")
            .scalar()
            .await
            .unwrap()
            .unwrap_or(0);
    assert_eq!(rows, 1, "one row, named for the Request");
}

/// The Identity page is served to a logged-in Owner and names the
/// Capability the registry declares.
#[laravel::test]
async fn the_identity_page_is_served_to_the_owner(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let page = app.get("/login").await;
    let logged_in = app
        .post("/login")
        .with_cookies_from(&page)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(PASSWORD))
        .await;
    logged_in.assert_authenticated();

    let reply = app.get("/identity").with_cookies_from(&logged_in).await;
    reply.assert_ok().assert_inertia();
}

/// A guest asking for the Identity page is sent to the login page,
/// like every other Owner page.
#[laravel::test]
async fn a_guest_asking_for_the_identity_page_is_sent_to_login(app: Application) {
    app.get("/identity").await.assert_redirect_to("/login");
}
