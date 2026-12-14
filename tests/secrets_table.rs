//! The `secrets` table: what the vault stores, and what it must never
//! store.
//!
//! The table holds the data key sealed with the Owner's Password, and
//! later the Credentials sealed with the data key. These tests are about
//! the table's shape: one wrapped key, no second one, and no clear-text
//! secret anywhere.
//!
//! Each test takes `_app: Application` and never names it. That is not
//! an unused parameter: the test attribute sees the type and runs the
//! test inside the application, which is the only place a query can run.
//!
//! The rows here are written directly, because the command that writes
//! the real row (`qgateway init`) runs the framework's `migrate` as a
//! child process and cannot run in this harness. The real row is
//! covered against the real binary in `tests/vault_host.rs`.

use laravel::db;
use laravel::testing::prelude::*;

/// The one kind that holds the wrapped data key.
const DATA_KEY: &str = "data_key";

/// The cost the vault uses, as the table stores it: memory in 1 KiB
/// blocks, passes, and lanes.
const COST: (i64, i64, i64) = (256 * 1024, 2, 1);

/// A `data_key` row in the table's own shape.
async fn put_data_key(sealed: &str, salt: &[u8]) {
    let kind = DATA_KEY;
    let name = "owner";
    let sealed = sealed.to_owned();
    let salt = salt.to_vec();
    let (m_cost, t_cost, p_cost) = COST;
    let now = laravel::now();
    db::query!(
        "INSERT INTO secrets (kind, name, sealed, salt, m_cost, t_cost, p_cost, created_at, updated_at) \
         VALUES ({kind}, {name}, {sealed}, {salt}, {m_cost}, {t_cost}, {p_cost}, {now}, {now})"
    )
    .statement()
    .await
    .unwrap();
}

#[laravel::test]
async fn the_table_exists_with_the_vault_s_columns(_app: Application) {
    let columns: Vec<String> = db::query!("SELECT name FROM pragma_table_info('secrets') ORDER BY cid")
        .select()
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String>("name").unwrap())
        .collect();

    for expected in ["kind", "name", "sealed", "salt", "m_cost", "t_cost", "p_cost"] {
        assert!(
            columns.contains(&expected.to_owned()),
            "the table has `{expected}`: {columns:?}"
        );
    }
}

/// A stored data key row reads back whole: the seal, the salt's bytes and
/// the three cost numbers all survive the round trip through the table.
#[laravel::test]
async fn a_data_key_row_reads_back_as_it_was_written(_app: Application) {
    let salt: Vec<u8> = (1..=16).collect();
    put_data_key("the sealed key", &salt).await;

    let row = db::query!("SELECT sealed, salt, m_cost, t_cost, p_cost FROM secrets WHERE kind = {DATA_KEY}")
        .select_one()
        .await
        .unwrap()
        .expect("the row was just written");

    assert_eq!(row.try_get::<String>("sealed").unwrap(), "the sealed key");
    let stored_salt: Vec<u8> = row.try_get("salt").unwrap();
    assert_eq!(stored_salt, salt, "the salt is bytes, kept exactly");
    let numbers = (
        row.try_get::<i64>("m_cost").unwrap(),
        row.try_get::<i64>("t_cost").unwrap(),
        row.try_get::<i64>("p_cost").unwrap(),
    );
    assert_eq!(numbers, COST, "the cost is kept as its three numbers");
}

/// There is one Owner, so there can be only one wrapped data key. The
/// table refuses a second one, and the refusal is the uniqueness of kind
/// and name: the first row is untouched afterwards.
#[laravel::test]
async fn a_second_wrapped_data_key_is_refused_by_the_table(_app: Application) {
    put_data_key("first", &[1u8; 16]).await;

    let kind = DATA_KEY;
    let name = "owner";
    let sealed = "second";
    let salt = vec![2u8; 16];
    let (m_cost, t_cost, p_cost) = COST;
    let now = laravel::now();
    let second = db::query!(
        "INSERT INTO secrets (kind, name, sealed, salt, m_cost, t_cost, p_cost, created_at, updated_at) \
         VALUES ({kind}, {name}, {sealed}, {salt}, {m_cost}, {t_cost}, {p_cost}, {now}, {now})"
    )
    .statement()
    .await;

    let refused = second.expect_err("a second data key row must not be storable");
    assert!(
        refused.to_string().contains("UNIQUE"),
        "the refusal is the uniqueness constraint, not a broken query: {refused}"
    );
    let sealed: String = db::query!("SELECT sealed FROM secrets WHERE kind = {DATA_KEY}")
        .scalar()
        .await
        .unwrap()
        .expect("the first row is still there");
    assert_eq!(sealed, "first", "and the first row was not replaced");
}

/// A Credential row may share a name with the data key row: the unique
/// constraint is on kind and name together, not on name alone.
#[laravel::test]
async fn a_credential_may_share_the_data_key_s_name(_app: Application) {
    put_data_key("the key", &[1u8; 16]).await;

    let kind = "credential";
    let name = "owner";
    let sealed = "a sealed credential";
    let now = laravel::now();
    db::query!(
        "INSERT INTO secrets (kind, name, sealed, created_at, updated_at) \
         VALUES ({kind}, {name}, {sealed}, {now}, {now})"
    )
    .statement()
    .await
    .unwrap();

    let stored: i64 = db::query!("SELECT COUNT(*) AS count FROM secrets")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(stored, 2, "both rows are there");
}

/// A Credential row carries no salt and no cost: those belong to the
/// wrapped key alone, so they read back as NULL.
#[laravel::test]
async fn a_credential_row_leaves_the_key_s_columns_empty(_app: Application) {
    put_data_key("the key", &[1u8; 16]).await;
    let kind = "credential";
    let name = "an endpoint";
    let sealed = "a sealed credential";
    let now = laravel::now();
    db::query!(
        "INSERT INTO secrets (kind, name, sealed, created_at, updated_at) \
         VALUES ({kind}, {name}, {sealed}, {now}, {now})"
    )
    .statement()
    .await
    .unwrap();

    let empty: i64 = db::query!(
        "SELECT COUNT(*) AS count FROM secrets \
         WHERE kind = {kind} AND (salt IS NOT NULL OR m_cost IS NOT NULL)"
    )
    .scalar()
    .await
    .unwrap()
    .unwrap_or(0);

    assert_eq!(empty, 0, "no Credential row holds a salt or a cost");
}
