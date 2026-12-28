//! Importers for Proxies (DESIGN.md §6): share links, WireGuard `.conf`,
//! proxy URLs, OpenVPN `.ovpn` files (strict directive allowlist), and 2-hop
//! chain validation.
//!
//! Every parser returns typed [`MihomoOutbound`] variants and rejects unsafe
//! directives, external file paths, malformed inputs, or invalid chains with a
//! clear 422 [`ImportError`] naming what failed.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::mihomo::{MihomoOutbound, validate_proxy_name};

/// A 422 Failure returned when an imported Proxy config, share link, `.ovpn`
/// file, or chain fails validation (DESIGN.md §3).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, laravel::errors::Status)]
#[status(422)]
#[error("{message}")]
pub struct ImportError {
    pub message: String,
}

impl ImportError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Kind of Proxy as stored in `proxies.kind` and reported on `GET /api/proxy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyKind {
    ShareLink,
    WireGuard,
    ProxyUrl,
    OpenVpn,
    Psiphon,
    Warp,
    Chain,
}

impl ProxyKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShareLink => "share_link",
            Self::WireGuard => "wireguard",
            Self::ProxyUrl => "proxy_url",
            Self::OpenVpn => "openvpn",
            Self::Psiphon => "psiphon",
            Self::Warp => "warp",
            Self::Chain => "chain",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ImportError> {
        match raw {
            "share_link" => Ok(Self::ShareLink),
            "wireguard" => Ok(Self::WireGuard),
            "proxy_url" => Ok(Self::ProxyUrl),
            "openvpn" => Ok(Self::OpenVpn),
            "psiphon" => Ok(Self::Psiphon),
            "warp" => Ok(Self::Warp),
            "chain" => Ok(Self::Chain),
            other => Err(ImportError::new(format!("unsupported Proxy kind `{other}`"))),
        }
    }
}

/// Typed payload serialized and sealed through `SecretStore` in `proxies.config_sealed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredProxyConfig {
    Mihomo {
        outbound: Box<MihomoOutbound>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_hop: Option<String>,
    },
    Psiphon {
        binary_path: String,
        config_json: String,
        region: String,
        uses_public_placeholders: bool,
    },
    Warp {
        identity_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint_override: Option<String>,
    },
}

impl StoredProxyConfig {
    pub fn kind(&self) -> ProxyKind {
        match self {
            Self::Mihomo { outbound, upstream_hop } => {
                if upstream_hop.is_some() || outbound.dialer_proxy().is_some() {
                    ProxyKind::Chain
                } else {
                    match outbound.as_ref() {
                        MihomoOutbound::WireGuard { .. } => ProxyKind::WireGuard,
                        MihomoOutbound::Socks5 { .. } | MihomoOutbound::Http { .. } => ProxyKind::ProxyUrl,
                        MihomoOutbound::OpenVpn { .. } => ProxyKind::OpenVpn,
                        _ => ProxyKind::ShareLink,
                    }
                }
            }
            Self::Psiphon { .. } => ProxyKind::Psiphon,
            Self::Warp { .. } => ProxyKind::Warp,
        }
    }

    pub fn to_sealed_json(&self) -> Result<String, ImportError> {
        serde_json::to_string(self).map_err(|e| ImportError::new(format!("failed to serialize Proxy config: {e}")))
    }

    pub fn from_sealed_json(raw: &str) -> Result<Self, ImportError> {
        serde_json::from_str(raw).map_err(|e| ImportError::new(format!("stored Proxy config is unreadable: {e}")))
    }
}

/// Result of parsing a single Proxy import payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedImport {
    pub kind: ProxyKind,
    pub outbound: MihomoOutbound,
    pub suggested_name: Option<String>,
}

/// Parse any supported share link (`ss://`, `vmess://`, `vless://`, `trojan://`,
/// `hysteria2://`, `hy2://`, `socks5://`, `socks5h://`, `http://`, `https://`).
pub fn parse_share_link(name: &str, raw: &str) -> Result<ParsedImport, ImportError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ImportError::new("share link must not be empty"));
    }

    let lower = trimmed.to_ascii_lowercase();
    let (kind, outbound, suggested_name) = if lower.starts_with("ss://") {
        let (outbound, label) = parse_ss(name, trimmed)?;
        (ProxyKind::ShareLink, outbound, label)
    } else if lower.starts_with("vmess://") {
        let (outbound, label) = parse_vmess(name, trimmed)?;
        (ProxyKind::ShareLink, outbound, label)
    } else if lower.starts_with("vless://") {
        let (outbound, label) = parse_vless(name, trimmed)?;
        (ProxyKind::ShareLink, outbound, label)
    } else if lower.starts_with("trojan://") {
        let (outbound, label) = parse_trojan(name, trimmed)?;
        (ProxyKind::ShareLink, outbound, label)
    } else if lower.starts_with("hysteria2://") || lower.starts_with("hy2://") {
        let (outbound, label) = parse_hysteria2(name, trimmed)?;
        (ProxyKind::ShareLink, outbound, label)
    } else if lower.starts_with("socks5://")
        || lower.starts_with("socks5h://")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
    {
        let (outbound, label) = parse_proxy_url(name, trimmed)?;
        (ProxyKind::ProxyUrl, outbound, label)
    } else {
        let scheme = trimmed.split("://").next().unwrap_or("<none>");
        return Err(ImportError::new(format!(
            "unsupported share link scheme `{scheme}` (expected ss, vmess, vless, trojan, hysteria2, hy2, socks5, http, or https)"
        )));
    };

    outbound.validate().map_err(ImportError::new)?;
    Ok(ParsedImport {
        kind,
        outbound,
        suggested_name,
    })
}

