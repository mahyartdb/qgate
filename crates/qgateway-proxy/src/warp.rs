//! Cloudflare WARP identity persistence and WireGuard outbound builder
//! (DESIGN.md §11, `capabilities.toml`).
//!
//! WARP identities are persisted through the `SecretStore` seam and reloaded
//! on every start — NEVER re-registered per start!

use std::collections::HashMap;
use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::http::Method;
use laravel::http::client::Client;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::import::ImportError;
use crate::mihomo::MihomoOutbound;
use crate::seam::{ProxyService, SecretStore};

/// Secret key under which a WARP identity is sealed in `SecretStore`.
///
/// Kept distinct from `proxy.{name}` so reloading a WARP Proxy's WireGuard
/// outbound never overwrites its persisted device registration.
pub fn warp_identity_key(proxy_name: &str) -> String {
    format!("proxy.warp.{proxy_name}")
}

/// Official Cloudflare WARP WireGuard endpoints.
pub const WARP_ENDPOINTS: &[(&str, &str, u16)] = &[
    ("engage.cloudflareclient.com", "162.159.192.1", 2408),
    ("engage.cloudflareclient.com", "162.159.193.1", 2408),
    ("engage.cloudflareclient.com", "162.159.195.1", 2408),
];

/// Default Cloudflare WARP WireGuard peer public key.
pub const WARP_PEER_PUBLIC_KEY: &str = "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=";

/// Default WARP local WireGuard tunnel addresses.
pub const WARP_DEFAULT_IPV4: &str = "172.16.0.2";
pub const WARP_DEFAULT_IPV6: &str = "2606:4700:110:8a36:df92:102a:9602:fa18";

/// A persisted Cloudflare WARP WireGuard identity.
///
/// Stored sealed under `SecretStore` and reloaded on every subsequent start;
/// Qgateway never silently re-registers an existing WARP Proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarpIdentity {
    pub device_id: String,
    pub token: String,
    pub private_key: String,
    pub public_key: String,
    pub peer_public_key: String,
    pub endpoint_v4: String,
    pub endpoint_v6: String,
    pub endpoint_port: u16,
    pub client_id: String,
    pub reserved: [u8; 3],
    pub ipv4: String,
    pub ipv6: String,
    pub registered_at: String,
}

impl WarpIdentity {
    /// Decode the 3-byte WireGuard `reserved` field from the base64 `client_id`.
    pub fn reserved_from_client_id(client_id: &str) -> Result<[u8; 3], ImportError> {
        let bytes = STANDARD
            .decode(client_id.trim())
            .map_err(|_| ImportError::new("WARP identity `client_id` is not valid base64"))?;
        bytes.try_into().map_err(|v: Vec<u8>| {
            ImportError::new(format!(
                "WARP identity `client_id` must decode to 3 bytes, got {}",
                v.len()
            ))
        })
    }

    /// Validate every required field on this WARP identity.
    pub fn validate(&self) -> Result<(), ImportError> {
        for (field, value) in [
            ("device_id", &self.device_id),
            ("token", &self.token),
            ("private_key", &self.private_key),
            ("public_key", &self.public_key),
            ("peer_public_key", &self.peer_public_key),
            ("endpoint_v4", &self.endpoint_v4),
            ("client_id", &self.client_id),
            ("ipv4", &self.ipv4),
            ("registered_at", &self.registered_at),
        ] {
            if value.trim().is_empty() {
                return Err(ImportError::new(format!(
                    "WARP identity field `{field}` must not be empty"
                )));
            }
        }
        if self.endpoint_port == 0 {
            return Err(ImportError::new("WARP identity `endpoint_port` must be 1..=65535"));
        }
        self.ipv4.parse::<Ipv4Addr>().map_err(|_| {
            ImportError::new(format!(
                "WARP identity `ipv4` (`{}`) is not a valid IPv4 address",
                self.ipv4
            ))
        })?;
        let decoded_reserved = Self::reserved_from_client_id(&self.client_id)?;
        if decoded_reserved != self.reserved {
            return Err(ImportError::new("WARP identity `reserved` does not match `client_id`"));
        }
        Ok(())
    }

