//! The Allowlist (GLOSSARY.md): the exact hosts a Relay may forward to.
//!
//! A Relay forwards to nothing else. Every hostname on the list is an
//! exact, lowercase, ASCII hostname; wildcards, schemes, paths, ports,
//! userinfo, IP literals, loopback and metadata names are refused here,
//! so a Relay can never be pointed at this machine, a cloud metadata
//! service, or whatever else the caller had in mind.

use std::collections::BTreeSet;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use url::Url;

/// One reason an Allowlist entry or a target was refused.
///
/// The message names what to fix, so the page and the Log can show it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AllowlistError {
    pub message: String,
}

impl AllowlistError {
    fn refused(reason: &str) -> Self {
        Self {
            message: format!("the Allowlist refuses {reason}"),
        }
    }
}

fn refusal(host: &str, reason: &str) -> AllowlistError {
    AllowlistError {
        message: format!("`{host}` is refused: the Allowlist allows only {reason}"),
    }
}

/// Whether `host` is an exact hostname the Allowlist may hold.
///
/// Lowercases, and refuses anything that is not a plain DNS name:
/// wildcards, schemes, paths, ports, userinfo, IP literals, `localhost`,
/// the `*.local` and `*.internal` trees, and the cloud metadata
/// hostnames. Length limits follow RFC 1035: 253 characters in total,
/// and 63 per label.
pub fn validate_hostname(host: &str) -> Result<String, AllowlistError> {
    let host = host.trim().to_ascii_lowercase();

    if host.is_empty() {
        return Err(AllowlistError::refused("an empty hostname"));
    }
    if host.len() > 253 {
        return Err(refusal(&host, "hostnames of 253 characters or fewer"));
    }
    if host.contains('*') {
        return Err(refusal(&host, "exact hostnames; a wildcard matches more than one host"));
    }
    if host.contains("://") || host.contains('/') || host.contains('?') || host.contains('#') {
        return Err(refusal(&host, "bare hostnames without a scheme, path or query"));
    }
    if host.contains('@') || host.contains(':') {
        return Err(refusal(&host, "bare hostnames without userinfo or a port"));
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err(refusal(&host, "hostnames without a leading, trailing or doubled dot"));
    }
    if host.starts_with('[') || host.parse::<IpAddr>().is_ok() {
        return Err(refusal(&host, "DNS names; an IP literal is not a hostname"));
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(refusal(&host, "public DNS names; localhost names this machine"));
    }
    if host.ends_with(".local") || host.ends_with(".internal") {
        return Err(refusal(&host, "public DNS names; this suffix is not one"));
    }
    const METADATA_HOSTS: [&str; 4] = [
        "metadata",
        "metadata.google.internal",
        "instance-data",
        "169.254.169.254",
    ];
    if METADATA_HOSTS.contains(&host.as_str()) {
        return Err(refusal(&host, "hosts that are not a cloud metadata service"));
    }
    if !host.contains('.') {
        return Err(refusal(&host, "qualified domain names with at least one dot"));
    }
    if host.split('.').any(|label| {
        label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || label.starts_with('-')
            || label.ends_with('-')
    }) {
        return Err(refusal(&host, "labels of letters, digits and hyphens, 1 to 63 long"));
    }

    Ok(host)
}

/// Validate and normalize a slice of hostnames into a deduplicated,
/// sorted, lowercase Allowlist. Refuses an empty list.
pub fn normalize_allowlist(hosts: &[String]) -> Result<Vec<String>, AllowlistError> {
    if hosts.is_empty() {
        return Err(AllowlistError::refused("an empty Allowlist; name at least one host"));
    }

    let mut unique = BTreeSet::new();
    for host in hosts {
        unique.insert(validate_hostname(host)?);
    }

    Ok(unique.into_iter().collect())
}

/// Parse an Allowlist from a JSON array of exact hostnames. An empty
/// list is refused: a Relay that forwards to nothing is a mistake the
/// Owner should not save.
pub fn parse_allowlist(json: &str) -> Result<Vec<String>, AllowlistError> {
    let hosts: Vec<String> =
        serde_json::from_str(json).map_err(|_| AllowlistError::refused("a JSON array of hostnames"))?;

    normalize_allowlist(&hosts)
}

