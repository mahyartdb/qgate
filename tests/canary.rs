//! The canary rule (DESIGN.md §4/§10 and PRODUCT.md C4): a secret put in
//! the Password, and the data key, appears in no row, no log line, and
//! no Backup.
//!
//! This is not a test that opens a browser and tries everything. It is
//! the part that can be pinned in the harness: the Password the Owner
//! types and the data key the vault seals, each against the places they
//! must never reach. The login page's own props are included, because a
//! prop the Host sends is text a leak could take.

use laravel::db;
use laravel::testing::prelude::*;

const USERNAME: &str = "admin";
const PASSWORD: &str = "canary-open-sesame-0123456789";

/// Whether `needle`'s bytes appear in `haystack`.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

/// The Owner, the vault, and the tables they must not leak into.
async fn make_the_owner_with_a_vault() {
    let hash = laravel::hash::make(PASSWORD).await.unwrap();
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

    app::vault::store(&app::vault::wrap(&app::vault::data_key(), PASSWORD.as_bytes()))
        .await
        .unwrap();
}

/// The database file, whole, as a Backup of the Data folder would carry
/// it.
fn database_bytes() -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("storage/app/database.sqlite")).unwrap()
}

#[laravel::test]
async fn the_password_and_the_data_key_are_in_no_row(_app: Application) {
    make_the_owner_with_a_vault().await;

    // The users table holds the bcrypt hash, which is not the Password.
    let password_hash: String = db::query!("SELECT password FROM users LIMIT 1")
        .scalar()
        .await
        .unwrap()
        .expect("the Owner was just made");
    assert_ne!(password_hash, PASSWORD, "the Password is not stored as itself");
    assert!(password_hash.starts_with("$2"), "it is stored as a bcrypt hash");

    // Every row of secrets, whole.
    let rows: Vec<String> = db::query!(
        "SELECT kind || '|' || name || '|' || sealed || '|' || \
         COALESCE(salt, '') || '|' || COALESCE(m_cost, '') || '|' || \
         COALESCE(t_cost, '') || '|' || COALESCE(p_cost, '') \
         FROM secrets"
    )
    .select()
    .await
    .unwrap()
    .into_iter()
    .map(|row| row.try_get::<String>(0).unwrap())
    .collect();

    assert!(!rows.is_empty(), "the vault has rows to inspect");
    for row in &rows {
        assert!(
            !contains_bytes(row.as_bytes(), PASSWORD.as_bytes()),
            "the Password is in a row: {row}"
        );
        assert!(
            !row.contains("canary-open-sesame"),
            "a prefix of the Password is in a row: {row}"
        );
    }

    // And the database file, whole, does not hold the Password either:
    // the bcrypt hash is of it, not it.
    let bytes = database_bytes();
    assert!(
        !contains_bytes(&bytes, PASSWORD.as_bytes()),
        "the database file holds the Password as it was typed"
    );
}

/// The data key's own bytes: they are sealed, so neither the row nor the
/// database file holds them as they are.
#[laravel::test]
async fn the_data_key_is_not_in_the_row_or_the_database_file(_app: Application) {
    // The data key is random per call, so this test asks the vault for
    // the one that is stored: unwrap it with the Password, then look for
    // its bytes.
    make_the_owner_with_a_vault().await;
    let wrapped = app::vault::stored()
        .await
        .expect("the vault has a row")
        .expect("the table holds the wrapped key");
    let data_key = app::vault::open(&wrapped, PASSWORD.as_bytes()).expect("the Password opens it");

    let bytes = database_bytes();
    assert!(
        !contains_bytes(&bytes, data_key.as_bytes()),
        "the database file holds the data key's bytes"
    );

    let rows: Vec<Vec<u8>> = db::query!("SELECT sealed, salt FROM secrets")
        .select()
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            let mut both = row.try_get::<String>("sealed").unwrap().into_bytes();
            both.extend(row.try_get::<Vec<u8>>("salt").unwrap());
            both
        })
        .collect();
    for row in &rows {
        assert!(
            !contains_bytes(row, data_key.as_bytes()),
            "a row holds the data key's bytes"
        );
    }
}

/// The login page's props are text the Host sends. They must not carry
/// the Password, and the response the Host writes must not either.
#[laravel::test]
async fn the_login_page_s_props_carry_no_password(app: Application) {
    make_the_owner_with_a_vault().await;

    let response = app.get("/login").await;
    response.assert_ok();

    let body = response.text();
    assert!(
        !contains_bytes(body.as_bytes(), PASSWORD.as_bytes()),
        "the login page's HTML holds the Password"
    );
    assert!(
        !body.contains("canary-open-sesame"),
        "a prefix of the Password is in the page"
    );
}
