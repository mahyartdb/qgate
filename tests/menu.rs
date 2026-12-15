//! The Menu: shared props every page carries, and the home page that
//! shows them.
//!
//! The Menu is built from shared props (DESIGN.md §2), so the test is
//! about what `share` puts on every page: who is logged in, and that a
//! guest gets no user at all.
//!
//! The harness keeps no cookie jar: a request carries cookies only when
//! it says which earlier response to take them from.

mod common;

use common::owner::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

use app::models::User;

/// Log in for real, which opens the vault and issues a Session that
/// names the Owner.
async fn a_logged_in_owner(app: &Application) -> (User, TestResponse) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let login_page = app.get("/login").await;
    let logged_in = app
        .post("/login")
        .with_cookies_from(&login_page)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(PASSWORD))
        .await;
    logged_in.assert_authenticated();

    let owner = User::query()
        .filter(laravel::db::col("username").eq(USERNAME))
        .first()
        .await
        .unwrap()
        .expect("the Owner was just made");
    (owner, logged_in)
}

/// The home page names the Owner who is logged in, so the Menu can show
/// them.
#[laravel::test]
async fn the_home_page_shows_the_logged_in_owner(app: Application) {
    let (owner, logged_in) = a_logged_in_owner(&app).await;

    let page = app.get("/").with_cookies_from(&logged_in).await;

    page.assert_ok().assert_inertia();
    page.assert_see(USERNAME);
    page.assert_authenticated_as(&owner);
}

/// A guest's page carries no user prop: the Menu shows a login link
/// instead of a name. The page body must not claim a user exists.
#[laravel::test]
async fn a_guest_s_page_carries_no_user(app: Application) {
    let page = app.get("/login").await;

    page.assert_ok();
    assert!(
        !page.text().contains("\"user\":{"),
        "the shared props must not hold a user for a guest: {}",
        page.text()
    );
}