    /// Build a typed mihomo `wireguard` outbound from this persisted identity.
    pub fn to_outbound(
        &self,
        proxy_name: &str,
        endpoint_override: Option<&str>,
    ) -> Result<MihomoOutbound, ImportError> {
        self.validate()?;

        let (server, port) = match endpoint_override {
            Some(raw) if !raw.trim().is_empty() => {
                let trimmed = raw.trim();
                let (host, port_str) = trimmed.rsplit_once(':').ok_or_else(|| {
                    ImportError::new(format!("WARP endpoint override `{trimmed}` must be `host:port`"))
                })?;
                let parsed_port = port_str
                    .parse::<u16>()
                    .map_err(|_| ImportError::new(format!("WARP endpoint override port `{port_str}` is invalid")))?;
                if parsed_port == 0 {
                    return Err(ImportError::new("WARP endpoint override port must be 1..=65535"));
                }
                (host.to_owned(), parsed_port)
            }
            _ => (self.endpoint_v4.clone(), self.endpoint_port),
        };

        let outbound = MihomoOutbound::WireGuard {
            name: proxy_name.to_owned(),
            server,
            port,
            ip: self.ipv4.clone(),
            ipv6: if self.ipv6.trim().is_empty() {
                None
            } else {
                Some(self.ipv6.clone())
            },
            private_key: self.private_key.clone(),
            public_key: self.peer_public_key.clone(),
            pre_shared_key: None,
            reserved: Some(self.reserved),
            dns: vec!["1.1.1.1".to_owned(), "1.0.0.1".to_owned()],
            mtu: Some(1280),
            udp: true,
            dialer_proxy: None,
        };
        outbound.validate().map_err(ImportError::new)?;
        Ok(outbound)
    }
}

/// A registered WARP identity together with the plaintext device token returned
/// once upon initial registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredWarp {
    pub identity: WarpIdentity,
    /// Shown once when first registered; NEVER returned on subsequent reads.
    pub token_once: String,
}

/// Future returned by [`WarpRegistrar::register`].
pub type WarpFuture<'a> = Pin<Box<dyn Future<Output = Result<WarpIdentity, ImportError>> + Send + 'a>>;

/// Abstraction over the WARP registration API so package tests run 100% offline
/// and can assert registration is called at most once per WARP Proxy.
pub trait WarpRegistrar: Send + Sync {
    fn register<'a>(&'a self, proxy_name: &'a str) -> WarpFuture<'a>;
}

/// Deterministic offline WARP registrar used when no live Cloudflare API
/// client is wired (generates a real random Curve25519-shaped key + `getrandom`
/// device ID and reserved bytes without touching the network).
#[derive(Debug, Default)]
pub struct OfflineWarpRegistrar;

impl WarpRegistrar for OfflineWarpRegistrar {
    fn register<'a>(&'a self, _proxy_name: &'a str) -> WarpFuture<'a> {
        Box::pin(async move {
            let mut priv_raw = [0_u8; 32];
            let mut pub_raw = [0_u8; 32];
            let mut dev_raw = [0_u8; 8];
            let mut reserved = [0_u8; 3];
            getrandom::fill(&mut priv_raw)
                .map_err(|e| ImportError::new(format!("failed to generate WARP key: {e}")))?;
            getrandom::fill(&mut pub_raw)
                .map_err(|e| ImportError::new(format!("failed to generate WARP public key: {e}")))?;
            getrandom::fill(&mut dev_raw)
                .map_err(|e| ImportError::new(format!("failed to generate WARP device id: {e}")))?;
            getrandom::fill(&mut reserved)
                .map_err(|e| ImportError::new(format!("failed to generate WARP reserved bytes: {e}")))?;

            let client_id = STANDARD.encode(reserved);
            let device_id = format!("warp-{}", hex_encode(&dev_raw));
            let token = format!("warp-tok-{}", hex_encode(&priv_raw[..16]));
            let now = laravel::now().to_string();

            Ok(WarpIdentity {
                device_id,
                token,
                private_key: STANDARD.encode(priv_raw),
                public_key: STANDARD.encode(pub_raw),
                peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
                endpoint_v4: WARP_ENDPOINTS[0].1.to_owned(),
                endpoint_v6: "2606:4700:d0::a29f:c001".to_owned(),
                endpoint_port: WARP_ENDPOINTS[0].2,
                client_id,
                reserved,
                ipv4: WARP_DEFAULT_IPV4.to_owned(),
                ipv6: WARP_DEFAULT_IPV6.to_owned(),
                registered_at: now,
            })
        })
    }
}

