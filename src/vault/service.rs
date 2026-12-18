//! The vault as the running Host holds it: locked, or holding the
//! unwrapped data key in memory.
//!
//! The key is here and nowhere else. It is not written to disk, not put
//! in a Session, and not logged. It dies with the process, which is what
//! makes a restart a lock: a Session the framework restores afterwards
//! says who the person is, and still nothing about whether the vault may
//! open.

use std::sync::Mutex;

use laravel::container::Inject;
use laravel::crypt::{Cipher, Encrypter};
use laravel::db;

use super::{CostNumbers, WrappedKey, open, wrap};

/// The one row in `secrets` that holds the wrapped data key.
const DATA_KEY: &str = "data_key";
/// The wrapped key's name. There is one Owner, so one name.
const OWNER: &str = "owner";
/// The `kind` column value for every Credential sealed under the data key.
const CREDENTIAL: &str = "credential";

/// The vault's state in this process.
pub struct Vault(Mutex<Option<Encrypter>>);

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the key. Whether the vault is open is not secret.
        f.debug_struct("Vault")
            .field("open", &self.0.lock().map(|held| held.is_some()).unwrap_or(false))
            .finish()
    }
}

impl Vault {
    /// A locked vault, as every Host starts.
    pub fn locked() -> Self {
        Self(Mutex::new(None))
    }

    /// Whether the data key has been unwrapped in this process.
    pub fn is_open(&self) -> bool {
        self.0.lock().map(|held| held.is_some()).unwrap_or(false)
    }

    /// Take the data key away, as a restart would. For tests, which
    /// cannot end their own process.
    pub fn lock(&self) {
        if let Ok(mut held) = self.0.lock() {
            *held = None;
        }
    }

    /// Unwrap the data key with the Owner's Password.
    ///
    /// Slow on purpose: one Argon2 derivation, on the blocking pool so
    /// the thread that handles requests is not held for it.
    ///
    /// `Ok(false)` when the Password does not open the sealed key, or the
    /// table holds none: nothing is opened, and the caller says so
    /// without saying which of the two it was.
    pub async fn unlock(&self, password: String) -> laravel::Result<bool> {
        let Some(wrapped) = stored().await? else {
            return Ok(false);
        };

        let opened = tokio::task::spawn_blocking(move || open(&wrapped, password.as_bytes()))
            .await
            .map_err(|error| laravel::Error::msg(format!("the vault could not be opened: {error}")))?
            .map(|data_key| {
                Encrypter::new(data_key.as_bytes(), Cipher::Aes256Gcm)
                    .expect("an unwrapped data key is the cipher's key size")
            });

        let opened = match opened {
            Some(encrypter) => encrypter,
            None => return Ok(false),
        };

        // Held only for the swap: no await while the lock is taken.
        let mut held = self
            .0
            .lock()
            .map_err(|_| laravel::Error::msg("the vault's state could not be reached"))?;
        *held = Some(opened);
        Ok(true)
    }

    /// Seal arbitrary bytes with the in-memory data key.
    ///
    /// Returns a clear error while the vault is locked so callers never store
    /// unsealed or empty placeholders.
    pub fn seal(&self, plaintext: &[u8]) -> laravel::Result<String> {
        let held = self
            .0
            .lock()
            .map_err(|_| laravel::Error::msg("the vault's state could not be reached"))?;
        let Some(encrypter) = held.as_ref() else {
            return Err(laravel::Error::msg("the vault is locked; log in first"));
        };

        Ok(encrypter.encrypt(plaintext.to_vec())?)
    }

    /// Open sealed bytes with the in-memory data key.
    ///
    /// Never returns empty bytes on decrypt failure: returns an actionable
    /// error naming key rotation (`APP_KEY`) or `qgateway reset-password`.
    pub fn open(&self, sealed: &str) -> laravel::Result<Vec<u8>> {
        let held = self
            .0
            .lock()
            .map_err(|_| laravel::Error::msg("the vault's state could not be reached"))?;
        let Some(encrypter) = held.as_ref() else {
            return Err(laravel::Error::msg("the vault is locked; log in first"));
        };

        encrypter.decrypt::<Vec<u8>>(sealed).map_err(|error| {
            laravel::Error::msg(format!(
                "credential could not be decrypted ({error}); APP_KEY may have rotated or the data key \
                 was replaced — restore the original key or run `qgateway reset-password` and re-enter \
                 affected Credentials"
            ))
        })
    }

    /// Re-wrap the existing data key under a new Password without changing the
    /// data key itself.
    ///
    /// Every Credential already sealed under the data key remains readable
    /// after unlocking with `new_password`. Runs both Argon2id derivations on
    /// the blocking pool and keeps the in-memory data key intact.
    pub async fn rewrap(&self, current_password: String, new_password: String) -> laravel::Result<bool> {
        let Some(wrapped) = stored().await? else {
            return Ok(false);
        };

        let rewrapped = tokio::task::spawn_blocking(move || {
            let opened = open(&wrapped, current_password.as_bytes())?;
            Some(wrap(opened.as_bytes(), new_password.as_bytes()))
        })
        .await
        .map_err(|error| laravel::Error::msg(format!("the data key could not be re-wrapped: {error}")))?;

        let Some(rewrapped) = rewrapped else {
            return Ok(false);
        };

        store(&rewrapped).await?;
        Ok(true)
    }
}

