//! C9 URL policy for Endpoints (DESIGN.md §9).
//!
//! Program-registered Endpoints must use `https`, carry no userinfo, and target
//! only global addresses (never loopback, private, link-local, CGNAT, ULA,
//! cloud metadata, `*.local`, or `*.internal`). Owner Endpoints may use `http`
//! or `https` (for local servers such as Ollama), still with no userinfo.
//! Redirects are never followed on outbound upstream requests.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;

use ipnet::IpNet;
use thiserror::Error;
use url::{Host, Url};

const METADATA_IPV4: Ipv4Addr = Ipv4Addr::new(169, 254, 169, 254);
const METADATA_IPV6: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);

static DENIED_V4_NETS: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
    [
        "0.0.0.0/8",       // "this network"
        "10.0.0.0/8",      // RFC 1918 private
        "100.64.0.0/10",   // RFC 6598 CGNAT / shared address space
        "127.0.0.0/8",     // loopback
        "169.254.0.0/16",  // link-local + cloud metadata (169.254.169.254)
        "172.16.0.0/12",   // RFC 1918 private
        "192.0.0.0/24",    // IETF protocol assignments
        "192.0.2.0/24",    // TEST-NET-1
        "192.168.0.0/16",  // RFC 1918 private
        "198.18.0.0/15",   // benchmarking
        "198.51.100.0/24", // TEST-NET-2
        "203.0.113.0/24",  // TEST-NET-3
        "224.0.0.0/4",     // multicast
        "240.0.0.0/4",     // reserved + limited broadcast
    ]
    .into_iter()
    .map(|cidr| cidr.parse::<IpNet>().expect("valid IPv4 CIDR literal"))
    .collect()
});

static DENIED_V6_NETS: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
    [
        "::/128",        // unspecified
        "::1/128",       // loopback
        "::ffff:0:0/96", // IPv4-mapped (checked after unmapping)
        "64:ff9b::/96",  // NAT64
        "100::/64",      // discard-only
        "2001:db8::/32", // documentation
        "fc00::/7",      // ULA (includes AWS IPv6 IMDS fd00:ec2::254)
        "fe80::/10",     // link-local
        "fec0::/10",     // deprecated site-local
        "ff00::/8",      // multicast
    ]
    .into_iter()
    .map(|cidr| cidr.parse::<IpNet>().expect("valid IPv6 CIDR literal"))
    .collect()
});

/// Whether an Endpoint is being registered by the Owner or by a local Program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointScope {
    Owner,
    Program,
}

/// Reasons a Base URL is rejected by C9 policy.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UrlPolicyError {
    #[error("invalid base URL: {0}")]
    InvalidUrl(String),

    #[error("base URL scheme `{scheme}` is not allowed: {reason}")]
    DisallowedScheme { scheme: String, reason: &'static str },

    #[error("base URL must not carry userinfo credentials")]
    UserinfoNotAllowed,

    #[error("base URL must specify a host")]
    MissingHost,

    #[error("host `{0}` is forbidden by URL policy")]
    ForbiddenHost(String),

    #[error("address `{0}` is not a global address")]
    NonGlobalAddress(IpAddr),

    #[error("host `{0}` did not resolve to any address")]
    UnresolvedHost(String),
}

/// Whether `ip` is a globally routable address under C9 rules.
pub fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_global_ipv4(mapped);
            }
            is_global_ipv6(v6)
        }
    }
}

fn is_global_ipv4(v4: Ipv4Addr) -> bool {
    if v4 == METADATA_IPV4
        || v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_multicast()
        || v4.is_broadcast()
    {
        return false;
    }

    !DENIED_V4_NETS.iter().any(|net| net.contains(&IpAddr::V4(v4)))
}