/// Live Cloudflare WARP registrar over the public WARP client API.
///
/// Generates a fresh X25519 keypair, registers the device, and returns the
/// identity Qgateway seals in the vault. Never called twice for one Proxy.
#[derive(Debug, Clone)]
pub struct LiveWarpRegistrar {
    base_url: String,
}

impl Default for LiveWarpRegistrar {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveWarpRegistrar {
    /// The official Cloudflare WARP client API.
    pub fn new() -> Self {
        Self {
            base_url: "https://api.cloudflareclient.com/v0a2158".to_owned(),
        }
    }

    /// Override the API base URL (for a local mock in tests).
    pub fn with_base_url(base_url: &str) -> Result<Self, ImportError> {
        let url = url::Url::parse(base_url.trim()).map_err(|_| ImportError::new("WARP API base URL is not a URL"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ImportError::new("WARP API base URL must use http or https"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ImportError::new("WARP API base URL must not contain userinfo"));
        }
        Ok(Self {
            base_url: base_url.trim().trim_end_matches('/').to_owned(),
        })
    }
}

impl WarpRegistrar for LiveWarpRegistrar {
    fn register<'a>(&'a self, _proxy_name: &'a str) -> WarpFuture<'a> {
        Box::pin(async move {
            let mut private_raw = [0_u8; 32];
            getrandom::fill(&mut private_raw)
                .map_err(|e| ImportError::new(format!("failed to generate WARP key: {e}")))?;
            let secret = StaticSecret::from(private_raw);
            let public = PublicKey::from(&secret);
            let private_b64 = STANDARD.encode(private_raw);
            let public_b64 = STANDARD.encode(public.as_bytes());

            let body = serde_json::json!({
                "key": public_b64,
                "install_id": "",
                "fcm_token": "",
                "tos": system_timestamp_string(),
                "model": "PC",
                "serial_number": "",
                "locale": "en_US",
            })
            .to_string();
            let url = format!("{}/reg", self.base_url);

            let response = Client::new()
                .timeout(Duration::from_secs(30))
                .request(Method::POST, url.as_str())
                .header("CF-Client-Version", "a-6.11-2223")
                .header("User-Agent", "okhttp/3.12.1")
                .body(body, "application/json")
                .send()
                .await
                .map_err(|e| ImportError::new(format!("cloudflare WARP registration failed: {e}")))?;

            let status = response.status().as_u16();
            if !(200..=299).contains(&status) {
                let excerpt: String = response.text().chars().take(200).collect();
                return Err(ImportError::new(format!(
                    "cloudflare WARP registration failed: HTTP {status} {excerpt}"
                )));
            }
            let value: serde_json::Value = serde_json::from_slice(response.bytes())
                .map_err(|e| ImportError::new(format!("cloudflare WARP registration returned invalid JSON: {e}")))?;

            let device_id = value["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ImportError::new("WARP registration response is missing `id`"))?
                .to_owned();
            let token = value["token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ImportError::new("WARP registration response is missing `token`"))?
                .to_owned();
            let config = &value["config"];
            let client_id = config["client_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ImportError::new("WARP registration response is missing `config.client_id`"))?
                .to_owned();
            let reserved_bytes = STANDARD
                .decode(&client_id)
                .map_err(|_| ImportError::new("WARP registration returned an invalid `client_id`"))?;
            let reserved: [u8; 3] = reserved_bytes
                .try_into()
                .map_err(|_| ImportError::new("WARP registration `client_id` did not decode to 3 bytes"))?;
            let peer = config["peers"]
                .as_array()
                .and_then(|peers| peers.first())
                .ok_or_else(|| ImportError::new("WARP registration response is missing `config.peers`"))?;
            let peer_public_key = peer["public_key"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ImportError::new("WARP registration response is missing the peer public key"))?
                .to_owned();
            let endpoint = &peer["endpoint"];
            let split_endpoint = |raw: &str| -> (String, Option<u16>) {
                match raw.rsplit_once(':') {
                    Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => {
                        (host.to_owned(), port.parse::<u16>().ok())
                    }
                    _ => (raw.to_owned(), None),
                }
            };
            let raw_v4 = endpoint["v4"].as_str().filter(|s| !s.is_empty()).unwrap_or("");
            let raw_host = endpoint["host"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(WARP_ENDPOINTS[0].1);
            let (v4_host, v4_port) = split_endpoint(raw_v4);
            let (host, host_port) = split_endpoint(raw_host);
            // Prefer the peer's IP so mihomo never needs to resolve a hostname
            // before the tunnel is up; the API may append a port to `v4`.
            let endpoint_v4 = if v4_host.is_empty() { host } else { v4_host };
            let endpoint_port = endpoint["ports"]
                .as_array()
                .and_then(|ports| ports.first())
                .and_then(serde_json::Value::as_u64)
                .and_then(|port| u16::try_from(port).ok())
                .filter(|port| *port != 0)
                .or(v4_port.filter(|port| *port != 0))
                .or(host_port.filter(|port| *port != 0))
                .unwrap_or(WARP_ENDPOINTS[0].2);
            let endpoint_v6 = endpoint["v6"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("2606:4700:d0::a29f:c001")
                .to_owned();
            let addresses = &config["interface"]["addresses"];
            let ipv4 = addresses["v4"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ImportError::new("WARP registration response is missing `config.interface.addresses.v4`")
                })?
                .to_owned();
            let ipv6 = addresses["v6"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ImportError::new("WARP registration response is missing `config.interface.addresses.v6`")
                })?
                .to_owned();

            let identity = WarpIdentity {
                device_id,
                token,
                private_key: private_b64,
                public_key: public_b64,
                peer_public_key,
                endpoint_v4,
                endpoint_v6,
                endpoint_port,
                client_id,
                reserved,
                ipv4,
                ipv6,
                registered_at: system_timestamp_string(),
            };
            identity.validate()?;
            Ok(identity)
        })
    }
}

/// Persistent WARP identity manager backed by `SecretStore`.
///
/// Guarantees the core WARP invariant: `load_or_register` checks `SecretStore`
/// first and returns the persisted identity without calling the registrar; a
/// second start never registers a duplicate WARP device.
pub struct WarpStore {
    store: std::sync::Arc<dyn SecretStore>,
    registrar: Option<std::sync::Arc<dyn WarpRegistrar>>,
    /// Fallback in-memory identity store ONLY when paired with `SealsNothing`
    /// in isolated unit tests without a vault; real callers always bind a
    /// persistent `SecretStore`.
    fallback_vault: Mutex<HashMap<String, String>>,
}

impl std::fmt::Debug for WarpStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WarpStore")
    }
}

impl WarpStore {
    /// Construct a `WarpStore` with an explicitly bound [`WarpRegistrar`]
    /// (for example, [`OfflineWarpRegistrar`] or a test registrar).
    pub fn new(store: std::sync::Arc<dyn SecretStore>, registrar: std::sync::Arc<dyn WarpRegistrar>) -> Self {
        Self {
            store,
            registrar: Some(registrar),
            fallback_vault: Mutex::new(HashMap::new()),
        }
    }