/// Parse a subscription body (either base64-encoded lines or plain newline-separated share links).
pub fn parse_subscription_links(body: &str) -> Result<Vec<String>, ImportError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(ImportError::new("subscription body is empty"));
    }

    let decoded_text = if !trimmed.contains("://") && !trimmed.contains('\n') {
        decode_base64_any(trimmed).and_then(|bytes| String::from_utf8(bytes).ok())
    } else {
        None
    };

    let text = decoded_text.as_deref().unwrap_or(trimmed);
    let links: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect();

    if links.is_empty() {
        return Err(ImportError::new("subscription contains no share links"));
    }
    Ok(links)
}

/// Parse a proxy URL (`http://`, `https://`, `socks5://`, `socks5h://`).
pub fn parse_proxy_url(name: &str, raw: &str) -> Result<(MihomoOutbound, Option<String>), ImportError> {
    let trimmed = raw.trim();
    let url = Url::parse(trimmed).map_err(|e| ImportError::new(format!("invalid proxy URL `{trimmed}`: {e}")))?;

    let scheme = url.scheme();
    if !matches!(scheme, "http" | "https" | "socks5" | "socks5h") {
        return Err(ImportError::new(format!(
            "unsupported proxy URL scheme `{scheme}` (expected http, https, socks5, or socks5h)"
        )));
    }

    let server = extract_host(&url, "proxy URL")?;
    let port = extract_port(&url, "proxy URL")?;

    let username = if url.username().is_empty() {
        None
    } else {
        Some(percent_decode(url.username(), "username")?)
    };
    let password = match url.password() {
        Some(p) if !p.is_empty() => Some(percent_decode(p, "password")?),
        _ => None,
    };

    let tls = scheme == "https";
    let suggested = fragment_label(&url);

    let outbound = if scheme == "http" || scheme == "https" {
        MihomoOutbound::Http {
            name: name.to_owned(),
            server,
            port,
            username,
            password,
            tls,
            skip_cert_verify: false,
            dialer_proxy: None,
        }
    } else {
        MihomoOutbound::Socks5 {
            name: name.to_owned(),
            server,
            port,
            username,
            password,
            tls: false,
            skip_cert_verify: false,
            dialer_proxy: None,
        }
    };

    outbound.validate().map_err(ImportError::new)?;
    Ok((outbound, suggested))
}

fn parse_ss(name: &str, raw: &str) -> Result<(MihomoOutbound, Option<String>), ImportError> {
    let body = &raw[5..];
    let (without_frag, fragment) = match body.split_once('#') {
        Some((left, right)) => (left, percent_decode(right, "fragment").ok()),
        None => (body, None),
    };

    let (main_part, query) = match without_frag.split_once('?') {
        Some((left, right)) => (left, Some(right)),
        None => (without_frag, None),
    };

    if let Some(q) = query {
        for (k, _) in url::form_urlencoded::parse(q.as_bytes()) {
            if k.eq_ignore_ascii_case("plugin") {
                return Err(ImportError::new(
                    "Shadowsocks `plugin` directive is refused (external plugins execute arbitrary commands)",
                ));
            }
        }
    }

    let decoded = if let Some(at_idx) = main_part.rfind('@') {
        let userinfo = &main_part[..at_idx];
        let host_port = &main_part[at_idx + 1..];
        let (method, password) = decode_ss_credentials(userinfo)?;
        let (server, port) = parse_host_port(host_port, "ss://")?;
        (method, password, server, port)
    } else {
        // Legacy base64 form: ss://BASE64(method:password@host:port)
        let bytes = decode_base64_any(main_part)
            .ok_or_else(|| ImportError::new("invalid legacy `ss://` link: base64 payload could not be decoded"))?;
        let legacy = String::from_utf8(bytes)
            .map_err(|_| ImportError::new("invalid legacy `ss://` link: decoded payload is not UTF-8"))?;
        let (userinfo, host_port) = legacy
            .rsplit_once('@')
            .ok_or_else(|| ImportError::new("invalid legacy `ss://` link: missing `@` separator"))?;
        let (method, password) = userinfo
            .split_once(':')
            .ok_or_else(|| ImportError::new("invalid legacy `ss://` link: missing `method:password` separator"))?;
        if method.is_empty() || password.is_empty() {
            return Err(ImportError::new(
                "invalid legacy `ss://` link: cipher and password must not be empty",
            ));
        }
        let (server, port) = parse_host_port(host_port, "ss://")?;
        (method.to_owned(), password.to_owned(), server, port)
    };

    let (cipher, password, server, port) = decoded;
    Ok((
        MihomoOutbound::Shadowsocks {
            name: name.to_owned(),
            server,
            port,
            cipher,
            password,
            udp: true,
            dialer_proxy: None,
        },
        fragment.filter(|s| !s.is_empty()),
    ))
}

