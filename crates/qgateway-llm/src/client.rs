//! Per-`(endpoint_id, exit_identity)` HTTP client pool with C9 no-redirect
//! policy, per-chunk idle timeouts, optional `socks5h://` Exit proxy routing,
//! and uncompressed SSE streaming (DESIGN.md §9).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use laravel::http::client::{self, Client, StreamedResponse};
use thiserror::Error;
use url::Url;

use crate::seam::{ExitDialer, SeamError};

/// Default per-chunk idle deadline for upstream streaming requests.
pub const DEFAULT_STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Default deadline for non-streaming upstream requests.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Default TCP/TLS/SOCKS connect timeout.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Pool key: one dedicated pooled HTTP client per `(endpoint_id, exit_identity)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientPoolKey {
    pub endpoint_id: i64,
    pub exit_identity: String,
}

/// Errors produced when acquiring a pooled client or dispatching an upstream request.
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("exit resolution failed: {0}")]
    Exit(#[from] SeamError),

    #[error("invalid upstream URL: {0}")]
    InvalidUrl(String),

    #[error("invalid upstream proxy configuration: {0}")]
    InvalidProxy(String),

    #[error("upstream transport error: {0}")]
    Transport(String),
}

/// Pool of dedicated `laravel::http::client::Client` instances keyed by
/// `(endpoint_id, exit_identity)`.
///
/// Every pooled client enforces:
/// - `redirect::Policy::none()` (C9: a Credential never reaches a redirect target)
/// - `retry::never()` (Qgateway owns retry/failover policy explicitly)
/// - no automatic compression on SSE responses (`Accept-Encoding: identity` + disabled decoders)
/// - `socks5h://` proxy when an Exit is bound via [`ExitDialer`] (remote DNS)
/// - per-chunk idle timeout on streamed responses
pub struct ClientPool {
    connect_timeout: Duration,
    stream_idle_timeout: Duration,
    request_timeout: Duration,
    clients: Mutex<HashMap<ClientPoolKey, Client>>,
}

impl fmt::Debug for ClientPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.clients.lock().map(|map| map.len()).unwrap_or(0);
        f.debug_struct("ClientPool")
            .field("pooled_clients", &count)
            .field("stream_idle_timeout", &self.stream_idle_timeout)
            .finish()
    }
}

impl Default for ClientPool {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientPool {
    pub fn new() -> Self {
        Self::with_timeouts(
            DEFAULT_CONNECT_TIMEOUT,
            DEFAULT_STREAM_IDLE_TIMEOUT,
            DEFAULT_REQUEST_TIMEOUT,
        )
    }

    pub fn with_timeouts(connect_timeout: Duration, stream_idle_timeout: Duration, request_timeout: Duration) -> Self {
        Self {
            connect_timeout,
            stream_idle_timeout,
            request_timeout,
            clients: Mutex::new(HashMap::new()),
        }
    }

    pub fn stream_idle_timeout(&self) -> Duration {
        self.stream_idle_timeout
    }

    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    /// Return the pooled [`Client`] for `(endpoint_id, exit_name)`, creating it
    /// on first use with the resolved Exit proxy and C9 transport policy.
    pub fn client_for(
        &self,
        endpoint_id: i64,
        _exit_name: Option<&str>,
        resolution: crate::seam::ExitResolution,
    ) -> Result<Client, ClientError> {
        let key = ClientPoolKey {
            endpoint_id,
            exit_identity: resolution.identity,
        };

        let mut guard = self.clients.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = guard.get(&key) {
            return Ok(existing.clone());
        }

        let built = self.build_client(resolution.proxy_url.as_deref())?;
        guard.insert(key, built.clone());
        Ok(built)
    }