/// Whether the target URL may be forwarded to, given the Allowlist.
///
/// The scheme must be `http` or `https`, the URL must carry no userinfo,
/// and the hostname must be on the list exactly, ignoring letter case.
pub fn is_host_allowed(allowlist: &[String], target_url: &str) -> bool {
    let Ok(url) = Url::parse(target_url) else {
        return false;
    };

    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }

    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();

    allowlist.iter().any(|allowed| allowed.eq_ignore_ascii_case(&host))
}

/// Generate the random `qgr_<32-alnum>` Relay secret, its SHA-256 hex
/// digest, and its last four characters for display.
#[derive(Debug, Clone)]
pub struct GeneratedRelaySecret {
    pub secret: String,
    pub secret_hash: String,
    pub last4: String,
}

/// Prefix carried by every Relay secret.
pub const RELAY_SECRET_PREFIX: &str = "qgr_";
const RELAY_SECRET_BODY_LEN: usize = 32;
const ALPHANUM: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Generate a new `qgr_<32-alnum>` Relay secret from OS randomness.
pub fn generate_relay_secret() -> GeneratedRelaySecret {
    // Rejection sampling avoids modulo bias across the 62-character alphabet.
    const LIMIT: u8 = 248;
    const ALPHANUM_LEN: u8 = ALPHANUM.len() as u8;
    let mut body = String::with_capacity(RELAY_SECRET_BODY_LEN);
    let mut buf = [0_u8; 64];
    while body.len() < RELAY_SECRET_BODY_LEN {
        getrandom::fill(&mut buf).expect("operating system randomness source is available");
        for &byte in &buf {
            if byte < LIMIT {
                body.push(char::from(ALPHANUM[usize::from(byte % ALPHANUM_LEN)]));
                if body.len() == RELAY_SECRET_BODY_LEN {
                    break;
                }
            }
        }
    }

    let secret = format!("{RELAY_SECRET_PREFIX}{body}");
    let secret_hash = crate::sha256::sha256_hex(secret.as_bytes());
    let last4 = secret[secret.len() - 4..].to_owned();

    GeneratedRelaySecret {
        secret,
        secret_hash,
        last4,
    }
}

/// Hash a presented Relay secret with SHA-256 and compare against the
/// stored digest in constant time.
pub fn verify_relay_secret(presented: &str, stored_hash_hex: &str) -> bool {
    let presented_digest = crate::sha256::sha256(presented.as_bytes());
    let Some(stored_digest) = decode_hex_32(stored_hash_hex) else {
        return false;
    };
    crate::sha256::digests_equal(&presented_digest, &stored_digest)
}

/// Last four characters of a secret or Credential, for display.
pub fn last4_chars(value: &str) -> String {
    let trimmed = value.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        trimmed.to_owned()
    } else {
        chars[chars.len() - 4..].iter().collect()
    }
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

/// Validate a Relay name: `[a-z0-9][a-z0-9_-]*`, 1 to 63 characters,
/// and not one of Qgateway's reserved lifecycle/framework command words.
pub fn validate_relay_name(name: &str) -> Result<String, AllowlistError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 63 {
        return Err(AllowlistError {
            message: format!("`{trimmed}` is refused: Relay name must be 1 to 63 characters"),
        });
    }
    let mut bytes = trimmed.bytes();
    let first = bytes.next().expect("non-empty");
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(AllowlistError {
            message: format!("`{trimmed}` is refused: Relay name must start with a lowercase letter or digit"),
        });
    }
    if !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-') {
        return Err(AllowlistError {
            message: format!("`{trimmed}` is refused: Relay name may contain only [a-z0-9_-]"),
        });
    }
    const RESERVED: &[&str] = &[
        "init",
        "start",
        "stop",
        "restart",
        "status",
        "update",
        "reset-password",
        "backup",
        "deps",
        "migrate",
        "doctor",
        "serve",
        "list",
        "help",
        "terms",
        "deploy",
    ];
    if RESERVED.contains(&trimmed) {
        return Err(AllowlistError {
            message: format!("`{trimmed}` is refused: reserved word"),
        });
    }
    Ok(trimmed.to_owned())
}

/// The hosting platforms Relays deploys to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Cloudflare,
    Vercel,
    Netlify,
}