fn is_global_ipv6(v6: Ipv6Addr) -> bool {
    if v6 == METADATA_IPV6 || v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
        return false;
    }

    // Only allow global unicast space `2000::/3` (rejects ULA `fc00::/7`,
    // link-local `fe80::/10`, IPv4-compatible, etc.) minus explicit denials.
    let first_segment = v6.segments()[0];
    if (first_segment & 0xe000) != 0x2000 {
        return false;
    }

    !DENIED_V6_NETS.iter().any(|net| net.contains(&IpAddr::V6(v6)))
}

fn is_forbidden_hostname(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }

    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower == "metadata.goog"
        || lower == "instance-data"
}

/// Validate `raw_url` synchronously against C9 URL policy (scheme, userinfo,
/// literal IP ranges, and forbidden hostnames).
pub fn validate_url_syntax(raw_url: &str, scope: EndpointScope) -> Result<Url, UrlPolicyError> {
    let url = Url::parse(raw_url).map_err(|error| UrlPolicyError::InvalidUrl(error.to_string()))?;

    match (url.scheme(), scope) {
        ("https", _) => {}
        ("http", EndpointScope::Owner) => {}
        ("http", EndpointScope::Program) => {
            return Err(UrlPolicyError::DisallowedScheme {
                scheme: "http".to_owned(),
                reason: "program-registered Endpoints must use https",
            });
        }
        (other, EndpointScope::Program) => {
            return Err(UrlPolicyError::DisallowedScheme {
                scheme: other.to_owned(),
                reason: "program-registered Endpoints must use https",
            });
        }
        (other, EndpointScope::Owner) => {
            return Err(UrlPolicyError::DisallowedScheme {
                scheme: other.to_owned(),
                reason: "base URL must use http or https",
            });
        }
    }

    if !url.username().is_empty() || url.password().is_some() {
        return Err(UrlPolicyError::UserinfoNotAllowed);
    }

    let Some(host) = url.host() else {
        return Err(UrlPolicyError::MissingHost);
    };

    match host {
        Host::Ipv4(v4) => {
            if scope == EndpointScope::Program && !is_global_ipv4(v4) {
                return Err(UrlPolicyError::NonGlobalAddress(IpAddr::V4(v4)));
            }
        }
        Host::Ipv6(v6) => {
            if scope == EndpointScope::Program && !is_global_ip(IpAddr::V6(v6)) {
                return Err(UrlPolicyError::NonGlobalAddress(IpAddr::V6(v6)));
            }
        }
        Host::Domain(domain) => {
            if scope == EndpointScope::Program {
                if is_forbidden_hostname(domain) {
                    return Err(UrlPolicyError::ForbiddenHost(domain.to_owned()));
                }
                if let Ok(ip) = domain.parse::<IpAddr>()
                    && !is_global_ip(ip)
                {
                    return Err(UrlPolicyError::NonGlobalAddress(ip));
                }
            } else if domain.trim_end_matches('.').is_empty() {
                return Err(UrlPolicyError::MissingHost);
            }
        }
    }

    Ok(url)
}

/// Validate `raw_url` against full C9 policy, including asynchronous DNS
/// resolution for Program-registered Endpoints so DNS names pointing at private,
/// loopback, CGNAT, ULA, link-local, or metadata addresses are refused.
pub async fn validate_endpoint_url(raw_url: &str, scope: EndpointScope) -> Result<Url, UrlPolicyError> {
    let url = validate_url_syntax(raw_url, scope)?;

    if scope == EndpointScope::Program
        && let Some(Host::Domain(domain)) = url.host()
    {
        let port = url.port_or_known_default().unwrap_or(443);
        let addrs: Vec<_> = tokio::net::lookup_host((domain, port))
            .await
            .map_err(|_| UrlPolicyError::UnresolvedHost(domain.to_owned()))?
            .collect();

        if addrs.is_empty() {
            return Err(UrlPolicyError::UnresolvedHost(domain.to_owned()));
        }

        for addr in addrs {
            if !is_global_ip(addr.ip()) {
                return Err(UrlPolicyError::NonGlobalAddress(addr.ip()));
            }
        }
    }

    Ok(url)
}
