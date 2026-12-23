//! The seams (DESIGN.md §2): where two Capabilities need each other, the
//! application crate supplies the join. A backend crate never depends on
//! another one, so each declares a trait and this module binds the one
//! real implementation over the Host's own vault and tables.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::vault::Vault;

/// One `SecretStore` for every Capability, over the Host's vault data key.
///
/// Each Capability declares its own `SecretStore` trait because no backend
/// crate may import another or the application crate. This is the one
/// implementation behind all of them: it seals and opens with the
/// in-memory data key and persists sealed Credentials in the application's
/// `secrets` table (`kind = "credential"`).
#[derive(Clone)]
pub struct VaultStore(pub Arc<Vault>);

impl std::fmt::Debug for VaultStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultStore").field("open", &self.0.is_open()).finish()
    }
}

impl VaultStore {
    pub fn new(vault: Arc<Vault>) -> Self {
        Self(vault)
    }

    fn last4(secret: &str) -> String {
        let chars: Vec<char> = secret.chars().collect();
        let start = chars.len().saturating_sub(4);
        chars[start..].iter().collect()
    }
}

// --- qgateway-llm (seals/opens strings directly; ciphertext lives in llm_endpoints) ---

impl qgateway_llm::SecretStore for VaultStore {
    fn seal(&self, plaintext: &str) -> Result<qgateway_llm::SealedSecret, qgateway_llm::SeamError> {
        if !self.0.is_open() {
            return Err(qgateway_llm::SeamError::VaultLocked);
        }
        let ciphertext = self
            .0
            .seal(plaintext.as_bytes())
            .map_err(|error| qgateway_llm::SeamError::Other(error.to_string()))?;

        Ok(qgateway_llm::SealedSecret {
            ciphertext,
            last4: Self::last4(plaintext),
        })
    }

    fn open(&self, sealed: &qgateway_llm::SealedSecret) -> Result<String, qgateway_llm::SeamError> {
        if !self.0.is_open() {
            return Err(qgateway_llm::SeamError::VaultLocked);
        }
        let bytes = self
            .0
            .open(&sealed.ciphertext)
            .map_err(|error| qgateway_llm::SeamError::Other(error.to_string()))?;
        String::from_utf8(bytes)
            .map_err(|_| qgateway_llm::SeamError::Other("stored Endpoint Credential is not valid UTF-8".to_owned()))
    }

    fn is_available(&self) -> bool {
        self.0.is_open()
    }
}

// --- qgateway-mail (async seam over the application's `secrets` table) ---

impl qgateway_mail::SecretStore for VaultStore {
    fn seal<'a>(
        &'a self,
        name: &'a str,
        secret: &'a str,
    ) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>> {
        Box::pin(async move { crate::vault::seal_credential(name, secret.as_bytes()).await })
    }

    fn open<'a>(&'a self, name: &'a str) -> Pin<Box<dyn Future<Output = laravel::Result<Option<String>>> + Send + 'a>> {
        Box::pin(async move {
            let Some(bytes) = crate::vault::open_credential(name).await? else {
                return Ok(None);
            };
            let text = String::from_utf8(bytes)
                .map_err(|_| laravel::Error::msg("a stored Mailbox Credential is not valid UTF-8"))?;
            Ok(Some(text))
        })
    }

    fn forget<'a>(&'a self, name: &'a str) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>> {
        Box::pin(async move { crate::vault::forget_credential(name).await })
    }
}

// --- qgateway-proxy (async seam over the application's `secrets` table) ---

impl qgateway_proxy::SecretStore for VaultStore {
    fn seal<'a>(
        &'a self,
        name: &'a str,
        secret: &'a str,
    ) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>> {
        Box::pin(async move { crate::vault::seal_credential(name, secret.as_bytes()).await })
    }

    fn open<'a>(&'a self, name: &'a str) -> Pin<Box<dyn Future<Output = laravel::Result<Option<String>>> + Send + 'a>> {
        Box::pin(async move {
            let Some(bytes) = crate::vault::open_credential(name).await? else {
                return Ok(None);
            };
            let text = String::from_utf8(bytes)
                .map_err(|_| laravel::Error::msg("a stored Proxy Credential is not valid UTF-8"))?;
            Ok(Some(text))
        })
    }

    fn forget<'a>(&'a self, name: &'a str) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>> {
        Box::pin(async move { crate::vault::forget_credential(name).await })
    }

    fn is_noop(&self) -> bool {
        false
    }

    fn is_open(&self) -> bool {
        self.0.is_open()
    }
}

// --- qgateway-relay (async seam over the application's `secrets` table) ---

impl qgateway_relay::SecretStore for VaultStore {
    fn seal<'a>(
        &'a self,
        name: &'a str,
        secret: &'a str,
    ) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>> {
        Box::pin(async move { crate::vault::seal_credential(name, secret.as_bytes()).await })
    }

    fn open<'a>(&'a self, name: &'a str) -> Pin<Box<dyn Future<Output = laravel::Result<Option<String>>> + Send + 'a>> {
        Box::pin(async move {
            let Some(bytes) = crate::vault::open_credential(name).await? else {
                return Ok(None);
            };
            let text = String::from_utf8(bytes)
                .map_err(|_| laravel::Error::msg("a stored Relay Credential is not valid UTF-8"))?;
            Ok(Some(text))
        })
    }

    fn forget<'a>(&'a self, name: &'a str) -> Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>> {
        Box::pin(async move { crate::vault::forget_credential(name).await })
    }
}

// --- Proxy -> LLM Exit seam (DESIGN.md §2, §9) ---

/// Resolves an LLM Endpoint's configured Exit name to a Proxy's loopback
/// `socks5h://127.0.0.1:<port>` listener. Refuses unknown or disabled Exits so
/// traffic never silently falls back to a direct connection.
pub struct ProxyExit;

impl qgateway_llm::ExitDialer for ProxyExit {
    fn resolve<'a>(
        &'a self,
        exit_name: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<qgateway_llm::ExitResolution, qgateway_llm::SeamError>> + Send + 'a>> {
        Box::pin(async move {
            match qgateway_proxy::resolve_exit_listener(exit_name).await {
                Ok(Some(proxy_url)) => Ok(qgateway_llm::ExitResolution {
                    identity: format!("proxy:{exit_name}"),
                    proxy_url: Some(proxy_url),
                }),
                Ok(None) => Err(qgateway_llm::SeamError::ExitUnavailable(exit_name.to_owned())),
                Err(error) => Err(qgateway_llm::SeamError::Other(error)),
            }
        })
    }
}
