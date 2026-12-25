//! Typed mihomo configuration generator, YAML serializer, config path
//! confinement (C12), and pinned release manifest (DESIGN.md §6).
//!
//! Only typed structs are ever serialized into YAML: arbitrary user-supplied
//! YAML keys (`tun`, `dns`, `allow-lan`, `external-controller`, `bind-address`,
//! `listeners`, etc.) can never enter the generated file.
//!
//! Plaintext exception (DESIGN.md §6): mihomo reads a plaintext YAML config
//! file holding proxy credentials and the controller secret. The database
//! vault does not protect this file on disk; `write_config` confines it to the
//! proxy data folder and restricts permissions (`0700` dir, `0600` file on Unix).

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Managed port pool floor (controller + listeners).
pub const MANAGED_PORT_MIN: u16 = 41000;
/// Managed port pool ceiling.
pub const MANAGED_PORT_MAX: u16 = 49999;
/// Loopback port for mihomo's `external-controller` API.
pub const CONTROLLER_PORT: u16 = 41999;
/// First port allocatable to a Proxy listener.
pub const LISTENER_PORT_MIN: u16 = 42000;
/// Last port allocatable to a Proxy listener.
pub const LISTENER_PORT_MAX: u16 = 49999;
/// The only bind address any Dependency listener or controller may use.
pub const LOOPBACK_HOST: &str = "127.0.0.1";
/// Pinned mihomo release tag. Never `releases/latest` (DESIGN.md §6).
pub const MIHOMO_VERSION: &str = "v1.19.25";

/// One pinned mihomo binary archive for a specific platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedRelease {
    pub version: &'static str,
    pub platform: &'static str,
    pub archive: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

/// Pinned official MetaCubeX/mihomo `v1.19.25` release archives and SHA-256 digests.
///
/// Digests verified against the GitHub release assets for tag `v1.19.25`.
/// Qgateway never fetches `releases/latest` and never bundles the binary.
pub const PINNED_MIHOMO_RELEASES: &[PinnedRelease] = &[
    PinnedRelease {
        version: MIHOMO_VERSION,
        platform: "windows-x86_64",
        archive: "mihomo-windows-amd64-v1.19.25.zip",
        url: "https://github.com/MetaCubeX/mihomo/releases/download/v1.19.25/mihomo-windows-amd64-v1.19.25.zip",
        sha256: "33a4fbe6af61f200d97493688b636d17b0885a62813e8ed5ad53d5d4655a40ff",
    },
    PinnedRelease {
        version: MIHOMO_VERSION,
        platform: "linux-x86_64",
        archive: "mihomo-linux-amd64-v1.19.25.gz",
        url: "https://github.com/MetaCubeX/mihomo/releases/download/v1.19.25/mihomo-linux-amd64-v1.19.25.gz",
        sha256: "de371dac9f97acc0c1d020d1fbff9ab72ad713bbcb6dfb51bce038a5e6a5430f",
    },
    PinnedRelease {
        version: MIHOMO_VERSION,
        platform: "darwin-aarch64",
        archive: "mihomo-darwin-arm64-v1.19.25.gz",
        url: "https://github.com/MetaCubeX/mihomo/releases/download/v1.19.25/mihomo-darwin-arm64-v1.19.25.gz",
        sha256: "0478c9619d327fcb2b8e9998ac278142db931ba2087f1929a84b816a3f570836",
    },
];

/// Return all pinned mihomo releases.
pub fn pinned_mihomo_releases() -> &'static [PinnedRelease] {
    PINNED_MIHOMO_RELEASES
}

/// Look up the pinned mihomo release for a platform key (`windows-x86_64`,
/// `linux-x86_64`, `darwin-aarch64`).
pub fn pinned_release_for_platform(platform: &str) -> Option<&'static PinnedRelease> {
    PINNED_MIHOMO_RELEASES
        .iter()
        .find(|release| release.platform == platform)
}

/// Return the platform key for the host compiling this crate, if supported.
pub fn current_platform_key() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x86_64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-aarch64"
    } else {
        "unsupported"
    }
}

/// Build a pinned GitHub release download URL, rejecting `latest` or malformed tags.
pub fn pinned_download_url(version: &str, archive: &str) -> Result<String, String> {
    let valid_version = version.starts_with('v')
        && version.len() >= 2
        && version[1..].bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && !version.contains("..")
        && !version.eq_ignore_ascii_case("latest");
    if !valid_version {
        return Err(format!(
            "mihomo version `{version}` must be an explicit release tag (never `latest`)"
        ));
    }
    if archive.is_empty() || archive.contains('/') || archive.contains('\\') || archive.contains("..") {
        return Err(format!("invalid mihomo archive name `{archive}`"));
    }
    Ok(format!(
        "https://github.com/MetaCubeX/mihomo/releases/download/{version}/{archive}"
    ))
}

