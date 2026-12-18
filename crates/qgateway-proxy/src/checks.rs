//! Proxy Checks (GLOSSARY.md): one probe of a Proxy, with a time and an
//! outcome. Never stores a prompt, an answer, or a secret.
//!
//! A Check proves the Proxy address answers on loopback. It only ever dials
//! `127.0.0.1:<listen_port>` (C5). The Exit address is left to the spike: the
//! framework's HTTP client has no SOCKS transport, so Qgateway cannot yet ask
//! "which address does this Proxy leave from" without one.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;

/// One Check's outcome, with the time it ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub ok: bool,
    pub latency_ms: u64,
    pub error: Option<String>,
    pub checked_at: String,
}

/// What a Check needs to know about one Proxy to probe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckTarget {
    pub proxy_name: String,
    pub enabled: bool,
    pub listen_port: u16,
}

/// Why a Check did not run. Each names what the Owner can do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    #[error("Proxy `{0}` is Disabled; enable it before running a Check")]
    Disabled(String),
    #[error("Proxy `{0}` has no Proxy address yet; enable it first")]
    NoListener(String),
}

/// How a Check probes a Proxy address. Package tests supply their own so
/// nothing in CI needs a running Dependency (DESIGN.md §11).
pub trait CheckProber: Send + Sync {
    fn probe(&self, listen_port: u16) -> Pin<Box<dyn Future<Output = CheckOutcome> + Send + '_>>;
}

/// The real prober: one TCP connection to `127.0.0.1:<listen_port>`, bounded
/// by a timeout.
pub struct TcpCheckProber {
    timeout: Duration,
}

impl std::fmt::Debug for TcpCheckProber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TcpCheckProber")
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Default for TcpCheckProber {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(3),
        }
    }
}

impl TcpCheckProber {
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl CheckProber for TcpCheckProber {
    fn probe(&self, listen_port: u16) -> Pin<Box<dyn Future<Output = CheckOutcome> + Send + '_>> {
        Box::pin(async move {
            let start = Instant::now();
            // `laravel::now` reads the application clock, which tests control.
            let checked_at = laravel::now().to_string();
            let addr = SocketAddr::from(([127, 0, 0, 1], listen_port));
            let latency = |start: Instant| u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

            match tokio::time::timeout(self.timeout, TcpStream::connect(addr)).await {
                Ok(Ok(_stream)) => CheckOutcome {
                    ok: true,
                    latency_ms: latency(start),
                    error: None,
                    checked_at,
                },
                Ok(Err(error)) => CheckOutcome {
                    ok: false,
                    latency_ms: latency(start),
                    error: Some(format!(
                        "the Proxy address 127.0.0.1:{listen_port} refused the connection: {error}"
                    )),
                    checked_at,
                },
                Err(_) => CheckOutcome {
                    ok: false,
                    latency_ms: latency(start),
                    error: Some(format!(
                        "the Proxy address 127.0.0.1:{listen_port} did not answer within {}ms",
                        self.timeout.as_millis()
                    )),
                    checked_at,
                },
            }
        })
    }
}

/// Run one Check: refuse a Disabled Proxy or one with no Proxy address, then
/// probe its listener.
pub async fn run_check(target: &CheckTarget, prober: &dyn CheckProber) -> Result<CheckOutcome, CheckError> {
    if !target.enabled {
        return Err(CheckError::Disabled(target.proxy_name.clone()));
    }
    if target.listen_port == 0 {
        return Err(CheckError::NoListener(target.proxy_name.clone()));
    }
    Ok(prober.probe(target.listen_port).await)
}