fn decode_ss_credentials(userinfo: &str) -> Result<(String, String), ImportError> {
    if let Some((method, password)) = userinfo.split_once(':') {
        let method = percent_decode(method, "ss cipher")?;
        let password = percent_decode(password, "ss password")?;
        if method.is_empty() || password.is_empty() {
            return Err(ImportError::new(
                "invalid `ss://` link: cipher and password must not be empty",
            ));
        }
        return Ok((method, password));
    }

    let bytes = decode_base64_any(userinfo).ok_or_else(|| {
        ImportError::new("invalid SIP002 `ss://` link: userinfo is neither `method:password` nor valid base64")
    })?;
    let decoded = String::from_utf8(bytes)
        .map_err(|_| ImportError::new("invalid SIP002 `ss://` link: decoded userinfo is not UTF-8"))?;
    let (method, password) = decoded
        .split_once(':')
        .ok_or_else(|| ImportError::new("invalid SIP002 `ss://` link: decoded userinfo missing `:`"))?;
    if method.is_empty() || password.is_empty() {
        return Err(ImportError::new(
            "invalid SIP002 `ss://` link: cipher and password must not be empty",
        ));
    }
    Ok((method.to_owned(), password.to_owned()))
}

fn parse_vmess(name: &str, raw: &str) -> Result<(MihomoOutbound, Option<String>), ImportError> {
    let body = raw[8..].split('#').next().unwrap_or("").trim();
    let bytes = decode_base64_any(body)
        .ok_or_else(|| ImportError::new("invalid `vmess://` link: payload is not valid base64"))?;
    let json_text = String::from_utf8(bytes)
        .map_err(|_| ImportError::new("invalid `vmess://` link: decoded payload is not UTF-8"))?;
    let obj: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&json_text)
        .map_err(|e| ImportError::new(format!("invalid `vmess://` JSON payload: {e}")))?;

    let server = json_str(&obj, "add")
        .ok_or_else(|| ImportError::new("invalid `vmess://` link: missing `add` (server)"))?
        .trim_matches(|c| c == '[' || c == ']')
        .to_owned();
    if server.is_empty() {
        return Err(ImportError::new("invalid `vmess://` link: empty `add` (server)"));
    }

    let port =
        json_u16(&obj, "port").ok_or_else(|| ImportError::new("invalid `vmess://` link: missing or invalid `port`"))?;
    if port == 0 {
        return Err(ImportError::new("invalid `vmess://` link: `port` must be 1..=65535"));
    }

    let uuid = json_str(&obj, "id")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ImportError::new("invalid `vmess://` link: missing `id` (UUID)"))?
        .to_owned();

    let alter_id = json_u16(&obj, "aid").unwrap_or(0);
    let cipher = json_str(&obj, "scy")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("auto")
        .to_owned();

    let tls = json_str(&obj, "tls").is_some_and(|v| v.eq_ignore_ascii_case("tls"));
    let servername = json_str(&obj, "sni")
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned);

    let network = json_str(&obj, "net")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("tcp")
        .to_ascii_lowercase();

    let (ws_path, ws_host) = if network == "ws" {
        (
            json_str(&obj, "path")
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned),
            json_str(&obj, "host")
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned),
        )
    } else {
        (None, None)
    };

    let suggested = json_str(&obj, "ps")
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned);

    Ok((
        MihomoOutbound::Vmess {
            name: name.to_owned(),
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
            dialer_proxy: None,
        },
        suggested,
    ))
}

fn parse_vless(name: &str, raw: &str) -> Result<(MihomoOutbound, Option<String>), ImportError> {
    let url = Url::parse(raw).map_err(|e| ImportError::new(format!("invalid `vless://` link: {e}")))?;
    let server = extract_host(&url, "vless://")?;
    let port = extract_port(&url, "vless://")?;
    let uuid = percent_decode(url.username(), "vless UUID")?;
    if uuid.trim().is_empty() {
        return Err(ImportError::new("invalid `vless://` link: missing UUID"));
    }

    let mut security = String::new();
    let mut servername = None;
    let mut flow = None;
    let mut network = "tcp".to_owned();
    let mut ws_path = None;
    let mut ws_host = None;
    let mut reality_public_key = None;
    let mut reality_short_id = None;

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "security" => security = v.to_ascii_lowercase(),
            "sni" if !v.is_empty() => servername = Some(v.into_owned()),
            "flow" if !v.is_empty() => flow = Some(v.into_owned()),
            "type" if !v.is_empty() => network = v.to_ascii_lowercase(),
            "path" if !v.is_empty() => ws_path = Some(v.into_owned()),
            "host" if !v.is_empty() => ws_host = Some(v.into_owned()),
            "pbk" if !v.is_empty() => reality_public_key = Some(v.into_owned()),
            "sid" if !v.is_empty() => reality_short_id = Some(v.into_owned()),
            _ => {}
        }
    }

    let tls = match security.as_str() {
        "" | "none" => false,
        "tls" | "reality" => true,
        other => {
            return Err(ImportError::new(format!(
                "unsupported `vless://` security mode `{other}`"
            )));
        }
    };

    if network != "ws" {
        ws_path = None;
        ws_host = None;
    }

    Ok((
        MihomoOutbound::Vless {
            name: name.to_owned(),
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
            dialer_proxy: None,
        },
        fragment_label(&url),
    ))
}