/// Validate a Proxy name: `[a-z0-9][a-z0-9_-]*`, max 64 characters.
pub fn validate_proxy_name(name: &str) -> Result<(), String> {
    let char_count = name.chars().count();
    if char_count == 0 || char_count > 64 {
        return Err("Proxy name must be 1 to 64 characters".to_owned());
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err("Proxy name must not be empty".to_owned());
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "Proxy name `{name}` must start with a lowercase letter or digit ([a-z0-9][a-z0-9_-]*)"
        ));
    }
    if !chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-') {
        return Err(format!(
            "Proxy name `{name}` may contain only lowercase letters, digits, `_`, and `-`"
        ));
    }
    Ok(())
}

/// Whether `port` falls inside the managed port range (`41000..=49999`).
pub fn is_managed_port(port: u16) -> bool {
    (MANAGED_PORT_MIN..=MANAGED_PORT_MAX).contains(&port)
}

/// Whether `port` falls inside the listener port range (`42000..=49999`).
pub fn is_listener_port(port: u16) -> bool {
    (LISTENER_PORT_MIN..=LISTENER_PORT_MAX).contains(&port)
}

/// Deterministically allocate the lowest unused listener port in `42000..=49999`.
pub fn allocate_listen_port(used_ports: &[u16]) -> Result<u16, String> {
    for port in LISTENER_PORT_MIN..=LISTENER_PORT_MAX {
        if !used_ports.contains(&port) {
            return Ok(port);
        }
    }
    Err(format!(
        "no free Proxy listener ports available in {LISTENER_PORT_MIN}..={LISTENER_PORT_MAX}"
    ))
}

/// Generate a random 32-character alphanumeric controller secret using `getrandom`.
pub fn generate_controller_secret() -> Result<String, String> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    // 248 = 4 * 56 avoids modulo bias across the 56-character alphabet.
    const LIMIT: u8 = 248;
    let mut buf = [0_u8; 64];
    let mut secret = String::with_capacity(32);
    while secret.len() < 32 {
        getrandom::fill(&mut buf)
            .map_err(|e| format!("failed to gather randomness for mihomo controller secret: {e}"))?;
        for &byte in &buf {
            if byte < LIMIT {
                secret.push(ALPHABET[usize::from(byte) % ALPHABET.len()] as char);
                if secret.len() == 32 {
                    break;
                }
            }
        }
    }
    Ok(secret)
}

/// A single loopback SOCKS listener exposed by mihomo for one Proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MihomoListener {
    pub name: String,
    pub kind: String,
    pub listen: String,
    pub port: u16,
    pub proxy: String,
}

