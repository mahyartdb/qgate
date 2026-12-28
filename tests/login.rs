//! The login's own behaviour: what a right Password and a wrong one do,
//! and what repeated failures cost.
//!
//! The login is two checks in one: the Password against its hash, and
//! then the same Password against the sealed data key. These tests show
//! each half refusing on its own, and both looking the same from outside.
//!
//! The harness keeps no cookie jar: a request carries cookies only when
//! it says which earlier response to take them from.

mod common;

use common::owner::*;
use laravel::testing::prelude::*;

use app::models::User;

/// A login page, for the session and the token the login needs.
async fn login_page(app: &Application) -> laravel::testing::TestResponse {
    app.get("/login").await
}

async fn log_in(
    app: &Application,
    from: &laravel::testing::TestResponse,
    password: &str,
) -> laravel::testing::TestResponse {
    app.post("/login")
        .from("/login")
        .with_cookies_from(from)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(password))
        .await
}

/// Right Password: the Owner is logged in, and the vault is open.
#[laravel::test]
async fn the_owner_can_log_in_with_the_password(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let page = login_page(&app).await;

    let logged_in = log_in(&app, &page, PASSWORD).await;

    let owner = User::query()
        .filter(laravel::db::col("username").eq(USERNAME))
        .first()
        .await
        .unwrap()
        .expect("the Owner was just made");
    logged_in.assert_authenticated_as(&owner);
    assert!(app::vault::is_open().await, "and the data key is unwrapped");
}

/// Wrong Password: refused, with the error on the Username and no
/// Session, and the vault stays shut.
#[laravel::test]
async fn a_wrong_password_is_refused(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let page = login_page(&app).await;

    let refused = log_in(&app, &page, "not the password").await;

    refused.assert_redirect_back_with_errors(&["username"]);
    refused.assert_guest();
    assert!(!app::vault::is_open().await);
}

/// The other half, on its own. The Password is right and the vault does
/// not open, because the sealed key was made with another Password. From
/// outside it must look exactly like a wrong Password: the same error on
/// the same field, no Session, and no server error that would say which
/// check was passed.
#[laravel::test]
async fn a_right_password_that_cannot_open_the_vault_is_refused_like_a_wrong_one(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let page = login_page(&app).await;

    // Seal a fresh key with another Password, as a damaged or replaced
    // row would leave it.
    app::vault::store(&app::vault::wrap(&app::vault::data_key(), b"a different password"))
        .await
        .unwrap();

    let refused = log_in(&app, &page, PASSWORD).await;

    refused.assert_redirect_back_with_errors(&["username"]);
    refused.assert_guest();
    assert!(!app::vault::is_open().await, "nothing was opened");
}

/// C8: after a fixed number of failures, a login refuses even with a
/// correct Password, until the window passes. The refusal is `429 Too
/// Many Requests`, not a Password error: it names nothing about the
/// account.
#[laravel::test]
async fn repeated_failures_refuse_even_the_right_password(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let page = login_page(&app).await;

    // The limit is five a minute; six wrong tries lock the window.
    for _ in 0..6 {
        let _ = log_in(&app, &page, "wrong").await;
    }

    log_in(&app, &page, PASSWORD).await.assert_status(429).assert_guest();
}

/// C8, for the other half. A right Password that cannot open the vault
/// counts as a failure too. The framework clears its own login count
/// when the Password matches its hash, so only Qgateway's counter is
/// left to count these.
///
/// The limit is a leaky bucket: one attempt comes back every twelve
/// seconds, and in a debug build each vault failure costs several. So
/// the cheap failures go first and one vault failure spends the last
/// attempt, well inside the interval.
#[laravel::test]
async fn a_vault_failure_counts_toward_the_limit(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;
    let page = login_page(&app).await;
    app::vault::store(&app::vault::wrap(&app::vault::data_key(), b"a different password"))
        .await
        .unwrap();

    // Four failures spent on a wrong Password, one attempt left.
    for _ in 0..4 {
        let _ = log_in(&app, &page, "wrong").await;
    }

    // Spent on the vault: refused like a wrong Password, and refused.
    log_in(&app, &page, PASSWORD)
        .await
        .assert_redirect_back_with_errors(&["username"])
        .assert_guest();
    log_in(&app, &page, "wrong").await.assert_status(429).assert_guest();
    assert!(!app::vault::is_open().await, "nothing was opened");
}
