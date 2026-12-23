//! Settings: every editable Setting lives in the `settings` table, read
//! fresh on each use (DESIGN.md §7). `.env` is never rewritten by the
//! Settings page.
//!
//! The harness keeps no cookie jar: a request carries cookies only when
//! it says which earlier response to take them from.

mod common;

use common::owner::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

/// The Owner, logged in, so the Settings page answers.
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

/// The Settings page is served to a logged-in Owner.
#[laravel::test]
async fn the_settings_page_is_served_to_the_owner(app: Application) {
    let logged_in = a_logged_in_owner(&app).await;

    let page = app.get("/settings").with_cookies_from(&logged_in).await;

    page.assert_ok().assert_inertia();
}

/// A guest asking for Settings is sent to the login page, like every
/// other Owner page.
#[laravel::test]
async fn a_guest_asking_for_settings_is_sent_to_login(app: Application) {
    app.get("/settings").await.assert_redirect_to("/login");
}

/// A Setting written by the page is read back by a fresh read: the Host
/// reads the table per use, not once at boot.
#[laravel::test]
async fn a_setting_written_by_the_page_is_read_back_fresh(app: Application) {
    let logged_in = a_logged_in_owner(&app).await;

    let saved = app
        .post("/api/settings")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{ "key": "the setting", "value": "the value" }"#)
        .await;
    saved.assert_redirect_to("/settings");

    // A fresh read through a different request sees it.
    let page = app.get("/settings").with_cookies_from(&saved).await;
    page.assert_see("the value");
}

/// `.env` is never rewritten by the Settings page (DESIGN.md §7): the
/// boot file keeps only boot settings, whatever the page saves.
#[laravel::test]
async fn saving_a_setting_does_not_touch_the_env_file(app: Application) {
    let logged_in = a_logged_in_owner(&app).await;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let env = root.join(".env");
    let env_testing = root.join(".env.testing");
    let env_before = std::fs::read(&env).ok();
    let env_testing_before = std::fs::read(&env_testing).ok();
    assert!(
        env_before.is_some() || env_testing_before.is_some(),
        "the harness reads .env or .env.testing; one must exist"
    );

    app.post("/api/settings")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{ "key": "any key", "value": "any value" }"#)
        .await;

    assert_eq!(
        std::fs::read(&env).ok(),
        env_before,
        "the boot .env is untouched by the Settings page"
    );
    assert_eq!(
        std::fs::read(&env_testing).ok(),
        env_testing_before,
        "the boot .env.testing is untouched by the Settings page"
    );
}

/// A save is logged as an Owner action: the Log is how a person sees
/// what changed (DESIGN.md §10).
#[laravel::test]
async fn saving_a_setting_writes_a_log_row(app: Application) {
    let logged_in = a_logged_in_owner(&app).await;

    app.post("/api/settings")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{ "key": "logged setting", "value": "v" }"#)
        .await
        .assert_redirect_to("/settings");

    let rows: i64 = laravel::db::query!("SELECT COUNT(*) AS count FROM requests_log WHERE action = 'settings.update'")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert!(rows >= 1, "the save is in the requests_log");
}

/// A guest cannot write a Setting: the write is the Owner's alone.
#[laravel::test]
async fn a_guest_cannot_write_a_setting(app: Application) {
    app.post("/api/settings")
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{ "key": "k", "value": "v" }"#)
        .await
        .assert_guest();
}
