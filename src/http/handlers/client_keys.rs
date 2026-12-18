use laravel::db;
use laravel::http::{Created, Json, Request, Response, StatusCode};
use laravel::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Fixed prefix for every Qgateway Client Key.
pub const KEY_PREFIX: &str = "qgc_";

/// Number of random alphanumeric characters after `qgc_`.
pub const KEY_RANDOM_LEN: usize = 32;

/// Number of leading characters retained as the non-secret display prefix.
pub const KEY_DISPLAY_PREFIX_LEN: usize = 8;

const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// A freshly minted Client Key. `plaintext` is shown once at creation and
/// never stored; only `prefix` and `key_hash` are persisted.
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedClientKey {
    pub plaintext: String,
    pub prefix: String,
    pub key_hash: String,
}

impl std::fmt::Debug for GeneratedClientKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratedClientKey")
            .field("plaintext", &"[redacted]")
            .field("prefix", &self.prefix)
            .field("key_hash", &"[redacted]")
            .finish()
    }
}

/// Stored Client Key metadata returned by `GET /api/client-keys` (never carries
/// `key_hash` or plaintext).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, db::FromRow)]
pub struct ClientKeySummary {
    pub id: i64,
    pub name: String,
    pub prefix: String,
    pub created_at: String,
}

#[derive(Debug, Deserialize)]
struct CreateClientKeyPayload {
    name: String,
}

/// Compute the lowercase 64-character SHA-256 hex digest of a Client Key.
pub fn hash_key(plaintext: &str) -> String {
    let digest = Sha256::digest(plaintext.as_bytes());
    hex::encode(digest)
}

/// Generate a new `qgc_<32-alnum>` Client Key using unbiased OS randomness.
pub fn generate() -> GeneratedClientKey {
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
    let prefix = plaintext[..KEY_DISPLAY_PREFIX_LEN].to_owned();
    let key_hash = hash_key(&plaintext);

    GeneratedClientKey {
        plaintext,
        prefix,
        key_hash,
    }
}

/// Compare `candidate` against a stored hex SHA-256 `stored_hash` in constant
/// time. Rejects empty values and prefix-only strings that are not full keys.
pub fn verify(candidate: &str, stored_hash: &str) -> bool {
    if !candidate.starts_with(KEY_PREFIX) || candidate.len() != KEY_PREFIX.len() + KEY_RANDOM_LEN {
        return false;
    }
    let computed = hash_key(candidate);
    let a = computed.as_bytes();
    let b = stored_hash.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// Extract a Client Key from `X-Qgateway-Key` or `Authorization: Bearer qgc_...`.
pub fn extract_from_request(request: &Request) -> Option<String> {
    if let Some(key) = request.header("x-qgateway-key") {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    if let Some(auth) = request.header("authorization")
        && let Some((scheme, token)) = auth.split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        let trimmed = token.trim();
        if trimmed.starts_with(KEY_PREFIX) && !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    None
}

/// Constant-time verify `candidate` against every row in `client_keys`.
pub async fn verify_key(candidate: &str) -> laravel::Result<bool> {
    if !candidate.starts_with(KEY_PREFIX) || candidate.len() != KEY_PREFIX.len() + KEY_RANDOM_LEN {
        return Ok(false);
    }

    let rows = db::query!("SELECT key_hash FROM client_keys").select().await?;

    let mut matched = false;
    for row in rows {
        let stored_hash: String = row.try_get("key_hash")?;
        if verify(candidate, &stored_hash) {
            matched = true;
        }
    }

    Ok(matched)
}

fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    let mut response = Json(serde_json::json!({ "error": message.into() })).into_response();
    *response.status_mut() = status;
    response
}

/// `GET /api/client-keys` — list stored Client Key summaries (never hashes or plaintext).
pub async fn index() -> laravel::Result<Json<Vec<ClientKeySummary>>> {
    let rows = db::query!("SELECT id, name, prefix, created_at FROM client_keys ORDER BY id DESC")
        .select_as::<ClientKeySummary>()
        .await?;

    Ok(Json(rows))
}

/// `POST /api/client-keys` — generate a new `qgc_...` Client Key, persist only
/// its SHA-256 hash and 8-char prefix, and return the plaintext key once.
pub async fn create(request: Request) -> laravel::Result<Response> {
    let Some(bytes) = request.content() else {
        return Ok(json_error(StatusCode::BAD_REQUEST, "request body must be JSON"));
    };
    let payload: CreateClientKeyPayload = match serde_json::from_slice(bytes) {
        Ok(payload) => payload,
        Err(error) => {
            return Ok(json_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("invalid JSON payload: {error}"),
            ));
        }
    };

    let name = payload.name.trim().to_owned();
    if name.is_empty() {
        return Ok(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Client Key `name` must not be empty",
        ));
    }

    let generated = generate();
    let prefix = generated.prefix.clone();
    let key_hash = generated.key_hash.clone();
    let now = laravel::now().to_string();

    let id = db::query!(
        "INSERT INTO client_keys (name, prefix, key_hash, created_at, updated_at) \
         VALUES ({name}, {prefix}, {key_hash}, {now}, {now}) \
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .ok_or_else(|| laravel::Error::msg("inserting client_keys did not return an id"))?;

    let summary = ClientKeySummary {
        id,
        name,
        prefix,
        created_at: now,
    };

    Ok(Created(serde_json::json!({
        "data": summary,
        "key": generated.plaintext,
    }))
    .into_response())
}

/// `DELETE /api/client-keys/{id}` — revoke and remove a stored Client Key.
pub async fn delete(request: Request) -> laravel::Result<Response> {
    let raw_id = request.route("id").unwrap_or_default();
    let Ok(id) = raw_id.parse::<i64>() else {
        return Ok(json_error(
            StatusCode::BAD_REQUEST,
            format!("invalid Client Key id `{raw_id}`"),
        ));
    };

    let deleted = db::query!("DELETE FROM client_keys WHERE id = {id}").delete().await?;

    if deleted == 0 {
        return Ok(json_error(
            StatusCode::NOT_FOUND,
            format!("Client Key `{id}` does not exist"),
        ));
    }

    Ok(Json(serde_json::json!({ "deleted": id })).into_response())
}
