//! The lock: a Host that has not been given the Owner's Password in this
//! process serves the login page and nothing of the Owner's.
//!
//! The harness keeps no cookie jar, so every "then" request names the
//! response it takes its cookies from, with `with_cookies_from`.
//!
//! What "this process" means is the whole point. A Session says who the
//! person is. It does not say the vault may open: the unwrapped data key
//! lives only in the memory of the Host that unwrapped it, and that Host
//! is gone when the process ends. So a Session that outlives the process
//! that issued it is worth nothing until the Password is given again.

mod common;

use common::owner::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

/// A login page, for the session and the token the login needs.
async fn get_login_page(app: &Application) -> TestResponse {
    app.get("/login").await
}

async fn log_in(app: &Application, cookies_from: &TestResponse, password: &str) -> TestResponse {
    app.post("/login")
        .with_cookies_from(cookies_from)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(password))
        .await
}
#[laravel::test]
async fn the_vault_starts_locked(_app: Application) {
    assert!(!app::vault::is_open().await, "nothing has been given the Password");
}

/// A locked Host serves its login page to a guest.
#[laravel::test]
async fn a_locked_host_serves_the_login_page(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;

    let response = get_login_page(&app).await;

    response.assert_ok();
    assert!(!app::vault::is_open().await, "and opening the page opens nothing");
}

/// Logging in with the right Password opens the vault, and the Owner's
/// page is served.
#[laravel::test]
async fn logging_in_with_the_right_password_opens_the_vault(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let login_page = get_login_page(&app).await;

    // A login regenerates the Session, so the cookies that name the
    // Owner are the login response's, not the page's.
    let logged_in = log_in(&app, &login_page, PASSWORD).await;
    logged_in.assert_authenticated();

    assert!(app::vault::is_open().await, "the Password unwrapped the data key");
    app.get("/").with_cookies_from(&logged_in).await.assert_ok();
}

/// Logging in with a wrong Password leaves the vault locked.
#[laravel::test]
async fn a_wrong_password_leaves_the_vault_locked(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let login_page = get_login_page(&app).await;

    log_in(&app, &login_page, "not the password").await.assert_guest();

    assert!(!app::vault::is_open().await, "a wrong Password opens nothing");
}

/// The rule a restart depends on: a real Session, one a request is
/// already logged in with, does not open the Owner's pages once the
/// vault is locked again.
///
/// A restart does two things and this test does the same two: it drops
/// the data key from memory, and it leaves every Session row as it was.
/// So the Owner is still logged in by the framework's account, and that
/// is not enough.
#[laravel::test]
async fn a_session_outliving_the_process_that_opened_the_vault_is_not_enough(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let login_page = get_login_page(&app).await;

    // A real login, which opens the vault.
    let logged_in = log_in(&app, &login_page, PASSWORD).await;
    logged_in.assert_authenticated();
    assert!(app::vault::is_open().await);

    // The restart: the key is gone, the Session is not.
    app::testing::restart_the_host().await;
    assert!(!app::vault::is_open().await);

    let response = app.get("/").with_cookies_from(&logged_in).await;

    response.assert_redirect_to("/login");
}

/// After the restart, the same Session and the Password again open the
/// vault: a person is asked once, not locked out.
#[laravel::test]
async fn the_password_opens_the_vault_again_after_a_restart(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let login_page = get_login_page(&app).await;
    log_in(&app, &login_page, PASSWORD).await.assert_authenticated();

    app::testing::restart_the_host().await;
    let login_page = app.get("/login").with_cookies_from(&login_page).await;
    log_in(&app, &login_page, PASSWORD).await.assert_authenticated();

    assert!(app::vault::is_open().await, "the Password unwrapped it once more");
}

/// Static files are not pages: the login page's script is served while
/// the vault is locked, or the person could never type the Password.
///
/// The script's name carries a hash, so the test reads it from the built
/// manifest, as the page does, instead of guessing a name that may 404.
#[laravel::test]
async fn a_locked_host_serves_the_login_page_s_script(app: Application) {
    assert!(!app::vault::is_open().await);

    let manifest = std::fs::read_to_string("public/build/manifest.json").expect("the frontend was built");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    let script = manifest["resources/js/app.ts"]["file"]
        .as_str()
        .expect("the entry is in the manifest");

    let response = app.get(format!("/build/{script}")).await;

    response.assert_ok();
}