fn parse_trojan(name: &str, raw: &str) -> Result<(MihomoOutbound, Option<String>), ImportError> {
    let url = Url::parse(raw).map_err(|e| ImportError::new(format!("invalid `trojan://` link: {e}")))?;
    let server = extract_host(&url, "trojan://")?;
    let port = extract_port(&url, "trojan://")?;
    let password = percent_decode(url.username(), "trojan password")?;
    if password.is_empty() {
        return Err(ImportError::new("invalid `trojan://` link: missing password"));
    }

    let mut sni = None;
    let mut network = "tcp".to_owned();
    let mut ws_path = None;
    let mut ws_host = None;

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "sni" | "peer" if !v.is_empty() => sni = Some(v.into_owned()),
            "type" if !v.is_empty() => network = v.to_ascii_lowercase(),
            "path" if !v.is_empty() => ws_path = Some(v.into_owned()),
            "host" if !v.is_empty() => ws_host = Some(v.into_owned()),
            _ => {}
        }
    }

    if network != "ws" {
        ws_path = None;
        ws_host = None;
    }

    Ok((
        MihomoOutbound::Trojan {
            name: name.to_owned(),
            server,
            port,
            password,
            sni,
            // Qgateway never allows skip-cert-verify: true.
            skip_cert_verify: false,
            network,
            ws_path,
            ws_host,
            dialer_proxy: None,
        },
        fragment_label(&url),
    ))
}

fn parse_hysteria2(name: &str, raw: &str) -> Result<(MihomoOutbound, Option<String>), ImportError> {
    let url = Url::parse(raw).map_err(|e| ImportError::new(format!("invalid `hysteria2://` link: {e}")))?;
    let server = extract_host(&url, "hysteria2://")?;
    let port = extract_port(&url, "hysteria2://")?;

    let mut password = if !url.username().is_empty() {
        percent_decode(url.username(), "hysteria2 password")?
    } else {
        String::new()
    };

    let mut sni = None;
    let mut obfs = None;
    let mut obfs_password = None;

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "sni" if !v.is_empty() => sni = Some(v.into_owned()),
            "obfs" if !v.is_empty() => obfs = Some(v.into_owned()),
            "obfs-password" if !v.is_empty() => obfs_password = Some(v.into_owned()),
            "auth" if password.is_empty() && !v.is_empty() => password = v.into_owned(),
            _ => {}
        }
    }

    if password.is_empty() {
        return Err(ImportError::new(
            "invalid `hysteria2://` link: missing authentication password",
        ));
    }

    Ok((
        MihomoOutbound::Hysteria2 {
            name: name.to_owned(),
            server,
            port,
            password,
            sni,
            obfs,
            obfs_password,
            // Qgateway never allows skip-cert-verify: true.
            skip_cert_verify: false,
            dialer_proxy: None,
        },
        fragment_label(&url),
    ))
}

