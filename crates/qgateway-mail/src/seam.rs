//! The seam between Mailbox and the vault.
//!
//! A backend crate never depends on another crate (DESIGN.md §2), so
//! Mailbox cannot seal the Cloudflare Credential itself: the application
//! binds a `SecretStore` that seals with the vault's data key, and
//! Mailbox only asks it to. Until the application binds one, a store
//! that keeps nothing answers, and saying so is the honest behaviour.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use laravel::container::Inject;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Keeps a Credential sealed, and hands it back only when asked.
///
/// The application binds the vault's implementation; Mailbox never sees
/// a key.
pub trait SecretStore: Send + Sync {
    /// Seal `secret` under `name`, replacing whatever was there.
    fn seal<'a>(&'a self, name: &'a str, secret: &'a str) -> BoxFuture<'a, laravel::Result<()>>;

    /// The sealed value under `name`, or `None` when there is none.
    fn open<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<Option<String>>>;

    /// Forget the value under `name`, if there is one.
    fn forget<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<()>>;
}

/// The store an application gets before it binds one: nothing is kept,
/// and nothing comes back. A Credential handed to it is lost, which the
/// page must say before the Owner types one.
#[derive(Debug, Default)]
pub struct SealsNothing;

impl SecretStore for SealsNothing {
    fn seal<'a>(&'a self, _name: &'a str, _secret: &'a str) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn open<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, laravel::Result<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn forget<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

/// Mailbox's services, resolved by a handler as `Inject<Mailbox>`.
///
/// It holds the store the application bound, and nothing else: every
/// Setting is read from the table on each use, never captured here
/// (DESIGN.md §7).
#[derive(Clone)]
pub struct Mailbox {
    store: Arc<dyn SecretStore>,
}

impl std::fmt::Debug for Mailbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the store: an implementation may hold a key.
        f.write_str("Mailbox")
    }
}

impl Mailbox {
    /// Mailbox over the store the application bound.
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self { store }
    }

    /// The store the application bound.
    pub fn store(&self) -> &Arc<dyn SecretStore> {
        &self.store
    }
}

/// The Credential's name for a Domain, unique per Domain because the
/// Domain is.
pub fn credential_name(domain: &str) -> String {
    format!("mail.cloudflare.{domain}")
}

/// The one `Mailbox` service of the current application.
///
/// # Panics
///
/// Panics outside an application context, which every handler is inside.
pub async fn mailbox() -> Inject<Mailbox> {
    laravel::resolve::<Mailbox>()
        .await
        .expect("the Mailbox service is registered by the Mailbox provider")
}
