//! The Proxies Capability (GLOSSARY.md): one engine, one loopback
//! listener per Proxy, Subscriptions, Checks and the imports.

pub mod checks;
pub mod import;
pub mod mihomo;
pub mod provider;
pub mod psiphon;
pub mod seam;
pub mod sha256;
pub mod supervisor;
pub mod warp;

pub use checks::{CheckError, CheckOutcome, CheckProber, CheckTarget, TcpCheckProber, run_check};
pub use import::{
    ImportError, OPENVPN_ALLOWED_DIRECTIVES, OPENVPN_EXTERNAL_FILE_DIRECTIVES, OPENVPN_REFUSED_DIRECTIVES,
    OpenVpnCredentials, ParsedImport, ProxyKind, StoredProxyConfig, check_chain_cycle, parse_openvpn, parse_proxy_url,
    parse_share_link, parse_subscription_links, parse_wireguard_conf, validate_two_hop_chain,
};
pub use mihomo::{
    CONTROLLER_PORT, LISTENER_PORT_MAX, LISTENER_PORT_MIN, LOOPBACK_HOST, MANAGED_PORT_MAX, MANAGED_PORT_MIN,
    MIHOMO_VERSION, MihomoConfig, MihomoListener, MihomoOutbound, PINNED_MIHOMO_RELEASES, PinnedRelease,
    allocate_listen_port, confine_config_path, current_platform_key, generate_controller_secret, is_listener_port,
    is_managed_port, pinned_download_url, pinned_mihomo_releases, pinned_release_for_platform, validate_proxy_name,
    write_config, yaml_quote,
};
pub use provider::{ProxyNotFound, ProxyServiceProvider, SubscriptionNotFound};
pub use psiphon::{
    PLACEHOLDER_MARKERS, PUBLIC_TEST_PLACEHOLDER_LABEL, PsiphonConfig, build_psiphon_args,
    public_test_placeholder_config, uses_public_placeholders, validate_psiphon_config, write_psiphon_config,
};
pub use seam::{
    MIHOMO_CONTROLLER_SECRET_KEY, ProxyService, SealsNothing, SecretStore, proxy_secret_key, resolve_exit_listener,
};
pub use sha256::{digests_equal, sha256, sha256_hex, verify_sha256_file};
pub use supervisor::{ChildSpec, ProcessSnapshot, ProcessState, RestartPolicy, Supervisor, SupervisorTickReport};
pub use warp::{
    LiveWarpRegistrar, OfflineWarpRegistrar, RegisteredWarp, WARP_DEFAULT_IPV4, WARP_DEFAULT_IPV6, WARP_ENDPOINTS,
    WARP_PEER_PUBLIC_KEY, WarpFuture, WarpIdentity, WarpRegistrar, WarpStore, ensure_warp_identity, warp_identity_key,
};

laravel::db::migrations!(fn proxy_migrations = "migrations");

/// Every Migration this crate ships, for the application to run beside its own
/// (DESIGN.md §10) and for package tests to run against a temporary database.
pub fn migrations() -> laravel::db::Migrations {
    proxy_migrations()
}