/// Parse a WireGuard `.conf` file (`[Interface]` + `[Peer]`) into a mihomo
/// `wireguard` outbound.
pub fn parse_wireguard_conf(name: &str, conf: &str) -> Result<MihomoOutbound, ImportError> {
    validate_proxy_name(name).map_err(ImportError::new)?;

    #[derive(Default)]
    struct InterfaceSection {
        private_key: Option<String>,
        address: Vec<String>,
        dns: Vec<String>,
        mtu: Option<String>,
    }

    #[derive(Default)]
    struct PeerSection {
        public_key: Option<String>,
        preshared_key: Option<String>,
        endpoint: Option<String>,
        allowed_ips: Option<String>,
        reserved: Option<String>,
    }

    enum Section {
        None,
        Interface,
        Peer,
    }

    let mut current = Section::None;
    let mut iface = InterfaceSection::default();
    let mut peer = PeerSection::default();

    for (idx, raw_line) in conf.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = line[1..line.len() - 1].trim();
            current = match header.to_ascii_lowercase().as_str() {
                "interface" => Section::Interface,
                "peer" => Section::Peer,
                other => {
                    return Err(ImportError::new(format!(
                        "WireGuard .conf line {line_no}: unsupported section `[{other}]`"
                    )));
                }
            };
            continue;
        }

        let Some((k, v)) = line.split_once('=') else {
            return Err(ImportError::new(format!(
                "WireGuard .conf line {line_no}: expected `Key = Value`"
            )));
        };
        let key = k.trim();
        let value = v.trim();
        if value.is_empty() {
            return Err(ImportError::new(format!(
                "WireGuard .conf line {line_no}: `{key}` must not be empty"
            )));
        }

        match current {
            Section::Interface => match key.to_ascii_lowercase().as_str() {
                "privatekey" => iface.private_key = Some(value.to_owned()),
                "address" => iface.address.push(value.to_owned()),
                "dns" => iface.dns.push(value.to_owned()),
                "mtu" => iface.mtu = Some(value.to_owned()),
                "listenport" | "fwmark" | "table" | "preup" | "postup" | "predown" | "postdown" => {
                    if matches!(
                        key.to_ascii_lowercase().as_str(),
                        "preup" | "postup" | "predown" | "postdown"
                    ) {
                        return Err(ImportError::new(format!(
                            "WireGuard .conf line {line_no}: hook directive `{key}` is refused"
                        )));
                    }
                }
                other => {
                    return Err(ImportError::new(format!(
                        "WireGuard .conf line {line_no}: unsupported `[Interface]` directive `{other}`"
                    )));
                }
            },
            Section::Peer => match key.to_ascii_lowercase().as_str() {
                "publickey" => peer.public_key = Some(value.to_owned()),
                "presharedkey" => peer.preshared_key = Some(value.to_owned()),
                "endpoint" => peer.endpoint = Some(value.to_owned()),
                "allowedips" => peer.allowed_ips = Some(value.to_owned()),
                "reserved" => peer.reserved = Some(value.to_owned()),
                "persistentkeepalive" => {}
                other => {
                    return Err(ImportError::new(format!(
                        "WireGuard .conf line {line_no}: unsupported `[Peer]` directive `{other}`"
                    )));
                }
            },
            Section::None => {
                return Err(ImportError::new(format!(
                    "WireGuard .conf line {line_no}: directive `{key}` appeared before `[Interface]`"
                )));
            }
        }
    }

    let private_key = iface
        .private_key
        .ok_or_else(|| ImportError::new("WireGuard .conf missing `[Interface] PrivateKey`"))?;
    if iface.address.is_empty() {
        return Err(ImportError::new("WireGuard .conf missing `[Interface] Address`"));
    }
    let public_key = peer
        .public_key
        .ok_or_else(|| ImportError::new("WireGuard .conf missing `[Peer] PublicKey`"))?;
    let endpoint_raw = peer
        .endpoint
        .ok_or_else(|| ImportError::new("WireGuard .conf missing `[Peer] Endpoint`"))?;

    let mut ipv4 = None;
    let mut ipv6 = None;
    for part in iface
        .address
        .iter()
        .flat_map(|raw| raw.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ip_str = part.split('/').next().unwrap_or(part).trim();
        match ip_str.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) if ipv4.is_none() => ipv4 = Some(v4.to_string()),
            Ok(IpAddr::V6(v6)) if ipv6.is_none() => ipv6 = Some(v6.to_string()),
            Ok(_) => {}
            Err(_) => {
                return Err(ImportError::new(format!(
                    "WireGuard .conf has invalid interface Address `{part}`"
                )));
            }
        }
    }
    let ip =
        ipv4.ok_or_else(|| ImportError::new("WireGuard .conf `[Interface] Address` must include an IPv4 address"))?;

    let mut dns = Vec::new();
    for entry in iface
        .dns
        .iter()
        .flat_map(|raw| raw.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if entry.parse::<IpAddr>().is_err() {
            return Err(ImportError::new(format!(
                "WireGuard .conf has invalid DNS address `{entry}`"
            )));
        }
        dns.push(entry.to_owned());
    }

    let mtu = match iface.mtu {
        Some(raw_mtu) => {
            let parsed = raw_mtu
                .parse::<u16>()
                .map_err(|_| ImportError::new(format!("WireGuard .conf has invalid MTU `{raw_mtu}`")))?;
            if parsed < 576 {
                return Err(ImportError::new(format!(
                    "WireGuard .conf MTU {parsed} is below minimum 576"
                )));
            }
            Some(parsed)
        }
        None => None,
    };

    let (server, port) = parse_host_port(&endpoint_raw, "WireGuard Endpoint")?;

    if let Some(allowed_raw) = peer.allowed_ips {
        for cidr in allowed_raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            cidr.parse::<IpNet>().map_err(|_| {
                ImportError::new(format!(
                    "WireGuard .conf has invalid `[Peer] AllowedIPs` entry `{cidr}`"
                ))
            })?;
        }
    }

    let reserved = match peer.reserved {
        Some(raw_res) => Some(parse_wg_reserved(&raw_res)?),
        None => None,
    };

    let outbound = MihomoOutbound::WireGuard {
        name: name.to_owned(),
        server,
        port,
        ip,
        ipv6,
        private_key,
        public_key,
        pre_shared_key: peer.preshared_key,
        reserved,
        dns,
        mtu,
        udp: true,
        dialer_proxy: None,
    };
    outbound.validate().map_err(ImportError::new)?;
    Ok(outbound)
}

fn parse_wg_reserved(raw: &str) -> Result<[u8; 3], ImportError> {
    let trimmed = raw.trim().trim_matches(|c| c == '[' || c == ']');
    if trimmed.contains(',') {
        let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if parts.len() != 3 {
            return Err(ImportError::new(
                "WireGuard `Reserved` must contain exactly 3 byte values",
            ));
        }
        let mut out = [0_u8; 3];
        for (i, p) in parts.iter().enumerate() {
            out[i] = p
                .parse::<u8>()
                .map_err(|_| ImportError::new(format!("WireGuard `Reserved` byte `{p}` must be 0..=255")))?;
        }
        return Ok(out);
    }

    let bytes = decode_base64_any(trimmed)
        .ok_or_else(|| ImportError::new("WireGuard `Reserved` must be 3 comma-separated bytes or 3-byte base64"))?;
    let arr: [u8; 3] = bytes.try_into().map_err(|v: Vec<u8>| {
        ImportError::new(format!(
            "WireGuard `Reserved` base64 must decode to 3 bytes, got {}",
            v.len()
        ))
    })?;
    Ok(arr)
}

