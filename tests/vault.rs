//! The vault's core: derive a wrapping key from the Owner's Password,
//! seal the data key with it, and open it again. No database, no
//! application: everything here is pure, so these tests need nothing
//! but the code under them.
//!
//! The order of the round trip matters more than it looks. The stored
//! form holds everything an attacker needs to check a password guess:
//! the salt, the cost, and the sealed key. So these tests are about what
//! the stored form does **not** make possible.

use app::vault::{CostNumbers, Derived, WrappedKey, open, wrap};

/// A wrapped key, taken apart into what the `secrets` table holds and put
/// back together, opens exactly as the original did. This is the path a
/// login takes: the table, then the Password.
#[test]
fn a_wrapped_key_survives_being_stored_as_the_table_holds_it() {
    let data_key = a_data_key();
    let wrapped = wrap(&data_key, PASSWORD);

    let numbers = wrapped.cost_numbers();
    let restored = WrappedKey::from_stored(wrapped.sealed.clone(), wrapped.salt.clone(), numbers)
        .expect("the cost the vault used is a cost Argon2 accepts");

    assert_eq!(restored, wrapped, "what comes back is what went in");
    assert_eq!(
        open(&restored, PASSWORD).map(|k| k.as_bytes().to_vec()),
        Some(data_key),
        "and it opens with the right Password"
    );
    assert!(open(&restored, OTHER_PASSWORD).is_none(), "and not with another");
}

/// Numbers that are not a cost Argon2 accepts give no wrapped key, so a
/// damaged row is refused rather than opened with a guessed cost.
#[test]
fn a_stored_cost_argon2_rejects_gives_no_wrapped_key() {
    assert!(WrappedKey::from_stored("x".to_owned(), vec![0u8; 16], CostNumbers(0, 2, 1)).is_none());
    assert!(WrappedKey::from_stored("x".to_owned(), vec![0u8; 16], CostNumbers(256 * 1024, 0, 1)).is_none());
    assert!(
        WrappedKey::from_stored("x".to_owned(), vec![0u8; 16], CostNumbers(256 * 1024, 2, 1)).is_some(),
        "the vault's own cost is accepted"
    );
}

/// A Password with the alphabet `str::password` draws from.
const PASSWORD: &[u8] = b"cnvLi1hDO:f]7p3nT4;3";
const OTHER_PASSWORD: &[u8] = b"something else entirely";

/// A data key, as `init` generates one: 32 raw bytes, from the vault's
/// own generator, so the test uses the one that ships.
fn a_data_key() -> Vec<u8> {
    let key = app::vault::data_key();
    assert_eq!(key.len(), 32, "AES-256-GCM keys are 32 bytes");
    key
}

#[test]
fn a_sealed_data_key_opens_again_with_the_same_password() {
    let data_key = a_data_key();

    let wrapped = wrap(&data_key, PASSWORD);
    let opened = open(&wrapped, PASSWORD).expect("the right Password opens it");

    assert_eq!(
        opened.as_bytes(),
        &data_key,
        "the data key that comes out is the one that went in"
    );
}

#[test]
fn a_wrong_password_does_not_open_it() {
    let data_key = a_data_key();
    let wrapped = wrap(&data_key, PASSWORD);

    assert!(
        open(&wrapped, OTHER_PASSWORD).is_none(),
        "another Password must not open the sealed data key"
    );
}

/// Two wraps of the same key with the same Password differ: the salt is
/// fresh each time, so two installs with the same Password do not share
/// a stored form, and a stored form cannot be matched against another.
#[test]
fn two_wraps_of_the_same_key_differ() {
    let data_key = a_data_key();

    let first = wrap(&data_key, PASSWORD);
    let second = wrap(&data_key, PASSWORD);

    assert_ne!(first.sealed, second.sealed, "the seal is fresh each time");
    assert_ne!(first.salt, second.salt, "the salt is fresh each time");
    assert_eq!(
        open(&first, PASSWORD).map(|k| k.as_bytes().to_vec()),
        open(&second, PASSWORD).map(|k| k.as_bytes().to_vec()),
        "and both open to the same data key"
    );
}

/// The canary rule, on the stored form: neither the Password nor the
/// data key may appear in it. The stored form is text, so the leak to
/// look for is the data key printed in some readable encoding.
#[test]
fn the_stored_form_holds_neither_the_password_nor_the_data_key() {
    let data_key = a_data_key();
    let wrapped = wrap(&data_key, PASSWORD);

    let shown = format!("{wrapped:?}");
    assert!(
        !contains_subslice(shown.as_bytes(), PASSWORD),
        "the Password is not in the stored form"
    );
    assert!(!shown.contains(&hex(&data_key)), "the data key is not in it, hex");
    assert!(
        !contains_subslice(shown.as_bytes(), &data_key),
        "the data key's bytes are not in it, whatever the surrounding text"
    );
}

/// What the stored form must carry for the open to work later, on a
/// machine where the cost has been raised: the salt and the cost travel
/// with the seal.
#[test]
fn the_stored_form_carries_its_own_salt_and_cost() {
    let data_key = a_data_key();
    let wrapped = wrap(&data_key, PASSWORD);

    assert_eq!(wrapped.salt.len(), 16, "the salt is the recommended length");
    assert_eq!(wrapped.cost, app::vault::cost(), "the cost used is the one recorded");
}

/// A wrapped key whose seal was tampered with does not open: AES-GCM
/// authenticates, so a changed byte is refused rather than decoded to
/// something else.
#[test]
fn a_tampered_seal_does_not_open() {
    let data_key = a_data_key();
    let mut wrapped = wrap(&data_key, PASSWORD);

    let mut text = wrapped.sealed.clone();
    let middle = text.len() / 2;
    let flipped = match text.as_bytes()[middle] {
        b'A' => b'B',
        _ => b'A',
    };
    text.replace_range(middle..middle + 1, &(flipped as char).to_string());
    wrapped.sealed = text;

    assert!(open(&wrapped, PASSWORD).is_none(), "a changed seal is refused");
}

/// Deriving is deterministic for one Password and salt, so the same
/// stored form always opens the same way.
#[test]
fn deriving_is_repeatable_for_one_password_and_salt() {
    let salt = [3u8; 16];

    let first: Derived = app::vault::derive(PASSWORD, &salt, &app::vault::cost());
    let second: Derived = app::vault::derive(PASSWORD, &salt, &app::vault::cost());

    assert_eq!(first.as_bytes(), second.as_bytes(), "the same inputs give the same key");
    let other: Derived = app::vault::derive(PASSWORD, &[9u8; 16], &app::vault::cost());
    assert_ne!(first.as_bytes(), other.as_bytes(), "another salt gives another key");
}

/// The data key as lowercase hex, the way a debug print or a log line
/// would show it.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `needle`'s bytes appear in `haystack` as they are.
fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}
