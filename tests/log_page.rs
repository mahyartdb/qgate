//! The Log page: the Owner's actions from the `requests_log` table
//! (DESIGN.md §10). No prompt, no answer, no body, no secret in a row —
//! the page shows what was done, never what was in it.
//!
//! The harness keeps no cookie jar: a request carries cookies only when
//! it says which earlier response to take them from.

mod common;

use common::owner::*;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

/// The Owner, logged in, so the Log page answers.
async fn a_logged_in_owner(app: &Application) -> TestResponse {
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
    logged_in
}

/// A write made through a logged-in session is a Console action, and
/// the Log page shows it.
#[laravel::test]
async fn the_log_page_shows_a_console_write(app: Application) {
    let logged_in = a_logged_in_owner(&app).await;

    app.post("/api/settings")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{ "key": "shown", "value": "v" }"#)
        .await
        .assert_redirect_to("/settings");

    let page = app.get("/log").with_cookies_from(&logged_in).await;
    page.assert_ok().assert_inertia();
    page.assert_see("settings.update");
}

/// A write refused by the Guard is not an action: it never happened,
/// so there is no row and the page does not name it.
#[laravel::test]
async fn a_refused_write_makes_no_row(app: Application) {
    let logged_in = a_logged_in_owner(&app).await;

    // A foreign origin: the Guard refuses it before the handler runs.
    app.post("/api/settings")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", "https://evil.example")
        .header("Content-Type", "application/json")
        .body(r#"{ "key": "refused", "value": "v" }"#)
        .await
        .assert_client_error();

    let rows: i64 = db::query!("SELECT COUNT(*) AS count FROM requests_log WHERE action = 'settings.update'")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(rows, 0, "a refused write left no row");

    let page = app.get("/log").with_cookies_from(&logged_in).await;
    page.assert_ok();
    page.assert_dont_see("refused");
}

/// A guest asking for the Log is sent to the login page, like every
/// other Owner page.
#[laravel::test]
async fn a_guest_asking_for_the_log_is_sent_to_login(app: Application) {
    app.get("/log").await.assert_redirect_to("/login");
}