/// Directives explicitly refused in `.ovpn` files because they execute commands,
/// open management interfaces, or write arbitrary files.
pub const OPENVPN_REFUSED_DIRECTIVES: &[&str] = &[
    "up",
    "down",
    "route-up",
    "route-pre-down",
    "ipchange",
    "script-security",
    "plugin",
    "management",
    "log",
    "status",
    "client-connect",
    "client-disconnect",
    "learn-address",
    "tls-verify",
    "auth-user-pass-verify",
    "daemon",
    "writepid",
    "setenv",
];

/// Directives that point to external files and are refused when given a path.
pub const OPENVPN_EXTERNAL_FILE_DIRECTIVES: &[&str] = &[
    "ca",
    "cert",
    "key",
    "tls-auth",
    "tls-crypt",
    "pkcs12",
    "crl-verify",
    "dh",
    "extra-certs",
    "askpass",
    "config",
];

/// Safe OpenVPN directives accepted by Qgateway's allowlist parser.
pub const OPENVPN_ALLOWED_DIRECTIVES: &[&str] = &[
    "client",
    "tls-client",
    "dev",
    "dev-type",
    "proto",
    "remote",
    "resolv-retry",
    "nobind",
    "persist-key",
    "persist-tun",
    "remote-cert-tls",
    "key-direction",
    "cipher",
    "data-ciphers",
    "auth",
    "verb",
    "mute",
    "comp-lzo",
    "compress",
    "float",
    "tun-mtu",
    "mssfix",
    "explicit-exit-notify",
    "auth-nocache",
    "auth-user-pass",
    "push-peer-info",
    "pull",
    "route",
    "redirect-gateway",
    "sndbuf",
    "rcvbuf",
    "ping",
    "ping-restart",
    "reneg-sec",
    "verify-x509-name",
];

/// Optional credentials supplied alongside an `.ovpn` file when `auth-user-pass` is present.
#[derive(Debug, Clone, Default)]
pub struct OpenVpnCredentials {
    pub username: Option<String>,
    pub password: Option<String>,
}