/// Whether the vault is open in the current application.
pub async fn is_open() -> bool {
    let vault: Inject<Vault> = laravel::resolve().await.expect("the Vault service is registered");
    vault.is_open()
}

/// Seal a Credential under `name` (`kind = "credential"`) using the Host's
/// in-memory data key.
pub async fn seal_credential(name: &str, plaintext: &[u8]) -> laravel::Result<()> {
    let vault: Inject<Vault> = laravel::resolve().await?;
    let sealed = vault.seal(plaintext)?;
    let kind = CREDENTIAL;
    let name = name.to_owned();
    let now = laravel::now();

    db::query!(
        "INSERT INTO secrets (kind, name, sealed, created_at, updated_at) \
         VALUES ({kind}, {name}, {sealed}, {now}, {now}) \
         ON CONFLICT (kind, name) DO UPDATE SET sealed = {sealed}, updated_at = {now}"
    )
    .statement()
    .await?;

    Ok(())
}

/// Open a stored Credential under `name` (`kind = "credential"`), returning
/// `None` only when no row exists. Decrypt failures surface as errors and
/// never collapse into empty bytes.
pub async fn open_credential(name: &str) -> laravel::Result<Option<Vec<u8>>> {
    let kind = CREDENTIAL;
    let name = name.to_owned();
    let row = db::query!("SELECT sealed FROM secrets WHERE kind = {kind} AND name = {name} LIMIT 1")
        .select_one()
        .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let sealed: String = row.try_get("sealed")?;
    let vault: Inject<Vault> = laravel::resolve().await?;
    Ok(Some(vault.open(&sealed)?))
}

/// Remove a stored Credential under `name` (`kind = "credential"`), if present.
pub async fn forget_credential(name: &str) -> laravel::Result<()> {
    let kind = CREDENTIAL;
    let name = name.to_owned();
    db::query!("DELETE FROM secrets WHERE kind = {kind} AND name = {name}")
        .delete()
        .await?;
    Ok(())
}

/// The wrapped data key from the table, or `None` when the table holds
/// none: an install made before the vault existed.
pub async fn stored() -> laravel::Result<Option<WrappedKey>> {
    let kind = DATA_KEY;
    let row = db::query!("SELECT sealed, salt, m_cost, t_cost, p_cost FROM secrets WHERE kind = {kind} LIMIT 1")
        .select_one()
        .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let sealed: String = row.try_get("sealed")?;
    let salt: Vec<u8> = row.try_get("salt")?;
    // A row with no salt or cost was not written by Qgateway and opens
    // nothing.
    let (Some(m_cost), Some(t_cost), Some(p_cost)) = (
        row.try_get::<Option<i64>>("m_cost")?,
        row.try_get::<Option<i64>>("t_cost")?,
        row.try_get::<Option<i64>>("p_cost")?,
    ) else {
        return Ok(None);
    };

    Ok(WrappedKey::from_stored(
        sealed,
        salt,
        CostNumbers(
            u32::try_from(m_cost).map_err(|_| laravel::Error::msg("a stored cost does not fit"))?,
            u32::try_from(t_cost).map_err(|_| laravel::Error::msg("a stored cost does not fit"))?,
            u32::try_from(p_cost).map_err(|_| laravel::Error::msg("a stored cost does not fit"))?,
        ),
    )
    .filter(|wrapped| wrapped.salt.len() == 16))
}

/// Store the wrapped data key, replacing any row there already.
///
/// It is the caller's job to have sealed it with the Password the Owner
/// will log in with.
pub async fn store(wrapped: &WrappedKey) -> laravel::Result<()> {
    let kind = DATA_KEY;
    let name = OWNER;
    let sealed = wrapped.sealed.clone();
    let salt = wrapped.salt.clone();
    let numbers = wrapped.cost_numbers();
    let (m_cost, t_cost, p_cost) = (i64::from(numbers.0), i64::from(numbers.1), i64::from(numbers.2));
    let now = laravel::now();

    db::query!("DELETE FROM secrets WHERE kind = {kind}")
        .statement()
        .await?;
    db::query!(
        "INSERT INTO secrets (kind, name, sealed, salt, m_cost, t_cost, p_cost, created_at, updated_at) \
         VALUES ({kind}, {name}, {sealed}, {salt}, {m_cost}, {t_cost}, {p_cost}, {now}, {now})"
    )
    .statement()
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_vault_is_closed_and_says_nothing_of_a_key() {
        let vault = Vault::locked();

        assert!(!vault.is_open());
        let shown = format!("{vault:?}");
        assert!(shown.contains("open: false"), "{shown}");
    }
}
