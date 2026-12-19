//! The seams between Relays and the application (DESIGN.md §2).
//!
//! A backend crate never depends on another crate, so Relays does not
//! open the vault directly and does not make live platform HTTP calls
//! in offline tests. The application binds a [`SecretStore`] backed by
//! the vault and a [`DeployTransport`] backed by hosting platform APIs
//! (or a recorded/fake transport in tests).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use laravel::container::Inject;

use crate::allowlist::Platform;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Seals and retrieves platform Credentials under a logical key name.
///
/// The application binds the vault's implementation; Relays never sees
/// the data key.
pub trait SecretStore: Send + Sync {
    /// Seal `secret` under `name`, replacing any previous value.
    fn seal<'a>(&'a self, name: &'a str, secret: &'a str) -> BoxFuture<'a, laravel::Result<()>>;

    /// Open the sealed secret under `name`, or `None` if absent.
    fn open<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<Option<String>>>;

    /// Forget the sealed secret under `name`, if present.
    fn forget<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<()>>;
}

/// Default store before the application binds a vault: stores nothing.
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

/// Outcome returned by a [`DeployTransport`] after deploying a Relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployOutcome {
    /// Live endpoint URL where the deployed Relay answers.
    pub endpoint_url: String,
    /// The platform's own id for what was deployed, when it has one: a
    /// Vercel deployment answers with an id. It names a resource and is
    /// never a secret. Cloudflare identifies a Worker by name, so it has
    /// none.
    pub platform_resource_id: Option<String>,
}

/// Failure reported by a [`DeployTransport`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DeployError {
    pub message: String,
}

impl DeployError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Deploys a Relay script and its runtime `RELAY_SECRET` to a hosting
/// platform.
///
/// The application binds the real platform transport; offline and
/// recorded tests bind a fake implementation.
pub trait DeployTransport: Send + Sync {
    fn deploy<'a>(
        &'a self,
        platform: Platform,
        name: &'a str,
        script: &'a str,
        relay_secret: &'a str,
        platform_credential: &'a str,
    ) -> BoxFuture<'a, std::result::Result<DeployOutcome, DeployError>>;

    /// Remove what an earlier `deploy` made. `platform_resource_id` is the
    /// id that deploy stored, when it stored one.
    fn remove<'a>(
        &'a self,
        platform: Platform,
        name: &'a str,
        platform_resource_id: Option<&'a str>,
        platform_credential: Option<&'a str>,
    ) -> BoxFuture<'a, std::result::Result<(), DeployError>>;
}

/// Default transport before the application binds one: refuses deploys
/// honestly rather than pretending they succeeded.
#[derive(Debug, Default)]
pub struct DeploysNowhere;

impl DeployTransport for DeploysNowhere {
    fn deploy<'a>(
        &'a self,
        platform: Platform,
        _name: &'a str,
        _script: &'a str,
        _relay_secret: &'a str,
        _platform_credential: &'a str,
    ) -> BoxFuture<'a, std::result::Result<DeployOutcome, DeployError>> {
        Box::pin(async move {
            Err(DeployError::new(format!(
                "no deploy transport is bound for {}",
                platform.as_str()
            )))
        })
    }

    fn remove<'a>(
        &'a self,
        platform: Platform,
        _name: &'a str,
        _platform_resource_id: Option<&'a str>,
        _platform_credential: Option<&'a str>,
    ) -> BoxFuture<'a, std::result::Result<(), DeployError>> {
        Box::pin(async move {
            Err(DeployError::new(format!(
                "no deploy transport is bound for {}",
                platform.as_str()
            )))
        })
    }
}

/// Relays service registered in the container as `Inject<Relays>`.
#[derive(Clone)]
pub struct RelayService {
    store: Arc<dyn SecretStore>,
    transport: Arc<dyn DeployTransport>,
}

impl std::fmt::Debug for RelayService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RelayService")
    }
}

impl RelayService {
    pub fn new(store: Arc<dyn SecretStore>, transport: Arc<dyn DeployTransport>) -> Self {
        Self { store, transport }
    }

    pub fn with_defaults() -> Self {
        Self::new(Arc::new(SealsNothing), Arc::new(DeploysNowhere))
    }

    pub fn store(&self) -> &Arc<dyn SecretStore> {
        &self.store
    }

    pub fn transport(&self) -> &Arc<dyn DeployTransport> {
        &self.transport
    }
}

/// SecretStore key for a Relay's platform Credential.
pub fn platform_credential_key(relay_name: &str) -> String {
    format!("relay.{relay_name}.platform_credential")
}

/// SecretStore key for a Relay's runtime Relay secret (used only when
/// the deploy transport needs to configure `RELAY_SECRET` on the
/// platform; never stored in SQLite in plaintext).
pub fn relay_secret_key(relay_name: &str) -> String {
    format!("relay.{relay_name}.relay_secret")
}

/// Resolve the `RelayService` from the application container.
pub async fn relay_service() -> laravel::Result<Inject<RelayService>> {
    laravel::resolve::<RelayService>().await
}