    fn build_client(&self, proxy_url: Option<&str>) -> Result<Client, ClientError> {
        let proxy = match proxy_url {
            Some(raw) => {
                let normalized = normalize_socks5h_url(raw)?;
                let parsed = Url::parse(&normalized)
                    .map_err(|error| ClientError::InvalidProxy(format!("invalid proxy URL: {error}")))?;
                let req_proxy = client::reqwest::Proxy::all(parsed)
                    .map_err(|error| ClientError::InvalidProxy(error.to_string()))?;
                Some(req_proxy)
            }
            None => None,
        };

        let connect_timeout = self.connect_timeout;
        let idle_timeout = self.stream_idle_timeout;

        let http_client = Client::new()
            .connect_timeout(connect_timeout)
            .timeout(idle_timeout)
            .configure_transport(move |mut transport| {
                transport = transport
                    .redirect(client::reqwest::redirect::Policy::none())
                    .retry(client::reqwest::retry::never())
                    .read_timeout(idle_timeout);
                if let Some(ref proxy) = proxy {
                    transport = transport.proxy(proxy.clone());
                }
                transport
            });

        Ok(http_client)
    }

    /// Send a non-streaming POST request to an upstream Endpoint.
    pub async fn send_json(
        &self,
        endpoint_id: i64,
        exit_name: Option<&str>,
        exit_dialer: &dyn ExitDialer,
        url: &str,
        headers: &[(&str, String)],
        body: Bytes,
    ) -> Result<client::Response, ClientError> {
        let resolution = resolve_exit(exit_name, exit_dialer).await?;
        let parsed = Url::parse(url).map_err(|error| ClientError::InvalidUrl(error.to_string()))?;
        let pooled = self.client_for(endpoint_id, exit_name, resolution)?;
        let mut pending = pooled
            .post(parsed)
            .timeout(self.request_timeout)
            .header("accept-encoding", "identity")
            .body(body, "application/json");

        for (name, value) in headers {
            pending = pending.header(name, value);
        }

        pending.await.map_err(|error| ClientError::Transport(error.to_string()))
    }

    /// Send a streaming POST request to an upstream Endpoint without requesting
    /// or accepting compressed transfer encodings on SSE streams.
    pub async fn send_stream(
        &self,
        endpoint_id: i64,
        exit_name: Option<&str>,
        exit_dialer: &dyn ExitDialer,
        url: &str,
        headers: &[(&str, String)],
        body: Bytes,
    ) -> Result<StreamedResponse, ClientError> {
        let resolution = resolve_exit(exit_name, exit_dialer).await?;
        let parsed = Url::parse(url).map_err(|error| ClientError::InvalidUrl(error.to_string()))?;
        let pooled = self.client_for(endpoint_id, exit_name, resolution)?;
        let mut pending = pooled
            .post(parsed)
            .timeout(self.stream_idle_timeout)
            .header("accept", "text/event-stream")
            .header("accept-encoding", "identity")
            .body(body, "application/json");

        for (name, value) in headers {
            pending = pending.header(name, value);
        }

        pending
            .stream()
            .await
            .map_err(|error| ClientError::Transport(error.to_string()))
    }
}

/// Resolve an optional Exit name through `exit_dialer`, or return the direct
/// resolution when no Exit is configured.
async fn resolve_exit(
    exit_name: Option<&str>,
    exit_dialer: &dyn ExitDialer,
) -> Result<crate::seam::ExitResolution, ClientError> {
    match exit_name {
        Some(name) if !name.trim().is_empty() => exit_dialer.resolve(name).await.map_err(ClientError::Exit),
        _ => Ok(crate::seam::ExitResolution {
            identity: "direct".to_owned(),
            proxy_url: None,
        }),
    }
}

/// Collect a byte stream (such as `StreamedResponse::chunks()`) into a single
/// `Bytes` buffer up to `max_bytes` to avoid unbounded memory growth on error pages.
pub async fn collect_bytes<S, E>(mut stream: S, max_bytes: usize) -> Result<Bytes, String>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: fmt::Display,
{
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| error.to_string())?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("upstream body exceeded {max_bytes} bytes"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buf))
}

/// Ensure SOCKS5 proxies always use the `socks5h://` scheme so DNS resolution
/// happens remotely through the Exit rather than leaking locally (DESIGN.md §9).
fn normalize_socks5h_url(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("socks5://") {
        return Ok(format!("socks5h://{rest}"));
    }
    if trimmed.starts_with("socks5h://") || trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Ok(trimmed.to_owned());
    }
    Err(ClientError::InvalidProxy(format!(
        "unsupported proxy scheme `{trimmed}`: expected socks5h://, socks5://, http://, or https://"
    )))
}