    /// Construct a `WarpStore` over `store` with NO automatic registrar bound.
    ///
    /// Loading pre-registered identities works normally, while attempting to
    /// register a brand-new identity without supplying `warp_identity` fails
    /// explicitly instead of fabricating random production keys.
    pub fn over_secret_store(store: std::sync::Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            registrar: None,
            fallback_vault: Mutex::new(HashMap::new()),
        }
    }

    /// Whether this store has an explicit [`WarpRegistrar`] bound.
    pub fn has_registrar(&self) -> bool {
        self.registrar.is_some()
    }

    /// Validate and seal a pre-registered [`WarpIdentity`] directly into
    /// `SecretStore` without performing any network call.
    pub async fn save(&self, proxy_name: &str, identity: &WarpIdentity) -> Result<(), ImportError> {
        identity.validate()?;

        if self.store.is_noop() {
            return Err(ImportError::new(
                "cannot persist WARP identity: no SecretStore vault is bound (refusing to lose credentials)",
            ));
        }

        let encoded = serde_json::to_string(identity)
            .map_err(|e| ImportError::new(format!("failed to serialize WARP identity: {e}")))?;
        let key = warp_identity_key(proxy_name);
        self.store
            .seal(&key, &encoded)
            .await
            .map_err(|e| ImportError::new(format!("failed to seal WARP identity `{proxy_name}`: {e}")))
    }