/// Parse an OpenVPN `.ovpn` profile using a strict directive allowlist.
///
/// Inline `<ca>`, `<cert>`, `<key>`, and `<tls-crypt>` blocks are extracted into
/// structured mihomo `openvpn` fields. External file paths for those directives
/// and any script/exec/management directive (`up`, `down`, `route-up`,
/// `route-pre-down`, `ipchange`, `script-security`, `plugin`, `management`,
/// `log`, `status`, etc.) are explicitly refused with an error naming the
/// directive. `<tls-auth>` is refused because mihomo's OpenVPN outbound requires
/// an inline `<tls-crypt>` key instead.
pub fn parse_openvpn(name: &str, ovpn: &str, creds: OpenVpnCredentials) -> Result<MihomoOutbound, ImportError> {
    validate_proxy_name(name).map_err(ImportError::new)?;

    let mut server: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut proto: Option<String> = None;
    let mut cipher: Option<String> = None;
    let mut auth: Option<String> = None;
    let mut ca: Option<String> = None;
    let mut cert: Option<String> = None;
    let mut key: Option<String> = None;
    let mut tls_crypt: Option<String> = None;

    let mut active_block: Option<(String, Vec<String>)> = None;

    for (idx, raw_line) in ovpn.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();

        if let Some((ref tag, ref mut lines)) = active_block {
            let closing = format!("</{tag}>");
            if trimmed.eq_ignore_ascii_case(&closing) {
                let content = lines.join("\n");
                match tag.as_str() {
                    "ca" => ca = Some(content),
                    "cert" => cert = Some(content),
                    "key" => key = Some(content),
                    "tls-crypt" => tls_crypt = Some(content),
                    _ => {}
                }
                active_block = None;
            } else {
                lines.push(raw_line.to_owned());
            }
            continue;
        }

        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }

        if let Some(tag) = trimmed.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            let lower = tag.to_ascii_lowercase();
            if matches!(lower.as_str(), "ca" | "cert" | "key" | "tls-crypt") {
                active_block = Some((lower, Vec::new()));
                continue;
            }
            if lower == "tls-auth" {
                return Err(ImportError::new(format!(
                    ".ovpn line {line_no}: inline `<tls-auth>` is refused; mihomo's OpenVPN outbound requires an inline `<tls-crypt>` key"
                )));
            }
            return Err(ImportError::new(format!(
                ".ovpn line {line_no}: inline block `<{tag}>` is not in the allowlist and is refused"
            )));
        }

        let mut tokens = split_ovpn_tokens(trimmed);
        if tokens.is_empty() {
            continue;
        }
        let directive = tokens.remove(0).trim_start_matches("--").to_ascii_lowercase();

        if OPENVPN_REFUSED_DIRECTIVES.contains(&directive.as_str()) {
            return Err(ImportError::new(format!(
                ".ovpn line {line_no}: directive `{directive}` is refused for security"
            )));
        }

        if OPENVPN_EXTERNAL_FILE_DIRECTIVES.contains(&directive.as_str()) {
            return Err(ImportError::new(format!(
                ".ovpn line {line_no}: external file path on directive `{directive}` is refused; embed inline `<{directive}>` blocks instead"
            )));
        }

        if !OPENVPN_ALLOWED_DIRECTIVES.contains(&directive.as_str()) {
            return Err(ImportError::new(format!(
                ".ovpn line {line_no}: directive `{directive}` is not in the allowlist and is refused"
            )));
        }

        match directive.as_str() {
            "remote" => {
                if tokens.is_empty() || tokens.len() > 3 {
                    return Err(ImportError::new(format!(
                        ".ovpn line {line_no}: `remote` expects `host [port] [proto]`"
                    )));
                }
                if server.is_none() {
                    server = Some(tokens[0].clone());
                    if let Some(p) = tokens.get(1) {
                        let parsed = p.parse::<u16>().map_err(|_| {
                            ImportError::new(format!(".ovpn line {line_no}: invalid `remote` port `{p}`"))
                        })?;
                        if parsed == 0 {
                            return Err(ImportError::new(format!(
                                ".ovpn line {line_no}: `remote` port must be 1..=65535"
                            )));
                        }
                        port = Some(parsed);
                    }
                    if let Some(pr) = tokens.get(2) {
                        proto = Some(normalize_ovpn_proto(line_no, pr)?);
                    }
                }
            }
            "proto" => {
                let p = tokens
                    .first()
                    .ok_or_else(|| ImportError::new(format!(".ovpn line {line_no}: `proto` requires a value")))?;
                proto = Some(normalize_ovpn_proto(line_no, p)?);
            }
            "cipher" => {
                if let Some(v) = tokens.first() {
                    cipher = Some(v.clone());
                }
            }
            "data-ciphers" => {
                if cipher.is_none()
                    && let Some(v) = tokens.first()
                {
                    cipher = v.split(':').next().map(ToOwned::to_owned);
                }
            }
            "auth" => {
                if let Some(v) = tokens.first() {
                    auth = Some(v.clone());
                }
            }
            "auth-user-pass" if !tokens.is_empty() => {
                return Err(ImportError::new(format!(
                    ".ovpn line {line_no}: external file path on directive `auth-user-pass` is refused"
                )));
            }
            "auth-user-pass" => {}
            _ => {}
        }
    }

    if let Some((unclosed, _)) = active_block {
        return Err(ImportError::new(format!(
            ".ovpn has unclosed inline block `<{unclosed}>`"
        )));
    }

    let server = server.ok_or_else(|| ImportError::new(".ovpn missing `remote` server"))?;
    let port = port.unwrap_or(1194);
    let proto = proto.unwrap_or_else(|| "udp".to_owned());
    let ca = ca.ok_or_else(|| ImportError::new(".ovpn missing inline `<ca>` certificate block"))?;
    if !ca.contains("-----BEGIN") {
        return Err(ImportError::new(
            ".ovpn inline `<ca>` block does not contain PEM certificate data",
        ));
    }
    let tls_crypt = tls_crypt.ok_or_else(|| {
        ImportError::new(".ovpn missing inline `<tls-crypt>` key; mihomo's OpenVPN outbound requires tls-crypt")
    })?;
    if !tls_crypt.contains("-----BEGIN OpenVPN Static key") {
        return Err(ImportError::new(
            ".ovpn inline `<tls-crypt>` block does not contain an OpenVPN static key",
        ));
    }

    let outbound = MihomoOutbound::OpenVpn {
        name: name.to_owned(),
        server,
        port,
        proto,
        ca,
        cert,
        key,
        tls_crypt: Some(tls_crypt),
        cipher,
        auth,
        username: creds.username,
        password: creds.password,
        dialer_proxy: None,
    };
    outbound.validate().map_err(ImportError::new)?;
    Ok(outbound)
}

fn normalize_ovpn_proto(line_no: usize, raw: &str) -> Result<String, ImportError> {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("tcp") {
        Ok("tcp".to_owned())
    } else if lower.starts_with("udp") {
        Ok("udp".to_owned())
    } else {
        Err(ImportError::new(format!(
            ".ovpn line {line_no}: unsupported proto `{raw}` (expected tcp or udp)"
        )))
    }
}

/// Validate a 2-hop Proxy chain (`entry` -> `exit`).
///
/// Enforces:
/// - Exactly 2 distinct Proxies in order: `[entry, exit]`.
/// - No self-reference (`entry == exit`).
/// - No empty chain or chains longer than 2 hops (including chaining through a
///   Proxy that is itself already chained).
/// - Both Proxies exist and are mihomo outbounds (Psiphon runs in its own
///   process and cannot be chained inside mihomo).
pub fn validate_two_hop_chain(
    hops: &[String],
    known_outbounds: &[(&str, bool)],
) -> Result<(String, String), ImportError> {
    if hops.len() != 2 {
        return Err(ImportError::new(format!(
            "Proxy chain must have exactly 2 hops in order, got {}",
            hops.len()
        )));
    }

    let entry = &hops[0];
    let exit = &hops[1];
    validate_proxy_name(entry).map_err(ImportError::new)?;
    validate_proxy_name(exit).map_err(ImportError::new)?;

    if entry == exit {
        return Err(ImportError::new(format!(
            "Proxy chain cannot reference itself (`{entry}` -> `{exit}`)"
        )));
    }

    let Some((_, entry_chainable)) = known_outbounds.iter().find(|(n, _)| n == entry) else {
        return Err(ImportError::new(format!(
            "Proxy chain entry `{entry}` does not exist or is not a mihomo outbound"
        )));
    };
    let Some((_, exit_chainable)) = known_outbounds.iter().find(|(n, _)| n == exit) else {
        return Err(ImportError::new(format!(
            "Proxy chain exit `{exit}` does not exist or is not a mihomo outbound"
        )));
    };

    if !entry_chainable || !exit_chainable {
        let hop = if !entry_chainable { entry } else { exit };
        return Err(ImportError::new(format!(
            "Proxy chain hop `{hop}` cannot be used: a chain's hops must be ordinary Proxies, not a Psiphon client or another chain"
        )));
    }

    Ok((entry.clone(), exit.clone()))
}

