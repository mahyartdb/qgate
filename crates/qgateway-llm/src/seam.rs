//! Trait seams supplied by the application crate (DESIGN.md §2).
//!
//! `qgateway-llm` never depends on `qgateway-proxy`, `app`, or any other
//! backend crate. The application binds live implementations of [`SecretStore`]
//! and [`ExitDialer`] in the container; until then, safe defaults refuse
//! rather than silently weakening security or bypassing a requested Exit.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use laravel::crypt::{Cipher, Encrypter};
use thiserror::Error;

/// A boxed future, so [`ExitDialer`] can be used as `dyn ExitDialer`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Errors returned across the LLM crate's trait seams.
#[derive(Debug, Error)]
pub enum SeamError {
    #[error("the vault is locked: unlock the Host before storing or reading Endpoint Credentials")]
    VaultLocked,

    #[error("the Exit `{0}` is unavailable")]
    ExitUnavailable(String),

    #[error("secret store operation failed: {0}")]
    Other(String),
}

/// A sealed Endpoint Credential stored in `llm_endpoints`.
///
/// `Debug` redacts the ciphertext so logs and error chains never leak sealed
/// material.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedSecret {
    pub ciphertext: String,
    pub last4: String,
}

impl fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedSecret")
            .field("ciphertext", &"[redacted]")
            .field("last4", &self.last4)
            .finish()
    }
}

/// Seals and opens Endpoint Credentials using the Host's vault data key.
pub trait SecretStore: Send + Sync + 'static {
    /// Seal a plaintext Credential for storage in the database.
    fn seal(&self, plaintext: &str) -> Result<SealedSecret, SeamError>;

    /// Open a stored Credential for an outbound upstream request.
    fn open(&self, sealed: &SealedSecret) -> Result<String, SeamError>;

    /// Whether this store currently holds an unwrapped data key.
    fn is_available(&self) -> bool {
        true
    }

    /// Whether an authenticated session request counts as the unlocked Owner.
    /// An unauthenticated Program (no session, or a session that is not logged
    /// in) is never the Owner, however open the vault is.
    fn is_owner_session(&self, session_authenticated: bool) -> bool {
        session_authenticated && self.is_available()
    }
}

/// Safe default [`SecretStore`] used when the Host boots locked or no vault
/// implementation has been bound by the application crate.
#[derive(Debug, Default, Clone, Copy)]
pub struct LockedSecretStore;

impl SecretStore for LockedSecretStore {
    fn seal(&self, _plaintext: &str) -> Result<SealedSecret, SeamError> {
        Err(SeamError::VaultLocked)
    }

    fn open(&self, _sealed: &SealedSecret) -> Result<String, SeamError> {
        Err(SeamError::VaultLocked)
    }

    fn is_available(&self) -> bool {
        false
    }
}

/// In-memory AES-256-GCM [`SecretStore`] for standalone package tests.
pub struct MemorySecretStore {
    encrypter: Encrypter,
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemorySecretStore").finish_non_exhaustive()
    }
}

impl MemorySecretStore {
    /// Create a store backed by a fresh random 256-bit data key.
    pub fn new() -> Self {
        let mut key = [0_u8; 32];
        getrandom::fill(&mut key).expect("operating system randomness source is available");
        let encrypter = Encrypter::new(key, Cipher::Aes256Gcm).expect("a 32-byte key is valid for AES-256-GCM");
        Self { encrypter }
    }
}

impl Default for MemorySecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for MemorySecretStore {
    fn seal(&self, plaintext: &str) -> Result<SealedSecret, SeamError> {
        let ciphertext = self
            .encrypter
            .encrypt(plaintext)
            .map_err(|error| SeamError::Other(error.to_string()))?;
        let last4 = credential_last4(plaintext);

        Ok(SealedSecret { ciphertext, last4 })
    }

    fn open(&self, sealed: &SealedSecret) -> Result<String, SeamError> {
        self.encrypter
            .decrypt::<String>(&sealed.ciphertext)
            .map_err(|error| SeamError::Other(error.to_string()))
    }
}

/// Return at most the last four Unicode scalar values of a Credential.
pub fn credential_last4(plaintext: &str) -> String {
    let chars: Vec<char> = plaintext.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

/// How an Endpoint's outbound traffic leaves the Host (DESIGN.md §9).
#[derive(Clone, PartialEq, Eq)]
pub struct ExitResolution {
    /// Stable identity for client pool keying (for example `"proxy:ss-3"`).
    pub identity: String,
    /// Optional `socks5h://` (or `http://`) proxy URL for remote DNS resolution.
    pub proxy_url: Option<String>,
}

impl fmt::Debug for ExitResolution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExitResolution")
            .field("identity", &self.identity)
            .field("has_proxy", &self.proxy_url.is_some())
            .finish()
    }
}

/// Resolves an Endpoint's configured Exit name to a concrete local Proxy
/// listener supplied by the application crate.
///
/// Async because the application resolves a name against its own tables,
/// and boxed so the trait can be used as `dyn ExitDialer`.
pub trait ExitDialer: Send + Sync + 'static {
    /// Resolve `exit_name` into a pool identity and optional proxy URL.
    fn resolve<'a>(&'a self, exit_name: &'a str) -> BoxFuture<'a, Result<ExitResolution, SeamError>>;
}

/// Safe default [`ExitDialer`] when no Proxy backend is bound: refuses named
/// Exits rather than silently leaking traffic directly.
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectExitDialer;

impl ExitDialer for DirectExitDialer {
    fn resolve<'a>(&'a self, exit_name: &'a str) -> BoxFuture<'a, Result<ExitResolution, SeamError>> {
        Box::pin(async move { Err(SeamError::ExitUnavailable(exit_name.to_owned())) })
    }
}

/// Static map-backed [`ExitDialer`] for tests and fixed local listeners.
#[derive(Debug, Default, Clone)]
pub struct StaticExitDialer {
    exits: HashMap<String, String>,
}

impl StaticExitDialer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_exit(mut self, exit_name: impl Into<String>, proxy_url: impl Into<String>) -> Self {
        self.exits.insert(exit_name.into(), proxy_url.into());
        self
    }
}

impl ExitDialer for StaticExitDialer {
    fn resolve<'a>(&'a self, exit_name: &'a str) -> BoxFuture<'a, Result<ExitResolution, SeamError>> {
        Box::pin(async move {
            let proxy_url = self
                .exits
                .get(exit_name)
                .cloned()
                .ok_or_else(|| SeamError::ExitUnavailable(exit_name.to_owned()))?;

            Ok(ExitResolution {
                identity: format!("exit:{exit_name}"),
                proxy_url: Some(proxy_url),
            })
        })
    }
}
