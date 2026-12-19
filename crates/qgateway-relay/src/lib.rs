//! The Relays Capability (GLOSSARY.md): deploys forwarding Relays to
//! hosting accounts, each bound to an Allowlist and a Relay secret.

pub mod allowlist;
pub mod provider;
pub mod seam;
pub mod sha256;
pub mod templates;
pub mod terms;
pub mod transport;

pub use allowlist::{
    AllowlistError, GeneratedRelaySecret, Platform, generate_relay_secret, is_host_allowed, last4_chars,
    normalize_allowlist, parse_allowlist, validate_hostname, validate_relay_name, verify_relay_secret,
};
pub use provider::{DeployRelayRequest, RelayServiceProvider, RelaySummary, UpdateAllowlistRequest, handler};
pub use seam::{DeployError, DeployOutcome, DeployTransport, DeploysNowhere, RelayService, SealsNothing, SecretStore};
pub use templates::{SECRET_HEADER, TARGET_HEADER, cloudflare_worker, netlify_edge, script_for, vercel_edge};
pub use terms::{TermsWarning, terms_warning};
pub use transport::HttpDeployTransport;

laravel::db::migrations!(pub fn migrations = "migrations");
