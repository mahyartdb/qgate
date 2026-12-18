//! LLM Key generation, SHA-256 hashing, constant-time verification, expiry,
//! and Model allowlist checks (DESIGN.md §9).

use laravel::http::{HeaderMap, header};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Fixed prefix for every Qgateway LLM Key.
pub const KEY_PREFIX: &str = "qgk_";

/// Number of random alphanumeric characters after `qgk_`.
pub const KEY_RANDOM_LEN: usize = 32;

/// Number of leading characters kept as the non-secret display prefix (`qgk_xxx`).
pub const KEY_DISPLAY_PREFIX_LEN: usize = 8;

const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// A freshly minted LLM Key. `plaintext` is shown once to the caller and never
/// stored; only `key_hash` and `display_prefix` are persisted.
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedKey {
    pub plaintext: String,
    pub display_prefix: String,
    pub key_hash: String,
}

impl std::fmt::Debug for GeneratedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratedKey")
            .field("plaintext", &"[redacted]")
            .field("display_prefix", &self.display_prefix)
            .field("key_hash", &"[redacted]")
            .finish()
    }
}

/// Compute the lowercase 64-character SHA-256 hex digest of an LLM Key.
pub fn hash_key(plaintext: &str) -> String {
    let digest = Sha256::digest(plaintext.as_bytes());
    hex::encode(digest)
}

/// Generate a new `qgk_<32-alnum>` LLM Key using unbiased OS randomness.
pub fn generate_key() -> GeneratedKey {
    let mut random = String::with_capacity(KEY_RANDOM_LEN);
    let mut buf = [0_u8; 64];

    while random.len() < KEY_RANDOM_LEN {
        getrandom::fill(&mut buf).expect("operating system randomness source is available");
        // 248 = 4 * 62 avoids modulo bias across the 62-character alphabet.
        for &byte in &buf {
            if byte < 248 {
                let idx = usize::from(byte) % ALPHABET.len();
                random.push(ALPHABET[idx] as char);
                if random.len() == KEY_RANDOM_LEN {
                    break;
                }
            }
        }
    }

    let plaintext = format!("{KEY_PREFIX}{random}");
    let display_prefix = plaintext[..KEY_DISPLAY_PREFIX_LEN].to_owned();
    let key_hash = hash_key(&plaintext);

    GeneratedKey {
        plaintext,
        display_prefix,
        key_hash,
    }
}

/// Compare `candidate` against a stored hex SHA-256 `stored_hash` in constant time.
pub fn verify_key_hash(candidate: &str, stored_hash: &str) -> bool {
    let computed = hash_key(candidate);
    let a = computed.as_bytes();
    let b = stored_hash.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// Extract an LLM Key from `Authorization: Bearer <key>` or `x-api-key: <key>`.
pub fn extract_key_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        && let Some((scheme, token)) = auth.split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    if let Some(api_key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let trimmed = api_key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    None
}

/// Outcome of authenticating a presented LLM Key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAuthError {
    Missing,
    Invalid,
    Disabled,
    Expired,
}

impl KeyAuthError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Missing => "missing LLM Key",
            Self::Invalid => "invalid LLM Key",
            Self::Disabled => "LLM Key is disabled",
            Self::Expired => "LLM Key has expired",
        }
    }
}

/// Check a stored LLM Key record's state against the current unix timestamp (seconds).
pub fn check_key_status(
    candidate: Option<&str>,
    stored_hash: &str,
    disabled: bool,
    expires_at_unix: Option<i64>,
    now_unix: i64,
) -> Result<(), KeyAuthError> {
    let Some(candidate) = candidate else {
        return Err(KeyAuthError::Missing);
    };

    if !verify_key_hash(candidate, stored_hash) {
        return Err(KeyAuthError::Invalid);
    }

    if disabled {
        return Err(KeyAuthError::Disabled);
    }

    if let Some(expires_at) = expires_at_unix
        && expires_at <= now_unix
    {
        return Err(KeyAuthError::Expired);
    }

    Ok(())
}

/// Check whether `allowed_models` permits `bare_model` (the Model name WITHOUT
/// its Level suffix). `None` or an empty slice allows all Models.
pub fn is_model_allowed(allowed_models: Option<&[String]>, bare_model: &str) -> bool {
    match allowed_models {
        None => true,
        Some([]) => true,
        Some(list) => list.iter().any(|allowed| allowed == bare_model),
    }
}