/// Check whether attaching `entry -> exit` would create a cycle among existing
/// `(proxy_name, upstream_hop)` edges.
pub fn check_chain_cycle(
    entry: &str,
    exit: &str,
    existing_hops: &[(String, Option<String>)],
) -> Result<(), ImportError> {
    let mut current = exit.to_owned();
    let mut visited = vec![entry.to_owned()];

    for _ in 0..=existing_hops.len() {
        if visited.contains(&current) {
            return Err(ImportError::new(format!(
                "Proxy chain would create a cycle involving `{current}`"
            )));
        }
        visited.push(current.clone());
        let next = existing_hops
            .iter()
            .find(|(name, _)| name == &current)
            .and_then(|(_, hop)| hop.as_ref());
        match next {
            Some(hop) => current = hop.clone(),
            None => return Ok(()),
        }
    }

    Err(ImportError::new(
        "Proxy chain exceeds maximum 2 hops or contains a cycle",
    ))
}

fn extract_host(url: &Url, ctx: &str) -> Result<String, ImportError> {
    let host = url
        .host_str()
        .ok_or_else(|| ImportError::new(format!("invalid {ctx}: missing host")))?;
    let cleaned = host.trim_matches(|c| c == '[' || c == ']');
    if cleaned.is_empty() {
        return Err(ImportError::new(format!("invalid {ctx}: empty host")));
    }
    Ok(cleaned.to_owned())
}

fn extract_port(url: &Url, ctx: &str) -> Result<u16, ImportError> {
    let port = url
        .port()
        .ok_or_else(|| ImportError::new(format!("invalid {ctx}: explicit port is required")))?;
    if port == 0 {
        return Err(ImportError::new(format!("invalid {ctx}: port must be 1..=65535")));
    }
    Ok(port)
}

fn fragment_label(url: &Url) -> Option<String> {
    url.fragment()
        .and_then(|f| percent_decode(f, "fragment").ok())
        .filter(|s| !s.trim().is_empty())
}

fn parse_host_port(raw: &str, ctx: &str) -> Result<(String, u16), ImportError> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, after)) = rest.split_once("]:") else {
            return Err(ImportError::new(format!("invalid {ctx} IPv6 host:port `{trimmed}`")));
        };
        host.parse::<Ipv6Addr>()
            .map_err(|_| ImportError::new(format!("invalid {ctx} IPv6 address `{host}`")))?;
        let port = after
            .parse::<u16>()
            .map_err(|_| ImportError::new(format!("invalid {ctx} port `{after}`")))?;
        if port == 0 {
            return Err(ImportError::new(format!("invalid {ctx}: port must be 1..=65535")));
        }
        return Ok((host.to_owned(), port));
    }

    let (host, port_str) = trimmed
        .rsplit_once(':')
        .ok_or_else(|| ImportError::new(format!("invalid {ctx} `{trimmed}`: missing `:port`")))?;
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(ImportError::new(format!("invalid {ctx} host `{host}`")));
    }
    if host.contains(':') {
        host.parse::<Ipv6Addr>()
            .map_err(|_| ImportError::new(format!("invalid {ctx} IPv6 host `{host}`")))?;
    } else {
        host.parse::<Ipv4Addr>().ok();
    }
    let port = port_str
        .parse::<u16>()
        .map_err(|_| ImportError::new(format!("invalid {ctx} port `{port_str}`")))?;
    if port == 0 {
        return Err(ImportError::new(format!("invalid {ctx}: port must be 1..=65535")));
    }
    Ok((host.to_owned(), port))
}

fn decode_base64_any(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim().trim_end_matches('=');
    STANDARD
        .decode(input.trim())
        .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
        .or_else(|_| URL_SAFE.decode(input.trim()))
        .or_else(|_| URL_SAFE_NO_PAD.decode(trimmed))
        .ok()
}

fn percent_decode(raw: &str, field: &str) -> Result<String, ImportError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(ImportError::new(format!("invalid percent-encoding in {field}")));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| ImportError::new(format!("invalid percent-encoding in {field}")))?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| ImportError::new(format!("invalid percent-encoding in {field}")))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ImportError::new(format!("percent-decoded {field} is not UTF-8")))
}

fn json_str<'a>(obj: &'a serde_json::Map<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(serde_json::Value::as_str)
}

fn json_u16(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<u16> {
    let val = obj.get(key)?;
    if let Some(n) = val.as_u64() {
        return u16::try_from(n).ok();
    }
    val.as_str()?.trim().parse::<u16>().ok()
}

fn split_ovpn_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in line.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}
