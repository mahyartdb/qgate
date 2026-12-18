//! The vault: one data key, sealed with the Owner's Password.
//!
//! Every Credential Qgateway keeps is sealed with a random **data key**,
//! and that key is the only thing sealed with the Password. So changing
//! the Password re-wraps one small value, and a wrong Password opens
//! nothing (DESIGN.md §7).
//!
//! What this protects: a copied database, a synced folder, a stolen disk
//! without the Password. What it does not protect against: a program
//! running as the Owner while the Host is unwrapped, and anything sealed
//! with `APP_KEY`, which sits in `.env` beside the database.
//!
//! The stored form carries its own salt and cost, so the cost can be
//! raised later and old rows still open. It also carries everything an
//! attacker needs to check a Password guess offline, which is why the
//! Password is stretched with Argon2id and why [`cost`] is not cheaper.

mod service;

pub use service::{Vault, forget_credential, is_open, open_credential, seal_credential, store, stored};

use argon2::{Algorithm, Argon2, Params, Version};
use laravel::crypt::{Cipher, Encrypter};

/// How hard one Password guess costs: 256 MiB of memory and two passes.
///
/// Measured on 2026-12-14 in release mode on the development machine: 305
/// ms per derivation. The crate's default, 19 MiB and two passes, took
/// 18 ms, which is too cheap to guess against. The cost travels with each
/// wrapped key, so raising it here does not stop old rows from opening.
///
/// The Argon2 crate has no constant constructor for these settings, so
/// this is a function and the one invalid-arguments case is a bug here,
/// which the test below rules out.
pub fn cost() -> Params {
    Params::new(256 * 1024, 2, 1, Some(32)).expect("256 MiB, two passes and one lane is a valid Argon2 cost")
}

/// The salt's length: what the Argon2 crate recommends.
const SALT_LEN: usize = 16;

/// A fresh data key: 32 random bytes, the size AES-256-GCM uses.
///
/// # Panics
///
/// Panics when the operating system cannot provide random bytes. There is
/// no safe way to go on without them, and the framework's own key
/// generator panics here too.
pub fn data_key() -> Vec<u8> {
    let mut key = vec![0u8; Cipher::Aes256Gcm.key_size()];
    getrandom::fill(&mut key).expect("the operating system could not provide random bytes");
    key
}

/// A fresh salt for one wrap.
///
/// # Panics
///
/// As [`data_key`].
fn salt() -> Vec<u8> {
    let mut salt = vec![0u8; SALT_LEN];
    getrandom::fill(&mut salt).expect("the operating system could not provide random bytes");
    salt
}

/// A key derived from the Password. It is wiped from memory when dropped.
pub struct Derived(Box<[u8]>);

impl Derived {
    /// The derived bytes, to hand to an `Encrypter`.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Derived {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

impl std::fmt::Debug for Derived {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Derived([redacted])")
    }
}

/// Stretch a Password into a wrapping key. Deterministic: the same
/// Password, salt and cost always give the same key.
pub fn derive(password: &[u8], salt: &[u8], cost: &Params) -> Derived {
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, cost.clone());
    let mut out = vec![0u8; Cipher::Aes256Gcm.key_size()];
    // A stored salt is always `SALT_LEN`, and a Password over 4 GiB
    // cannot be typed, so neither limit can be hit from a stored row.
    argon
        .hash_password_into(password, salt, &mut out)
        .expect("the Password fits Argon2's limits and the cost is valid");
    Derived(out.into_boxed_slice())
}

/// A data key sealed with a Password, as it is stored in the `secrets`
/// table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrappedKey {
    /// The data key, sealed with the derived key, in the framework's own
    /// format.
    pub sealed: String,
    /// The salt the wrapping key was derived with.
    pub salt: Vec<u8>,
    /// The cost the wrapping key was derived with.
    pub cost: Params,
}

/// The cost as the three numbers the `secrets` table stores it as:
/// memory in 1 KiB blocks, passes, and lanes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CostNumbers(pub u32, pub u32, pub u32);

impl From<&Params> for CostNumbers {
    fn from(cost: &Params) -> Self {
        Self(cost.m_cost(), cost.t_cost(), cost.p_cost())
    }
}

impl WrappedKey {
    /// The stored cost, as numbers.
    pub fn cost_numbers(&self) -> CostNumbers {
        CostNumbers(self.cost.m_cost(), self.cost.t_cost(), self.cost.p_cost())
    }

    /// Put a wrapped key back together from what the table holds.
    ///
    /// `None` when the numbers are not a cost Argon2 accepts, which means
    /// the row was not written by Qgateway.
    pub fn from_stored(sealed: String, salt: Vec<u8>, cost: CostNumbers) -> Option<Self> {
        let cost = Params::new(cost.0, cost.1, cost.2, Some(32)).ok()?;
        Some(Self { sealed, salt, cost })
    }
}

/// Seal a data key with a Password, using a fresh salt.
///
/// This is slow on purpose: it derives the wrapping key once.
pub fn wrap(data_key: &[u8], password: &[u8]) -> WrappedKey {
    let salt = salt();
    let cost = cost();
    let wrapping = derive(password, &salt, &cost);
    let encrypter =
        Encrypter::new(wrapping.as_bytes(), Cipher::Aes256Gcm).expect("a derived key is the cipher's key size");

    // Sealed as the bytes they are, so the length is bound into the
    // value: 32 bytes come back as 32 bytes or not at all.
    let sealed = encrypter
        .encrypt(data_key.to_vec())
        .expect("the Encrypter seals with a valid key");
    WrappedKey { sealed, salt, cost }
}

/// A data key opened with a Password, with the bytes still wiped on drop.
pub type Opened = Derived;

/// Open a sealed data key with a Password. `None` when the Password is
/// wrong or the seal was changed after it was written: the cipher
/// authenticates, so a wrong key never decodes to something else.
///
/// This is slow on purpose, as [`wrap`] is.
pub fn open(wrapped: &WrappedKey, password: &[u8]) -> Option<Opened> {
    let wrapping = derive(password, &wrapped.salt, &wrapped.cost);
    let encrypter = Encrypter::new(wrapping.as_bytes(), Cipher::Aes256Gcm).ok()?;
    let bytes: Vec<u8> = encrypter.decrypt(&wrapped.sealed).ok()?;

    Some(Derived(bytes.into_boxed_slice()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cost is the one the design names, in the units the crate
    /// counts: 256 MiB is 262144 blocks of 1 KiB.
    #[test]
    fn the_cost_is_256_mib_and_two_passes() {
        let cost = cost();
        assert_eq!(cost.m_cost(), 256 * 1024);
        assert_eq!(cost.t_cost(), 2);
        assert_eq!(cost.p_cost(), 1);
        assert_eq!(cost.output_len(), Some(32));
    }

    #[test]
    fn a_data_key_is_the_cipher_s_key_size_and_fresh_each_time() {
        let first = data_key();
        let second = data_key();

        assert_eq!(first.len(), Cipher::Aes256Gcm.key_size());
        assert_ne!(first, second, "two calls never give the same key");
    }

    #[test]
    fn a_derived_key_is_the_cipher_s_key_size() {
        let wrapping = derive(b"a password", &[1u8; 16], &cost());
        assert_eq!(wrapping.as_bytes().len(), Cipher::Aes256Gcm.key_size());
    }
}