    /// Load the persisted WARP identity for `proxy_name`, or register it once
    /// if and only if none exists yet and an explicit [`WarpRegistrar`] is bound.
    ///
    /// Returns `Ok((identity, registered_new))`. On every subsequent start,
    /// `registered_new` is `false` and the registrar is never called.
    pub async fn load_or_register(
        &self,
        proxy_name: &str,
        allow_unsealed_fallback: bool,
    ) -> Result<(WarpIdentity, bool), ImportError> {
        let key = warp_identity_key(proxy_name);
        let sealed = self
            .store
            .open(&key)
            .await
            .map_err(|e| ImportError::new(format!("failed to open WARP identity `{proxy_name}`: {e}")))?;

        if let Some(raw) = sealed {
            let identity: WarpIdentity = serde_json::from_str(&raw)
                .map_err(|e| ImportError::new(format!("stored WARP identity `{proxy_name}` is corrupted: {e}")))?;
            identity.validate()?;
            return Ok((identity, false));
        }

        let store_is_unbound = self.store.is_noop();
        if store_is_unbound && !allow_unsealed_fallback {
            return Err(ImportError::new(
                "cannot persist WARP identity: no SecretStore vault is bound (refusing to lose credentials)",
            ));
        }

        let Some(ref registrar) = self.registrar else {
            return Err(ImportError::new(
                "live Cloudflare WARP registration is not available offline; supply a pre-registered `warp_identity` JSON object when importing a `warp` Proxy",
            ));
        };

        let identity = registrar.register(proxy_name).await?;
        identity.validate()?;

        let encoded = serde_json::to_string(&identity)
            .map_err(|e| ImportError::new(format!("failed to serialize WARP identity: {e}")))?;

        if store_is_unbound {
            let mut guard = self
                .fallback_vault
                .lock()
                .map_err(|_| ImportError::new("WARP identity lock poisoned"))?;
            guard.insert(key, encoded);
        } else {
            self.store
                .seal(&key, &encoded)
                .await
                .map_err(|e| ImportError::new(format!("failed to seal WARP identity `{proxy_name}`: {e}")))?;
        }

        Ok((identity, true))
    }

    /// Load an existing WARP identity without registering a new one.
    pub async fn load(&self, proxy_name: &str) -> Result<Option<WarpIdentity>, ImportError> {
        let key = warp_identity_key(proxy_name);
        let raw = match self
            .store
            .open(&key)
            .await
            .map_err(|e| ImportError::new(format!("failed to open WARP identity `{proxy_name}`: {e}")))?
        {
            Some(v) => Some(v),
            None => {
                let guard = self
                    .fallback_vault
                    .lock()
                    .map_err(|_| ImportError::new("WARP identity lock poisoned"))?;
                guard.get(&key).cloned()
            }
        };

        match raw {
            Some(json) => {
                let identity: WarpIdentity = serde_json::from_str(&json)
                    .map_err(|e| ImportError::new(format!("stored WARP identity `{proxy_name}` is corrupted: {e}")))?;
                identity.validate()?;
                Ok(Some(identity))
            }
            None => Ok(None),
        }
    }

    /// Forget a persisted WARP identity (called when deleting a WARP Proxy).
    pub async fn forget(&self, proxy_name: &str) -> Result<(), ImportError> {
        let key = warp_identity_key(proxy_name);
        if !self.store.is_noop() {
            self.store
                .forget(&key)
                .await
                .map_err(|e| ImportError::new(format!("failed to remove WARP identity `{proxy_name}`: {e}")))?;
        }
        let mut guard = self
            .fallback_vault
            .lock()
            .map_err(|_| ImportError::new("WARP identity lock poisoned"))?;
        guard.remove(&key);
        Ok(())
    }
}

/// Helper to resolve or register a WARP Proxy using the container's `ProxyService`.
pub async fn ensure_warp_identity(
    service: &ProxyService,
    proxy_name: &str,
) -> Result<(WarpIdentity, bool), ImportError> {
    service.warp_store().load_or_register(proxy_name, false).await
}

/// Current UTC time as RFC 3339 text without needing an application context.
fn system_timestamp_string() -> String {
    laravel::time::Timestamp::try_from(std::time::SystemTime::now())
        .unwrap_or(laravel::time::Timestamp::UNIX_EPOCH)
        .to_string()
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
