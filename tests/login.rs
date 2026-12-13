//! The login: a real one, with a Password that works.
//!
//! The Guard tests (`guard.rs`) prove what is refused. These prove what
//! is accepted: an Owner who knows their Password gets a Session, a
//! wrong Password does not, and the failures are counted (C8) so a
//! fixed number of wrong tries refuses, and a success clears the count.

use laravel::db;
use laravel::testing::prelude::*;

use app::models::User;

/// The Owner's username, as `init` creates it.
const USERNAME: &str = "admin";
const PASSWORD: &str = "open sesame";

/// The Console's own origin, as the Guard computes it.
fn console_origin() -> String {
    let server = &laravel::config().server;
    format!("http://{}:{}", server.host, server.port)
}

fn login_body(username: &str, password: &str) -> String {
    serde_json::json!({
        "username": username,
        "password": password,
    })
    .to_string()
}

/// Make the Owner, as `init` does, with a Password this test knows.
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

/// Wrong Password: the error lands on the Username field and the person
/// is sent back to the form, with no Session.
#[laravel::test]
async fn a_wrong_password_is_refused(app: Application) {
    make_the_owner().await;

    let response = app
        .post("/login")
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(USERNAME, "wrong"))
        .await;

    response.assert_invalid_in("default", &["username"]);
    response.assert_guest();
}

/// Right Password: the Owner is logged in.
#[laravel::test]
async fn the_owner_can_log_in_with_the_password(app: Application) {
    make_the_owner().await;

    let response = app
        .post("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(USERNAME, PASSWORD))
        .await;

    let owner = User::query()
        .filter(laravel::db::col("username").eq(USERNAME))
        .first()
        .await
        .unwrap()
        .expect("the Owner was just made");
    response.assert_authenticated_as(&owner);
}

/// C8: after a fixed number of failures, a login refuses even with a
/// correct Password, until the window passes. The refusal is `429 Too
/// Many Requests`, not a Password error: it names nothing about the
/// account.
#[laravel::test]
async fn repeated_failures_refuse_even_the_right_password(app: Application) {
    make_the_owner().await;
    let origin = console_origin();

    // The limit is five a minute; six wrong tries lock the window.
    for _ in 0..6 {
        let _ = app
            .post("/login")
            .header("Origin", &origin)
            .header("Content-Type", "application/json")
            .body(login_body(USERNAME, "wrong"))
            .await;
    }

    let response = app
        .post("/login")
        .header("Origin", &origin)
        .header("Content-Type", "application/json")
        .body(login_body(USERNAME, PASSWORD))
        .await;

    response.assert_status(429);
    response.assert_guest();
}
