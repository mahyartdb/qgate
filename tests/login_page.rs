//! The login page and who may see what.
//!
//! The harness keeps no cookie jar: a request carries cookies only when
//! it says which earlier response to take them from, with
//! `with_cookies_from`. So every "then" request here names its "if".
//! That is also how the test stays honest: nothing is remembered that
//! the response did not really set.

use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

use app::models::User;

const USERNAME: &str = "admin";
const PASSWORD: &str = "open sesame";

fn console_origin() -> String {
    let server = &laravel::config().server;
    format!("http://{}:{}", server.host, server.port)
}

fn login_body(password: &str) -> String {
    serde_json::json!({ "username": USERNAME, "password": password }).to_string()
}

async fn make_the_owner() {
    let password = laravel::hash::make(PASSWORD).await.unwrap();
    let name = USERNAME;
    let email = format!("{USERNAME}@qgateway.local");
    let now = laravel::now();
    db::query!(
        "INSERT INTO users (name, username, email, password, created_at, updated_at) \
         VALUES ({name}, {name}, {email}, {password}, {now}, {now})"
    )
    .statement()
    .await
    .unwrap();
}

/// Log in as the Owner, carrying the cookies the first page set, as a
/// browser would.
async fn log_in(app: &Application, cookies_from: &TestResponse) -> TestResponse {
    app.post("/login")
        .with_cookies_from(cookies_from)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(PASSWORD))
        .await
}

/// The login page is a page a guest can open.
#[laravel::test]
async fn a_guest_can_open_the_login_page(app: Application) {
    let response = app.get("/login").await;

    response.assert_ok();
    response.assert_inertia();
}

/// The home page is the Owner's: a guest asking for it is sent to the
/// login page, not shown it.
#[laravel::test]
async fn a_guest_asking_for_the_home_page_is_sent_to_login(app: Application) {
    app.get("/").await.assert_redirect_to("/login");
}

/// A login lands the Owner on the home page. Whether the page a guest
/// first asked for is remembered cannot be told apart yet: the home page
/// is the only protected page, so the remembered URL and the fallback
/// are the same. The test gains a second protected page when one exists.
#[laravel::test]
async fn login_lands_the_owner_on_the_home_page(app: Application) {
    make_the_owner().await;
    let sent_away = app.get("/").await;
    sent_away.assert_redirect_to("/login");

    log_in(&app, &sent_away)
        .await
        .assert_redirect_to("/")
        .assert_authenticated();
}

/// A logged-in Owner sees the home page.
#[laravel::test]
async fn a_logged_in_owner_sees_the_home_page(app: Application) {
    make_the_owner().await;
    let login_page = app.get("/login").await;
    let logged_in = log_in(&app, &login_page).await;

    let home = app.get("/").with_cookies_from(&logged_in).await;

    home.assert_ok().assert_inertia();
    let owner = User::query()
        .filter(laravel::db::col("username").eq(USERNAME))
        .first()
        .await
        .unwrap()
        .expect("the Owner was just made");
    home.assert_authenticated_as(&owner);
}

/// A logged-in Owner who opens the login page is sent on to the home
/// page: they have no business on a login form.
#[laravel::test]
async fn a_logged_in_owner_is_sent_away_from_the_login_page(app: Application) {
    make_the_owner().await;
    let login_page = app.get("/login").await;
    let logged_in = log_in(&app, &login_page).await;

    app.get("/login")
        .with_cookies_from(&logged_in)
        .await
        .assert_redirect_to("/");
}

/// Logging out ends the Session: the next request, carrying the cookies
/// the logout set, is a guest's.
#[laravel::test]
async fn logging_out_ends_the_session(app: Application) {
    make_the_owner().await;
    let login_page = app.get("/login").await;
    let logged_in = log_in(&app, &login_page).await;

    let logged_out = app
        .post("/logout")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await;

    logged_out.assert_redirect_to("/login").assert_guest();
    app.get("/")
        .with_cookies_from(&logged_out)
        .await
        .assert_redirect_to("/login");
}

/// A guest cannot log out: there is no Session to end.
#[laravel::test]
async fn a_guest_cannot_log_out(app: Application) {
    app.post("/logout")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await
        .assert_redirect_to("/login");
}

/// A wrong Password keeps the person on the login page, with the error
/// to show them, and gives no Session.
#[laravel::test]
async fn a_wrong_password_stays_on_the_login_page(app: Application) {
    make_the_owner().await;
    let login_page = app.get("/login").await;

    app.post("/login")
        .with_cookies_from(&login_page)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body("wrong"))
        .await
        .assert_redirect_back_with_errors(&["username"])
        .assert_guest();
}