impl Platform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloudflare => "cloudflare",
            Self::Vercel => "vercel",
            Self::Netlify => "netlify",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cloudflare" => Some(Self::Cloudflare),
            "vercel" => Some(Self::Vercel),
            "netlify" => Some(Self::Netlify),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(hosts: &[&str]) -> Vec<String> {
        hosts.iter().map(|host| host.to_string()).collect()
    }

    #[test]
    fn exact_hostnames_pass_and_are_lowercased() {
        assert_eq!(validate_hostname("Example.COM").unwrap(), "example.com");
        assert_eq!(validate_hostname("api.example.com").unwrap(), "api.example.com");
        assert_eq!(validate_hostname("a-b.example.com").unwrap(), "a-b.example.com");
    }

    #[test]
    fn wildcards_and_shapes_that_are_not_hostnames_are_refused() {
        for host in [
            "*",
            "*.example.com",
            "example.com/path",
            "https://example.com",
            "example.com:8080",
            "user@example.com",
            "127.0.0.1",
            "[::1]",
            "localhost",
            "api.localhost",
            "printer.local",
            "service.internal",
            "metadata",
            "metadata.google.internal",
            "instance-data",
            "169.254.169.254",
            ".example.com",
            "example.com.",
            "example..com",
            "-example.com",
            "example-.com",
            "singlelabel",
            "",
        ] {
            assert!(validate_hostname(host).is_err(), "`{host}` should be refused");
        }
    }

    #[test]
    fn the_allowlist_refuses_an_empty_list_and_non_array_json() {
        assert!(parse_allowlist("[]").is_err());
        assert!(parse_allowlist("\"example.com\"").is_err());
        assert!(parse_allowlist("not json").is_err());
        assert_eq!(
            parse_allowlist(r#"["models.example.org", "API.example.com", "api.example.com"]"#).unwrap(),
            list(&["api.example.com", "models.example.org"])
        );
    }

    #[test]
    fn a_target_on_the_list_is_allowed() {
        let allowlist = list(&["api.example.com"]);
        assert!(is_host_allowed(&allowlist, "https://api.example.com/v1/models"));
        assert!(is_host_allowed(&allowlist, "https://API.EXAMPLE.COM/v1"));
        assert!(is_host_allowed(&allowlist, "http://api.example.com:8080/v1"));
    }

    #[test]
    fn a_target_off_the_list_is_refused() {
        let allowlist = list(&["api.example.com"]);
        assert!(!is_host_allowed(&allowlist, "https://evil.example.net/x"));
        assert!(!is_host_allowed(&allowlist, "https://v2.api.example.com/x"));
    }

    #[test]
    fn non_http_schemes_and_userinfo_are_refused() {
        let allowlist = list(&["api.example.com"]);
        assert!(!is_host_allowed(&allowlist, "file:///etc/passwd"));
        assert!(!is_host_allowed(&allowlist, "ftp://api.example.com/x"));
        assert!(!is_host_allowed(&allowlist, "https://user@api.example.com/x"));
        assert!(!is_host_allowed(&allowlist, "https://user:pass@api.example.com/x"));
        assert!(!is_host_allowed(&allowlist, "not a url"));
    }

    #[test]
    fn relay_secret_generation_and_constant_time_verify() {
        let generated = generate_relay_secret();
        assert!(generated.secret.starts_with("qgr_"));
        assert_eq!(generated.secret.len(), 4 + 32);
        assert!(generated.secret[4..].chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(generated.secret_hash.len(), 64);
        assert_eq!(generated.last4, generated.secret[generated.secret.len() - 4..]);
        assert!(verify_relay_secret(&generated.secret, &generated.secret_hash));

        let mut tampered = generated.secret.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'a' { 'b' } else { 'a' });
        assert!(!verify_relay_secret(&tampered, &generated.secret_hash));
        assert!(!verify_relay_secret("", &generated.secret_hash));
        assert!(!verify_relay_secret(&generated.secret, "not-valid-hex"));
    }

    #[test]
    fn relay_name_follows_pattern_and_rejects_reserved() {
        assert_eq!(validate_relay_name("us-east-1").unwrap(), "us-east-1");
        assert_eq!(validate_relay_name("0_relay").unwrap(), "0_relay");
        for bad in ["", "Upper", "-lead", "_lead", "has space", "a/b", "deploy", "init"] {
            assert!(validate_relay_name(bad).is_err(), "`{bad}` should be refused");
        }
    }
}