/// Typed mihomo outbound proxy definition. No arbitrary user map exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum MihomoOutbound {
    #[serde(rename = "ss")]
    Shadowsocks {
        name: String,
        server: String,
        port: u16,
        cipher: String,
        password: String,
        udp: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    Vmess {
        name: String,
        server: String,
        port: u16,
        uuid: String,
        alter_id: u16,
        cipher: String,
        tls: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        servername: Option<String>,
        network: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        ws_path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ws_host: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    Vless {
        name: String,
        server: String,
        port: u16,
        uuid: String,
        tls: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        servername: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        flow: Option<String>,
        network: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        ws_path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ws_host: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reality_public_key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reality_short_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    Trojan {
        name: String,
        server: String,
        port: u16,
        password: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        sni: Option<String>,
        skip_cert_verify: bool,
        network: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        ws_path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ws_host: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    Hysteria2 {
        name: String,
        server: String,
        port: u16,
        password: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        sni: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        obfs: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        obfs_password: Option<String>,
        skip_cert_verify: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    Socks5 {
        name: String,
        server: String,
        port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        tls: bool,
        skip_cert_verify: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    Http {
        name: String,
        server: String,
        port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        tls: bool,
        skip_cert_verify: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    #[serde(rename = "wireguard")]
    WireGuard {
        name: String,
        server: String,
        port: u16,
        ip: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        ipv6: Option<String>,
        private_key: String,
        public_key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pre_shared_key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reserved: Option<[u8; 3]>,
        dns: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mtu: Option<u16>,
        udp: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
    #[serde(rename = "openvpn")]
    OpenVpn {
        name: String,
        server: String,
        port: u16,
        proto: String,
        ca: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cert: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tls_crypt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cipher: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        auth: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialer_proxy: Option<String>,
    },
}

impl MihomoOutbound {
    pub fn name(&self) -> &str {
        match self {
            Self::Shadowsocks { name, .. }
            | Self::Vmess { name, .. }
            | Self::Vless { name, .. }
            | Self::Trojan { name, .. }
            | Self::Hysteria2 { name, .. }
            | Self::Socks5 { name, .. }
            | Self::Http { name, .. }
            | Self::WireGuard { name, .. }
            | Self::OpenVpn { name, .. } => name,
        }
    }

    /// Return the `dialer-proxy` hop name, if set.
    pub fn dialer_proxy(&self) -> Option<&str> {
        match self {
            Self::Shadowsocks { dialer_proxy, .. }
            | Self::Vmess { dialer_proxy, .. }
            | Self::Vless { dialer_proxy, .. }
            | Self::Trojan { dialer_proxy, .. }
            | Self::Hysteria2 { dialer_proxy, .. }
            | Self::Socks5 { dialer_proxy, .. }
            | Self::Http { dialer_proxy, .. }
            | Self::WireGuard { dialer_proxy, .. }
            | Self::OpenVpn { dialer_proxy, .. } => dialer_proxy.as_deref(),
        }
    }

    /// Rename this outbound in place.
    pub fn set_name(&mut self, new_name: String) {
        match self {
            Self::Shadowsocks { name, .. }
            | Self::Vmess { name, .. }
            | Self::Vless { name, .. }
            | Self::Trojan { name, .. }
            | Self::Hysteria2 { name, .. }
            | Self::Socks5 { name, .. }
            | Self::Http { name, .. }
            | Self::WireGuard { name, .. }
            | Self::OpenVpn { name, .. } => *name = new_name,
        }
    }

    /// Set the `dialer-proxy` hop on this outbound.
    pub fn set_dialer_proxy(&mut self, hop: impl Into<String>) {
        let hop = Some(hop.into());
        match self {
            Self::Shadowsocks { dialer_proxy, .. }
            | Self::Vmess { dialer_proxy, .. }
            | Self::Vless { dialer_proxy, .. }
            | Self::Trojan { dialer_proxy, .. }
            | Self::Hysteria2 { dialer_proxy, .. }
            | Self::Socks5 { dialer_proxy, .. }
            | Self::Http { dialer_proxy, .. }
            | Self::WireGuard { dialer_proxy, .. }
            | Self::OpenVpn { dialer_proxy, .. } => *dialer_proxy = hop,
        }
    }

    /// Clear any `dialer-proxy` hop on this outbound.
    pub fn clear_dialer_proxy(&mut self) {
        match self {
            Self::Shadowsocks { dialer_proxy, .. }
            | Self::Vmess { dialer_proxy, .. }
            | Self::Vless { dialer_proxy, .. }
            | Self::Trojan { dialer_proxy, .. }
            | Self::Hysteria2 { dialer_proxy, .. }
            | Self::Socks5 { dialer_proxy, .. }
            | Self::Http { dialer_proxy, .. }
            | Self::WireGuard { dialer_proxy, .. }
            | Self::OpenVpn { dialer_proxy, .. } => *dialer_proxy = None,
        }
    }

    /// Return a copy with every secret credential replaced by `[redacted]`.
    pub fn redacted(&self) -> Self {
        const REDACTED: &str = "[redacted]";
        match self {
            Self::Shadowsocks {
                name,
                server,
                port,
                cipher,
                udp,
                dialer_proxy,
                ..
            } => Self::Shadowsocks {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                cipher: cipher.clone(),
                password: REDACTED.to_owned(),
                udp: *udp,
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::Vmess {
                name,
                server,
                port,
                alter_id,
                cipher,
                tls,
                servername,
                network,
                ws_path,
                ws_host,
                dialer_proxy,
                ..
            } => Self::Vmess {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                uuid: REDACTED.to_owned(),
                alter_id: *alter_id,
                cipher: cipher.clone(),
                tls: *tls,
                servername: servername.clone(),
                network: network.clone(),
                ws_path: ws_path.clone(),
                ws_host: ws_host.clone(),
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::Vless {
                name,
                server,
                port,
                tls,
                servername,
                flow,
                network,
                ws_path,
                ws_host,
                reality_public_key,
                reality_short_id,
                dialer_proxy,
                ..
            } => Self::Vless {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                uuid: REDACTED.to_owned(),
                tls: *tls,
                servername: servername.clone(),
                flow: flow.clone(),
                network: network.clone(),
                ws_path: ws_path.clone(),
                ws_host: ws_host.clone(),
                reality_public_key: reality_public_key.as_ref().map(|_| REDACTED.to_owned()),
                reality_short_id: reality_short_id.as_ref().map(|_| REDACTED.to_owned()),
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::Trojan {
                name,
                server,
                port,
                sni,
                skip_cert_verify,
                network,
                ws_path,
                ws_host,
                dialer_proxy,
                ..
            } => Self::Trojan {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                password: REDACTED.to_owned(),
                sni: sni.clone(),
                skip_cert_verify: *skip_cert_verify,
                network: network.clone(),
                ws_path: ws_path.clone(),
                ws_host: ws_host.clone(),
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::Hysteria2 {
                name,
                server,
                port,
                sni,
                obfs,
                obfs_password,
                skip_cert_verify,
                dialer_proxy,
                ..
            } => Self::Hysteria2 {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                password: REDACTED.to_owned(),
                sni: sni.clone(),
                obfs: obfs.clone(),
                obfs_password: obfs_password.as_ref().map(|_| REDACTED.to_owned()),
                skip_cert_verify: *skip_cert_verify,
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::Socks5 {
                name,
                server,
                port,
                username,
                password,
                tls,
                skip_cert_verify,
                dialer_proxy,
            } => Self::Socks5 {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                username: username.clone(),
                password: password.as_ref().map(|_| REDACTED.to_owned()),
                tls: *tls,
                skip_cert_verify: *skip_cert_verify,
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::Http {
                name,
                server,
                port,
                username,
                password,
                tls,
                skip_cert_verify,
                dialer_proxy,
            } => Self::Http {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                username: username.clone(),
                password: password.as_ref().map(|_| REDACTED.to_owned()),
                tls: *tls,
                skip_cert_verify: *skip_cert_verify,
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::WireGuard {
                name,
                server,
                port,
                ip,
                ipv6,
                reserved,
                dns,
                mtu,
                udp,
                dialer_proxy,
                ..
            } => Self::WireGuard {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                ip: ip.clone(),
                ipv6: ipv6.clone(),
                private_key: REDACTED.to_owned(),
                public_key: REDACTED.to_owned(),
                pre_shared_key: None,
                reserved: *reserved,
                dns: dns.clone(),
                mtu: *mtu,
                udp: *udp,
                dialer_proxy: dialer_proxy.clone(),
            },
            Self::OpenVpn {
                name,
                server,
                port,
                proto,
                cert,
                key,
                tls_crypt,
                cipher,
                auth,
                username,
                password,
                dialer_proxy,
                ..
            } => Self::OpenVpn {
                name: name.clone(),
                server: server.clone(),
                port: *port,
                proto: proto.clone(),
                ca: REDACTED.to_owned(),
                cert: cert.as_ref().map(|_| REDACTED.to_owned()),
                key: key.as_ref().map(|_| REDACTED.to_owned()),
                tls_crypt: tls_crypt.as_ref().map(|_| REDACTED.to_owned()),
                cipher: cipher.clone(),
                auth: auth.clone(),
                username: username.clone(),
                password: password.as_ref().map(|_| REDACTED.to_owned()),
                dialer_proxy: dialer_proxy.clone(),
            },
        }
    }

    /// Validate core invariants on this outbound (non-empty server, valid port,
    /// `skip-cert-verify: false`, and valid protocol-specific fields).
    pub fn validate(&self) -> Result<(), String> {
        let (name, server, port, dialer_proxy) = match self {
            Self::Shadowsocks {
                name,
                server,
                port,
                cipher,
                password,
                dialer_proxy,
                ..
            } => {
                if cipher.trim().is_empty() {
                    return Err(format!("Shadowsocks outbound `{name}` requires a cipher"));
                }
                if password.is_empty() {
                    return Err(format!("Shadowsocks outbound `{name}` requires a password"));
                }
                (name, server, *port, dialer_proxy)
            }
            Self::Vmess {
                name,
                server,
                port,
                uuid,
                dialer_proxy,
                ..
            }
            | Self::Vless {
                name,
                server,
                port,
                uuid,
                dialer_proxy,
                ..
            } => {
                if uuid.trim().is_empty() {
                    return Err(format!("outbound `{name}` requires a non-empty UUID"));
                }
                (name, server, *port, dialer_proxy)
            }
            Self::Trojan {
                name,
                server,
                port,
                password,
                skip_cert_verify,
                dialer_proxy,
                ..
            }
            | Self::Hysteria2 {
                name,
                server,
                port,
                password,
                skip_cert_verify,
                dialer_proxy,
                ..
            } => {
                if *skip_cert_verify {
                    return Err(format!(
                        "outbound `{name}` sets skip-cert-verify=true, which Qgateway refuses"
                    ));
                }
                if password.is_empty() {
                    return Err(format!("outbound `{name}` requires a non-empty password"));
                }
                (name, server, *port, dialer_proxy)
            }
            Self::Socks5 {
                name,
                server,
                port,
                skip_cert_verify,
                dialer_proxy,
                ..
            }
            | Self::Http {
                name,
                server,
                port,
                skip_cert_verify,
                dialer_proxy,
                ..
            } => {
                if *skip_cert_verify {
                    return Err(format!(
                        "outbound `{name}` sets skip-cert-verify=true, which Qgateway refuses"
                    ));
                }
                (name, server, *port, dialer_proxy)
            }
            Self::WireGuard {
                name,
                server,
                port,
                ip,
                private_key,
                public_key,
                dialer_proxy,
                ..
            } => {
                if private_key.trim().is_empty() || public_key.trim().is_empty() {
                    return Err(format!(
                        "WireGuard outbound `{name}` requires both private-key and public-key"
                    ));
                }
                if ip.trim().is_empty() {
                    return Err(format!("WireGuard outbound `{name}` requires a local IP"));
                }
                (name, server, *port, dialer_proxy)
            }
            Self::OpenVpn {
                name,
                server,
                port,
                proto,
                ca,
                cert,
                key,
                tls_crypt,
                cipher,
                auth,
                username,
                dialer_proxy,
                ..
            } => {
                if ca.trim().is_empty() {
                    return Err(format!("OpenVPN outbound `{name}` requires an inline CA"));
                }
                if proto != "tcp" && proto != "udp" {
                    return Err(format!(
                        "OpenVPN outbound `{name}` proto must be `tcp` or `udp`, got `{proto}`"
                    ));
                }
                if tls_crypt.as_deref().is_none_or(|value| value.trim().is_empty()) {
                    return Err(format!(
                        "OpenVPN outbound `{name}` requires an inline tls-crypt key; mihomo's OpenVPN outbound requires tls-crypt"
                    ));
                }
                if cert.is_some() != key.is_some() {
                    return Err(format!(
                        "OpenVPN outbound `{name}` must set both cert and key, or neither"
                    ));
                }
                if cert.is_none() && username.as_deref().is_none_or(|value| value.trim().is_empty()) {
                    return Err(format!(
                        "OpenVPN outbound `{name}` requires either cert and key or a username"
                    ));
                }
                if let Some(cipher) = cipher.as_deref() {
                    let upper = cipher.to_ascii_uppercase();
                    if upper != "AES-128-GCM" && upper != "AES-256-GCM" {
                        return Err(format!(
                            "OpenVPN outbound `{name}` cipher `{cipher}` is unsupported; mihomo's OpenVPN outbound supports AES-128-GCM and AES-256-GCM"
                        ));
                    }
                }
                if let Some(auth) = auth.as_deref()
                    && !auth.eq_ignore_ascii_case("SHA256")
                {
                    return Err(format!(
                        "OpenVPN outbound `{name}` auth `{auth}` is unsupported; mihomo's OpenVPN outbound supports SHA256"
                    ));
                }
                (name, server, *port, dialer_proxy)
            }
        };

        validate_proxy_name(name)?;
        if server.trim().is_empty() || server.chars().any(char::is_control) {
            return Err(format!("outbound `{name}` has an invalid server address"));
        }
        if port == 0 {
            return Err(format!("outbound `{name}` port must be between 1 and 65535"));
        }
        if let Some(hop) = dialer_proxy {
            validate_proxy_name(hop)?;
            if hop == name {
                return Err(format!("outbound `{name}` cannot dial through itself"));
            }
        }
        Ok(())
    }
}

/// Top-level typed mihomo configuration.
///
/// Hardcodes loopback-only binds (`allow-lan: false`, `bind-address: "127.0.0.1"`,
/// `external-controller: "127.0.0.1:41999"`), never emits `tun` or `dns`, and
/// enforces managed listener ports (`42000..=49999`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MihomoConfig {
    pub mixed_port: u16,
    pub allow_lan: bool,
    pub bind_address: String,
    pub external_controller: String,
    pub secret: String,
    pub skip_cert_verify: bool,
    pub listeners: Vec<MihomoListener>,
    pub proxies: Vec<MihomoOutbound>,
}

impl MihomoConfig {
    /// Build a validated loopback-only mihomo config with the given controller secret.
    pub fn new(secret: impl Into<String>) -> Result<Self, String> {
        let secret = secret.into();
        if secret.trim().len() < 16 {
            return Err("mihomo controller secret must be at least 16 characters".to_owned());
        }
        Ok(Self {
            mixed_port: 0,
            allow_lan: false,
            bind_address: LOOPBACK_HOST.to_owned(),
            external_controller: format!("{LOOPBACK_HOST}:{CONTROLLER_PORT}"),
            secret,
            skip_cert_verify: false,
            listeners: Vec::new(),
            proxies: Vec::new(),
        })
    }

    /// Add a loopback-only SOCKS listener on `port` routed to `proxy`.
    pub fn add_listener(&mut self, name: impl Into<String>, port: u16, proxy: impl Into<String>) -> Result<(), String> {
        let name = name.into();
        let proxy = proxy.into();
        validate_proxy_name(&name)?;
        if !is_listener_port(port) {
            return Err(format!(
                "listener `{name}` port {port} is outside managed listener range {LISTENER_PORT_MIN}..={LISTENER_PORT_MAX}"
            ));
        }
        if proxy.is_empty() {
            return Err(format!("listener `{name}` must reference a non-empty outbound"));
        }
        self.listeners.push(MihomoListener {
            name,
            kind: "socks".to_owned(),
            listen: LOOPBACK_HOST.to_owned(),
            port,
            proxy,
        });
        Ok(())
    }

    /// Return a reference to an outbound by name.
    pub fn outbound(&self, name: &str) -> Option<&MihomoOutbound> {
        self.proxies.iter().find(|p| p.name() == name)
    }

    /// Attach a `dialer-proxy` hop to an existing outbound by name.
    pub fn set_outbound_dialer_proxy(&mut self, name: &str, dialer_proxy: &str) -> bool {
        let Some(outbound) = self.proxies.iter_mut().find(|p| p.name() == name) else {
            return false;
        };
        match outbound {
            MihomoOutbound::Shadowsocks { dialer_proxy: d, .. }
            | MihomoOutbound::Vmess { dialer_proxy: d, .. }
            | MihomoOutbound::Vless { dialer_proxy: d, .. }
            | MihomoOutbound::Trojan { dialer_proxy: d, .. }
            | MihomoOutbound::Hysteria2 { dialer_proxy: d, .. }
            | MihomoOutbound::Socks5 { dialer_proxy: d, .. }
            | MihomoOutbound::Http { dialer_proxy: d, .. }
            | MihomoOutbound::WireGuard { dialer_proxy: d, .. }
            | MihomoOutbound::OpenVpn { dialer_proxy: d, .. } => {
                *d = Some(dialer_proxy.to_owned());
                true
            }
        }
    }

    /// Add or replace an outbound by name after validating its invariants.
    pub fn upsert_outbound(&mut self, outbound: MihomoOutbound) -> Result<(), String> {
        outbound.validate()?;
        let target = outbound.name().to_owned();
        if let Some(existing) = self.proxies.iter_mut().find(|p| p.name() == target) {
            *existing = outbound;
        } else {
            self.proxies.push(outbound);
        }
        Ok(())
    }

    /// Validate every C5 loopback and managed-port invariant.
    pub fn validate(&self) -> Result<(), String> {
        if self.mixed_port != 0 {
            return Err("mihomo mixed-port must be 0".to_owned());
        }
        if self.allow_lan {
            return Err("mihomo allow-lan must be false".to_owned());
        }
        if self.skip_cert_verify {
            return Err("mihomo skip-cert-verify must be false".to_owned());
        }
        if self.bind_address != LOOPBACK_HOST {
            return Err(format!(
                "mihomo bind-address must be `{LOOPBACK_HOST}`, got `{}`",
                self.bind_address
            ));
        }
        let expected_ctrl = format!("{LOOPBACK_HOST}:{CONTROLLER_PORT}");
        if self.external_controller != expected_ctrl {
            return Err(format!(
                "mihomo external-controller must be `{expected_ctrl}`, got `{}`",
                self.external_controller
            ));
        }
        if self.secret.trim().len() < 16 {
            return Err("mihomo controller secret must be at least 16 characters".to_owned());
        }

        let mut seen_ports = Vec::with_capacity(self.listeners.len());
        for listener in &self.listeners {
            validate_proxy_name(&listener.name)?;
            if listener.listen != LOOPBACK_HOST {
                return Err(format!(
                    "listener `{}` bind `{}` violates loopback-only rule (must be `{LOOPBACK_HOST}`)",
                    listener.name, listener.listen
                ));
            }
            if !is_listener_port(listener.port) {
                return Err(format!(
                    "listener `{}` port {} is outside managed listener range {LISTENER_PORT_MIN}..={LISTENER_PORT_MAX}",
                    listener.name, listener.port
                ));
            }
            if seen_ports.contains(&listener.port) {
                return Err(format!(
                    "duplicate listener port {} on `{}`",
                    listener.port, listener.name
                ));
            }
            seen_ports.push(listener.port);
        }

        for outbound in &self.proxies {
            outbound.validate()?;
        }

        Ok(())
    }

    /// Render the typed config to YAML for mihomo.
    pub fn to_yaml(&self) -> Result<String, String> {
        self.validate()?;
        Ok(self.render_yaml(false))
    }

    /// Render the typed config to YAML with controller secret and all proxy
    /// credentials replaced by `[redacted]` for previews and tests.
    pub fn to_redacted_yaml(&self) -> Result<String, String> {
        self.validate()?;
        Ok(self.render_yaml(true))
    }

    fn render_yaml(&self, redact: bool) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "mixed-port: {}", self.mixed_port);
        let _ = writeln!(out, "allow-lan: {}", self.allow_lan);
        let _ = writeln!(out, "bind-address: {}", yaml_quote(&self.bind_address));
        let _ = writeln!(out, "external-controller: {}", yaml_quote(&self.external_controller));
        let secret = if redact { "[redacted]" } else { &self.secret };
        let _ = writeln!(out, "secret: {}", yaml_quote(secret));
        let _ = writeln!(out, "skip-cert-verify: {}", self.skip_cert_verify);

        if self.listeners.is_empty() {
            out.push_str("listeners: []\n");
        } else {
            out.push_str("listeners:\n");
            for listener in &self.listeners {
                let _ = writeln!(out, "  - name: {}", yaml_quote(&listener.name));
                let _ = writeln!(out, "    type: {}", yaml_quote(&listener.kind));
                let _ = writeln!(out, "    listen: {}", yaml_quote(&listener.listen));
                let _ = writeln!(out, "    port: {}", listener.port);
                let _ = writeln!(out, "    proxy: {}", yaml_quote(&listener.proxy));
            }
        }

        if self.proxies.is_empty() {
            out.push_str("proxies: []\n");
        } else {
            out.push_str("proxies:\n");
            for outbound in &self.proxies {
                let item = if redact { outbound.redacted() } else { outbound.clone() };
                write_outbound_yaml(&mut out, &item);
            }
        }

        out
    }
}

fn write_outbound_yaml(out: &mut String, outbound: &MihomoOutbound) {
    match outbound {
        MihomoOutbound::Shadowsocks {
            name,
            server,
            port,
            cipher,
            password,
            udp,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"ss\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            let _ = writeln!(out, "    cipher: {}", yaml_quote(cipher));
            let _ = writeln!(out, "    password: {}", yaml_quote(password));
            let _ = writeln!(out, "    udp: {udp}");
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::Vmess {
            name,
            server,
            port,
            uuid,
            alter_id,
            cipher,
            tls,
            servername,
            network,
            ws_path,
            ws_host,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"vmess\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            let _ = writeln!(out, "    uuid: {}", yaml_quote(uuid));
            let _ = writeln!(out, "    alterId: {alter_id}");
            let _ = writeln!(out, "    cipher: {}", yaml_quote(cipher));
            let _ = writeln!(out, "    tls: {tls}");
            write_opt_str(out, "servername", servername.as_deref());
            let _ = writeln!(out, "    network: {}", yaml_quote(network));
            write_opt_str(out, "ws-path", ws_path.as_deref());
            write_opt_str(out, "ws-host", ws_host.as_deref());
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::Vless {
            name,
            server,
            port,
            uuid,
            tls,
            servername,
            flow,
            network,
            ws_path,
            ws_host,
            reality_public_key,
            reality_short_id,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"vless\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            let _ = writeln!(out, "    uuid: {}", yaml_quote(uuid));
            let _ = writeln!(out, "    tls: {tls}");
            write_opt_str(out, "servername", servername.as_deref());
            write_opt_str(out, "flow", flow.as_deref());
            let _ = writeln!(out, "    network: {}", yaml_quote(network));
            write_opt_str(out, "ws-path", ws_path.as_deref());
            write_opt_str(out, "ws-host", ws_host.as_deref());
            write_opt_str(out, "reality-public-key", reality_public_key.as_deref());
            write_opt_str(out, "reality-short-id", reality_short_id.as_deref());
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::Trojan {
            name,
            server,
            port,
            password,
            sni,
            skip_cert_verify,
            network,
            ws_path,
            ws_host,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"trojan\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            let _ = writeln!(out, "    password: {}", yaml_quote(password));
            write_opt_str(out, "sni", sni.as_deref());
            let _ = writeln!(out, "    skip-cert-verify: {skip_cert_verify}");
            let _ = writeln!(out, "    network: {}", yaml_quote(network));
            write_opt_str(out, "ws-path", ws_path.as_deref());
            write_opt_str(out, "ws-host", ws_host.as_deref());
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::Hysteria2 {
            name,
            server,
            port,
            password,
            sni,
            obfs,
            obfs_password,
            skip_cert_verify,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"hysteria2\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            let _ = writeln!(out, "    password: {}", yaml_quote(password));
            write_opt_str(out, "sni", sni.as_deref());
            write_opt_str(out, "obfs", obfs.as_deref());
            write_opt_str(out, "obfs-password", obfs_password.as_deref());
            let _ = writeln!(out, "    skip-cert-verify: {skip_cert_verify}");
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::Socks5 {
            name,
            server,
            port,
            username,
            password,
            tls,
            skip_cert_verify,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"socks5\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            write_opt_str(out, "username", username.as_deref());
            write_opt_str(out, "password", password.as_deref());
            let _ = writeln!(out, "    tls: {tls}");
            let _ = writeln!(out, "    skip-cert-verify: {skip_cert_verify}");
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::Http {
            name,
            server,
            port,
            username,
            password,
            tls,
            skip_cert_verify,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"http\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            write_opt_str(out, "username", username.as_deref());
            write_opt_str(out, "password", password.as_deref());
            let _ = writeln!(out, "    tls: {tls}");
            let _ = writeln!(out, "    skip-cert-verify: {skip_cert_verify}");
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::WireGuard {
            name,
            server,
            port,
            ip,
            ipv6,
            private_key,
            public_key,
            pre_shared_key,
            reserved,
            dns,
            mtu,
            udp,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"wireguard\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            let _ = writeln!(out, "    ip: {}", yaml_quote(ip));
            write_opt_str(out, "ipv6", ipv6.as_deref());
            let _ = writeln!(out, "    private-key: {}", yaml_quote(private_key));
            let _ = writeln!(out, "    public-key: {}", yaml_quote(public_key));
            write_opt_str(out, "pre-shared-key", pre_shared_key.as_deref());
            if let Some([r0, r1, r2]) = reserved {
                let _ = writeln!(out, "    reserved: [{r0}, {r1}, {r2}]");
            }
            if !dns.is_empty() {
                let items: Vec<String> = dns.iter().map(|d| yaml_quote(d)).collect();
                let _ = writeln!(out, "    dns: [{}]", items.join(", "));
                // Resolve names through the tunnel: a local resolver (or a
                // fake-ip TUN) hands out addresses that mean nothing to the peer.
                let _ = writeln!(out, "    remote-dns-resolve: true");
            }
            if let Some(mtu) = mtu {
                let _ = writeln!(out, "    mtu: {mtu}");
            }
            let _ = writeln!(out, "    udp: {udp}");
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
        MihomoOutbound::OpenVpn {
            name,
            server,
            port,
            proto,
            ca,
            cert,
            key,
            tls_crypt,
            cipher,
            auth,
            username,
            password,
            dialer_proxy,
        } => {
            let _ = writeln!(out, "  - name: {}", yaml_quote(name));
            let _ = writeln!(out, "    type: \"openvpn\"");
            let _ = writeln!(out, "    server: {}", yaml_quote(server));
            let _ = writeln!(out, "    port: {port}");
            let _ = writeln!(out, "    proto: {}", yaml_quote(proto));
            let _ = writeln!(out, "    ca: {}", yaml_quote(ca));
            write_opt_str(out, "cert", cert.as_deref());
            write_opt_str(out, "key", key.as_deref());
            write_opt_str(out, "tls-crypt", tls_crypt.as_deref());
            write_opt_str(out, "cipher", cipher.as_deref());
            write_opt_str(out, "auth", auth.as_deref());
            write_opt_str(out, "username", username.as_deref());
            write_opt_str(out, "password", password.as_deref());
            write_opt_str(out, "dialer-proxy", dialer_proxy.as_deref());
        }
    }
}

fn write_opt_str(out: &mut String, key: &str, value: Option<&str>) {
    if let Some(v) = value {
        let _ = writeln!(out, "    {key}: {}", yaml_quote(v));
    }
}

/// Quote any scalar string as a single-line YAML double-quoted string so
/// newlines, colons, hashes, or YAML keywords (`true`, `null`, `0.0.0.0`) can
/// never break out of their field or inject sibling YAML directives.
pub fn yaml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Confine a config filename to `base_dir` (C12).
///
/// Refuses empty names, path separators (`/`, `\`), `.` / `..`, drive colons,
/// NUL bytes, control characters, trailing dots/spaces, and Windows reserved
/// device names (`CON`, `NUL`, `PRN`, `AUX`, `COM1`..`COM9`, `LPT1`..`LPT9`)
/// so a Proxy's configuration can only ever be written directly inside its own
/// folder. When `base_dir` already exists on disk, canonicalizes both paths to
/// prove containment even against symlinks.
pub fn confine_config_path(base_dir: &Path, filename: &str) -> Result<PathBuf, String> {
    if filename.is_empty() {
        return Err("config filename must not be empty".to_owned());
    }
    if filename.contains('/')
        || filename.contains('\\')
        || filename.contains('\0')
        || filename.contains(':')
        || filename == "."
        || filename == ".."
        || filename.contains("..")
        || filename.ends_with('.')
        || filename.ends_with(' ')
        || filename.chars().any(char::is_control)
    {
        return Err(format!(
            "config filename `{filename}` escapes its Proxy folder and is refused"
        ));
    }

    let stem = filename.split('.').next().unwrap_or(filename);
    let upper = stem.to_ascii_uppercase();
    let is_reserved_device = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved_device {
        return Err(format!(
            "config filename `{filename}` uses a reserved device name and is refused"
        ));
    }

    let candidate = Path::new(filename);
    let mut components = candidate.components();
    let joined = match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) if part == filename => base_dir.join(candidate),
        _ => {
            return Err(format!(
                "config filename `{filename}` is not a plain filename inside its Proxy folder"
            ));
        }
    };

    if base_dir.exists() {
        let canonical_base = fs::canonicalize(base_dir).map_err(|e| {
            format!(
                "failed to canonicalize Proxy config folder `{}`: {e}",
                base_dir.display()
            )
        })?;
        if joined.exists() {
            let canonical_target = fs::canonicalize(&joined)
                .map_err(|e| format!("failed to canonicalize Proxy config path `{}`: {e}", joined.display()))?;
            if !canonical_target.starts_with(&canonical_base) || canonical_target == canonical_base {
                return Err(format!(
                    "config filename `{filename}` resolves outside its Proxy folder and is refused"
                ));
            }
        }
    }

    Ok(joined)
}

/// Write a generated mihomo config strictly inside `base_dir`.
///
/// Plaintext exception (DESIGN.md §6): this file holds plaintext proxy
/// credentials and the controller secret because mihomo requires them on disk.
/// On Unix, `base_dir` is created with mode `0700` and the file with `0600`.
pub fn write_config(base_dir: &Path, filename: &str, yaml: &str) -> Result<PathBuf, String> {
    let path = confine_config_path(base_dir, filename)?;

    fs::create_dir_all(base_dir)
        .map_err(|e| format!("failed to create Proxy config folder `{}`: {e}", base_dir.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(base_dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
            format!(
                "failed to set 0700 permissions on Proxy config folder `{}`: {e}",
                base_dir.display()
            )
        })?;
    }

    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }

    let mut file = options
        .open(&path)
        .map_err(|e| format!("failed to open mihomo config `{}`: {e}", path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600)).map_err(|e| {
            format!(
                "failed to set 0600 permissions on mihomo config `{}`: {e}",
                path.display()
            )
        })?;
    }

    file.write_all(yaml.as_bytes())
        .map_err(|e| format!("failed to write mihomo config `{}`: {e}", path.display()))?;
    file.sync_all()
        .map_err(|e| format!("failed to flush mihomo config `{}`: {e}", path.display()))?;

    Ok(path)
}
