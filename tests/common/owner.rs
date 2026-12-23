//! An Owner who can actually log in: a `users` row and a sealed data
//! key, both made with the same Password.
//!
//! `qgateway init` always makes both. A test that makes an Owner and no
//! vault describes an install that cannot exist, and its login is
//! refused for a reason the test did not intend.

use laravel::db;

use app::vault;

/// The Owner's username, as `init` creates it.
pub const USERNAME: &str = "admin";
/// A Password the test knows. The alphabet is the one `str::password`
/// draws from, so nothing here is easier than the real thing.
pub const PASSWORD: &str = "open sesame";

/// Make the Owner and seal a data key with their Password, the way
/// `qgateway init` does.
///
/// Sealing is one Argon2 derivation, about 0.3 s in release and nearer
/// 1.5 s in a debug test build. That cost is the vault's, on purpose.
pub async fn make_the_owner_with_a_vault(password: &str) {
    let hash = laravel::hash::make(password).await.unwrap();
    let name = USERNAME;
    let email = format!("{USERNAME}@qgateway.local");
    let now = laravel::now();
    db::query!(
        "INSERT INTO users (name, username, email, password, created_at, updated_at) \
         VALUES ({name}, {name}, {email}, {hash}, {now}, {now})"
    )
    .statement()
    .await
    .unwrap();

    vault::store(&vault::wrap(&vault::data_key(), password.as_bytes()))
        .await
        .unwrap();
}

/// The Console's own origin, as the Guard computes it.
pub fn console_origin() -> String {
    let server = &laravel::config().server;
    format!("http://{}:{}", server.host, server.port)
}

/// A login body for the one route a Console write has.
pub fn login_body(password: &str) -> String {
    serde_json::json!({ "username": USERNAME, "password": password }).to_string()
}

/// The SQLite file this test's borrowed database copy lives in, whole.
///
/// `refresh_database` gives each test a numbered copy (for example
/// `storage/app/database_1.sqlite`) instead of the base file, so ask the
/// connection where its file is rather than guessing a name.
pub async fn database_bytes() -> Vec<u8> {
    let path: Option<String> = db::query!("SELECT file FROM pragma_database_list WHERE name = 'main' LIMIT 1")
        .scalar()
        .await
        .unwrap();
    let path = path.expect("the test database has a file");
    std::fs::read(path).expect("the test database file is readable")
}
