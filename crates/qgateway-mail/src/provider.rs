//! Mailbox's routes, service registration, migrations and HTTP handlers
//! (GLOSSARY.md, Mailbox; DESIGN.md §2, §3, §7, §8, §10).

use std::fmt::Write as _;
use std::sync::Arc;

use laravel::container::{Inject, Registrar};
use laravel::db;
use laravel::errors::Status;
use laravel::foundation::ServiceProvider;
use laravel::http::middleware::LimitBody;
use laravel::http::{Created, header};
use laravel::prelude::*;
use laravel::routing::Router;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

use crate::extract::{ExtractedCode, ExtractedLink, extract_codes, extract_links};
use crate::mime::{AttachmentSummary, parse_email};
use crate::sanitize::{html_to_clean_text, sanitize_html};
use crate::seam::{Mailbox, SealsNothing, SecretStore, credential_name};
use crate::worker_script::{MAX_MESSAGE_BYTES, SECRET_HEADER, generate_worker_script};

const WORKER_SECRET_PREFIX: &str = "qgm_";
const WORKER_SECRET_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const WORKER_SECRET_RANDOM_LEN: usize = 32;
const MIN_CUSTOM_SECRET_LEN: usize = 8;

/// One route group, matching DESIGN.md §8: the Console sends the Owner's
/// Session to the same handlers a Client reaches with none, while the global
/// Guard enforces Host, Origin and Sec-Fetch-Site rules.
fn routes(route: &mut Router) {
    route.group(|route| {
        route.get("/mail/domains", handler::list_domains);
        route.post("/mail/domains", handler::save_domain);
        route.post("/mail/domains/{domain}/toggle", handler::toggle_domain);
        route.delete("/mail/domains/{domain}", handler::delete_domain);
        // The Mail Worker may forward a raw message up to MAX_MESSAGE_BYTES
        // (10 MiB); JSON escaping can enlarge it, so allow 24 MiB here and let
        // the handler enforce the raw 10 MiB guard rail.
        route
            .post("/mail/ingest", handler::ingest)
            .middleware(LimitBody::megabytes(24));
        route.get("/mail/messages", handler::messages);
        route.post("/mail/extract", handler::extract);
        route.get("/mail/worker-script", handler::worker_script);
    });
}

/// The Mailbox Capability's provider: routes, migrations and the `Mailbox`
/// service over the application's `SecretStore` seam.
#[derive(Debug)]
pub struct MailServiceProvider;

impl ServiceProvider for MailServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.singleton(async |container| {
            let store: Arc<dyn SecretStore> = match container.resolve::<dyn SecretStore>().await {
                Ok(bound) => bound,
                Err(_) => Arc::new(SealsNothing),
            };
            Ok(Mailbox::new(store))
        });

        app.errors()
            .dont_flash(["cf_credential", "worker_secret", "raw", "raw_rfc5322", "html", "text"]);

        app.routing().api(routes);
        app.migrations().add(crate::migrations());
    }
}

/// Expected client/validation failure (HTTP 422).
#[derive(Debug, thiserror::Error, Status)]
#[error("{0}")]
#[status(422)]
pub struct MailFailure(pub String);

/// Missing Domain or resource (HTTP 404).
#[derive(Debug, thiserror::Error, Status)]
#[error("{0}")]
#[status(404)]
pub struct MailNotFound(pub String);

/// Unauthorized ingest attempt (HTTP 401).
#[derive(Debug, thiserror::Error, Status)]
#[error("{0}")]
#[status(401)]
pub struct MailUnauthorized(pub String);

/// Summary of one Domain returned by `GET /api/mail/domains`.
///
/// Never carries `worker_secret_hash`, a raw worker secret, or a raw
/// Cloudflare Credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainSummary {
    pub domain: String,
    pub enabled: bool,
    pub worker_secret_last4: String,
    pub cf_credential_last4: Option<String>,
}

/// Response returned by `POST /api/mail/domains`.
///
/// `worker_secret` is populated ONCE when a new secret is generated and is
/// `None` (omitted) on updates or when the caller supplied their own secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveDomainResult {
    pub domain: String,
    pub enabled: bool,
    pub worker_secret_last4: String,
    pub cf_credential_last4: Option<String>,
    pub created: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_secret: Option<String>,
}

/// One stored Email returned by `GET /api/mail/messages` and `POST /api/mail/ingest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEmail {
    pub id: i64,
    pub address: String,
    pub domain: String,
    pub sender: String,
    pub subject: String,
    pub text_body: String,
    pub sanitized_html: Option<String>,
    pub attachments: Vec<AttachmentSummary>,
    pub codes: Vec<ExtractedCode>,
    pub links: Vec<ExtractedLink>,
    pub received_at: String,
}

/// Result of stateless extraction (`POST /api/mail/extract`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractResult {
    pub codes: Vec<ExtractedCode>,
    pub links: Vec<ExtractedLink>,
    pub sanitized_html: Option<String>,
    pub text_body: String,
}

/// Validate and normalize a DNS hostname for a Domain.
///
/// Accepts ASCII hostnames and IDNs (normalized to lowercase punycode via
/// `url::Url`), requires at least one dot, rejects IP literals, whitespace,
/// ports, paths and invalid DNS labels.
pub fn normalize_domain(raw: &str) -> Result<String, MailFailure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MailFailure("domain is required".to_owned()));
    }
    if trimmed.len() > 253 {
        return Err(MailFailure("domain exceeds maximum DNS length".to_owned()));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '@' | ':' | '?' | '#'))
    {
        return Err(MailFailure(
            "domain must be a bare hostname without scheme, port, or path".to_owned(),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("xn--") || lower.contains(".xn--") {
        if !is_valid_ascii_hostname(&lower) {
            return Err(MailFailure(format!("invalid domain hostname `{trimmed}`")));
        }
        return Ok(lower);
    }

    let synthetic = format!("https://{lower}/");
    let parsed = Url::parse(&synthetic).map_err(|_| MailFailure(format!("invalid domain hostname `{trimmed}`")))?;

    let host = parsed
        .host_str()
        .ok_or_else(|| MailFailure(format!("invalid domain hostname `{trimmed}`")))?;

    // Reject IPv4 and IPv6 literals.
    if host.starts_with('[') || host.parse::<std::net::IpAddr>().is_ok() {
        return Err(MailFailure(format!(
            "domain `{trimmed}` must be a DNS hostname, not an IP address"
        )));
    }

    if !is_valid_ascii_hostname(host) {
        return Err(MailFailure(format!("invalid domain hostname `{trimmed}`")));
    }

    Ok(host.to_owned())
}

fn is_valid_ascii_hostname(host: &str) -> bool {
    if host.len() > 253 || !host.contains('.') {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels[labels.len() - 1];
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) || tld.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Validate and normalize an Address (`local@domain`).
///
/// Returns `(normalized_address, normalized_domain)`.
pub fn parse_address(raw: &str) -> Result<(String, String), MailFailure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MailFailure("address is required".to_owned()));
    }
    if trimmed.len() > 320 {
        return Err(MailFailure("address exceeds maximum length".to_owned()));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(MailFailure("address must not contain whitespace".to_owned()));
    }

    let mut parts = trimmed.split('@');
    let local = parts.next().unwrap_or_default();
    let domain_raw = parts.next().unwrap_or_default();
    if parts.next().is_some() || local.is_empty() || domain_raw.is_empty() {
        return Err(MailFailure(format!("invalid address `{trimmed}`")));
    }
    if local.len() > 64
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || local.chars().any(char::is_control)
    {
        return Err(MailFailure(format!("invalid address local part in `{trimmed}`")));
    }

    let domain = normalize_domain(domain_raw)?;
    Ok((format!("{}@{domain}", local.to_ascii_lowercase()), domain))
}

/// Compute lowercase hex SHA-256 digest of a worker secret.
pub fn hash_worker_secret(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    hex::encode(digest)
}

/// Verify a provided worker secret against a stored SHA-256 hex hash in constant time.
pub fn verify_worker_secret(provided: &str, expected_hash_hex: &str) -> bool {
    let provided_digest = Sha256::digest(provided.as_bytes());
    match hex::decode(expected_hash_hex) {
        Ok(expected_bytes) => bool::from(provided_digest.as_slice().ct_eq(expected_bytes.as_slice())),
        Err(_) => false,
    }
}

/// Extract at most the last four Unicode scalar values for display.
pub fn last_four(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

/// Generate a fresh `qgm_<32-alnum>` Mail Worker secret.
pub fn generate_worker_secret() -> laravel::Result<String> {
    // 248 = 4 * 62 avoids modulo bias across the 62-character alphabet.
    const LIMIT: u8 = 248;
    let mut buf = [0_u8; 64];
    let mut body = String::with_capacity(WORKER_SECRET_RANDOM_LEN);

    while body.len() < WORKER_SECRET_RANDOM_LEN {
        getrandom::fill(&mut buf).map_err(|err| laravel::Error::msg(format!("OS randomness unavailable: {err}")))?;
        for &byte in &buf {
            if byte < LIMIT {
                let idx = usize::from(byte) % WORKER_SECRET_ALPHABET.len();
                body.push(WORKER_SECRET_ALPHABET[idx] as char);
                if body.len() == WORKER_SECRET_RANDOM_LEN {
                    break;
                }
            }
        }
    }

    let mut out = String::with_capacity(WORKER_SECRET_PREFIX.len() + WORKER_SECRET_RANDOM_LEN);
    out.push_str(WORKER_SECRET_PREFIX);
    out.push_str(&body);
    Ok(out)
}

#[laravel::input]
pub struct SaveDomainInput {
    pub domain: String,
    pub enabled: Option<bool>,
    pub worker_secret: Option<String>,
    pub cf_credential: Option<String>,
}

#[laravel::input]
pub struct ToggleDomainInput {
    pub enabled: Option<bool>,
}

#[laravel::input]
pub struct IngestEmailInput {
    pub to: Option<String>,
    pub address: Option<String>,
    pub from: Option<String>,
    pub domain: Option<String>,
    pub raw: Option<String>,
    pub raw_rfc5322: Option<String>,
}

#[laravel::input]
pub struct ExtractInput {
    pub raw: Option<String>,
    pub html: Option<String>,
    pub text: Option<String>,
    pub subject: Option<String>,
}

#[laravel::query]
pub struct MessagesQuery {
    pub address: Option<String>,
}

#[laravel::query]
pub struct WorkerScriptQuery {
    pub domain: Option<String>,
    pub ingest_url: Option<String>,
}

/// HTTP handlers for `/api/mail/*`.
pub mod handler {
    use super::*;

    /// `GET /api/mail/domains` — list onboarded Domains without raw secrets.
    pub async fn list_domains() -> laravel::Result<Json<Vec<DomainSummary>>> {
        let rows = db::query!(
            "SELECT domain, enabled, worker_secret_last4, cf_credential_last4 \
             FROM mail_domains ORDER BY domain ASC"
        )
        .select()
        .await?;

        let mut domains = Vec::with_capacity(rows.len());
        for row in rows {
            domains.push(DomainSummary {
                domain: row.try_get("domain")?,
                enabled: row.try_get("enabled")?,
                worker_secret_last4: row.try_get("worker_secret_last4")?,
                cf_credential_last4: row.try_get("cf_credential_last4")?,
            });
        }

        Ok(Json(domains))
    }

    /// `POST /api/mail/domains` — add or update a Domain.
    pub async fn save_domain(mailbox: Inject<Mailbox>, request: Request) -> laravel::Result<Response> {
        let input: SaveDomainInput = request.json()?;
        let domain = normalize_domain(&input.domain)?;

        let provided_secret = match input.worker_secret {
            Some(s) if !s.is_empty() => {
                if s.chars().count() < MIN_CUSTOM_SECRET_LEN {
                    return Err(MailFailure(format!(
                        "worker_secret must be at least {MIN_CUSTOM_SECRET_LEN} characters"
                    ))
                    .into());
                }
                Some(s)
            }
            _ => None,
        };

        let provided_cf = match input.cf_credential {
            Some(c) if !c.trim().is_empty() => Some(c),
            _ => None,
        };

        let existing = db::query!(
            "SELECT enabled, worker_secret_hash, worker_secret_last4, cf_credential_last4 \
             FROM mail_domains WHERE domain = {domain} LIMIT 1"
        )
        .select_one()
        .await?;

        let created = existing.is_none();
        let now = laravel::now();

        let (enabled, secret_last4, cf_last4, generated_secret) = match existing {
            Some(row) => {
                let existing_enabled: bool = row.try_get("enabled")?;
                let existing_hash: String = row.try_get("worker_secret_hash")?;
                let existing_last4: String = row.try_get("worker_secret_last4")?;
                let existing_cf_last4: Option<String> = row.try_get("cf_credential_last4")?;

                let enabled = input.enabled.unwrap_or(existing_enabled);
                let (hash, last4, generated) = match provided_secret {
                    Some(secret) => (hash_worker_secret(&secret), last_four(&secret), None),
                    None => (existing_hash, existing_last4, None),
                };

                let cf_last4 = match provided_cf {
                    Some(ref cred) => {
                        mailbox.store().seal(&credential_name(&domain), cred).await?;
                        Some(last_four(cred))
                    }
                    None => existing_cf_last4,
                };

                db::query!(
                    "UPDATE mail_domains \
                     SET enabled = {enabled}, worker_secret_hash = {hash}, \
                         worker_secret_last4 = {last4}, cf_credential_last4 = {cf_last4}, \
                         updated_at = {now} \
                     WHERE domain = {domain}"
                )
                .update()
                .await?;

                (enabled, last4, cf_last4, generated)
            }
            None => {
                let enabled = input.enabled.unwrap_or(true);
                let (hash, last4, generated) = match provided_secret {
                    Some(secret) => (hash_worker_secret(&secret), last_four(&secret), None),
                    None => {
                        let secret = generate_worker_secret()?;
                        (hash_worker_secret(&secret), last_four(&secret), Some(secret))
                    }
                };

                let cf_last4 = match provided_cf {
                    Some(ref cred) => {
                        mailbox.store().seal(&credential_name(&domain), cred).await?;
                        Some(last_four(cred))
                    }
                    None => None,
                };

                db::query!(
                    "INSERT INTO mail_domains \
                     (domain, enabled, worker_secret_hash, worker_secret_last4, cf_credential_last4, created_at, updated_at) \
                     VALUES ({domain}, {enabled}, {hash}, {last4}, {cf_last4}, {now}, {now})"
                )
                .insert()
                .await?;

                (enabled, last4, cf_last4, generated)
            }
        };

        let result = SaveDomainResult {
            domain,
            enabled,
            worker_secret_last4: secret_last4,
            cf_credential_last4: cf_last4,
            created,
            worker_secret: generated_secret,
        };

        if created {
            Ok(Created(result).into_response())
        } else {
            Ok(Json(result).into_response())
        }
    }

    /// `POST /api/mail/domains/{domain}/toggle` — enable or disable a Domain.
    pub async fn toggle_domain(
        Params(domain_param): Params<String>,
        request: Request,
    ) -> laravel::Result<Json<DomainSummary>> {
        let domain = normalize_domain(&domain_param)?;
        let has_body = request
            .content()
            .is_some_and(|b| !b.iter().all(u8::is_ascii_whitespace));
        let toggle: ToggleDomainInput = if has_body {
            request.json()?
        } else {
            ToggleDomainInput { enabled: None }
        };

        let row = db::query!(
            "SELECT enabled, worker_secret_last4, cf_credential_last4 \
             FROM mail_domains WHERE domain = {domain} LIMIT 1"
        )
        .select_one()
        .await?
        .ok_or_else(|| MailNotFound(format!("domain `{domain}` is not onboarded")))?;

        let current_enabled: bool = row.try_get("enabled")?;
        let worker_secret_last4: String = row.try_get("worker_secret_last4")?;
        let cf_credential_last4: Option<String> = row.try_get("cf_credential_last4")?;
        let next_enabled = toggle.enabled.unwrap_or(!current_enabled);
        let now = laravel::now();

        db::query!("UPDATE mail_domains SET enabled = {next_enabled}, updated_at = {now} WHERE domain = {domain}")
            .update()
            .await?;

        Ok(Json(DomainSummary {
            domain,
            enabled: next_enabled,
            worker_secret_last4,
            cf_credential_last4,
        }))
    }

    /// `DELETE /api/mail/domains/{domain}` — remove a Domain and all its stored Emails.
    pub async fn delete_domain(
        mailbox: Inject<Mailbox>,
        Params(domain_param): Params<String>,
    ) -> laravel::Result<Json<serde_json::Value>> {
        let domain = normalize_domain(&domain_param)?;

        let deleted_emails = db::transaction(async |tx| {
            let exists = db::query!(tx, "SELECT id FROM mail_domains WHERE domain = {domain} LIMIT 1")
                .select_one()
                .await?;

            if exists.is_none() {
                return Err(MailNotFound(format!("domain `{domain}` is not onboarded")).into());
            }

            let removed_emails = db::query!(tx, "DELETE FROM mail_emails WHERE domain = {domain}")
                .delete()
                .await?;
            db::query!(tx, "DELETE FROM mail_domains WHERE domain = {domain}")
                .delete()
                .await?;

            Ok(removed_emails)
        })
        .await?;

        mailbox.store().forget(&credential_name(&domain)).await?;

        Ok(Json(serde_json::json!({
            "deleted": true,
            "domain": domain,
            "deleted_emails": deleted_emails,
        })))
    }

    /// `POST /api/mail/ingest` — ingest raw RFC 5322 email authenticated by
    /// `X-Qgateway-Mail-Secret`.
    pub async fn ingest(request: Request) -> laravel::Result<Created<StoredEmail>> {
        let provided_secret = request
            .header(SECRET_HEADER)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| MailUnauthorized(format!("missing `{SECRET_HEADER}` header")))?;

        let content_type = request.header("content-type").unwrap_or_default().to_ascii_lowercase();

        let (raw_address, explicit_domain, raw_rfc5322) =
            if content_type.starts_with("message/rfc822") || content_type.starts_with("text/plain") {
                let query: MessagesQuery = request.query().await?;
                let addr = query.address.ok_or_else(|| {
                    MailFailure("address query parameter is required for raw RFC 5322 ingest".to_owned())
                })?;
                let body = request
                    .content()
                    .ok_or_else(|| MailFailure("empty request body".to_owned()))?;
                if body.len() > MAX_MESSAGE_BYTES {
                    return Err(MailFailure(format!("email exceeds maximum size of {MAX_MESSAGE_BYTES} bytes")).into());
                }
                (addr, None, body.to_vec())
            } else {
                let payload: IngestEmailInput = request.json()?;
                let addr = payload
                    .to
                    .or(payload.address)
                    .ok_or_else(|| MailFailure("recipient `to` (or `address`) is required".to_owned()))?;
                let raw = payload
                    .raw_rfc5322
                    .or(payload.raw)
                    .ok_or_else(|| MailFailure("raw RFC 5322 body (`raw_rfc5322` or `raw`) is required".to_owned()))?;
                if raw.len() > MAX_MESSAGE_BYTES {
                    return Err(MailFailure(format!("email exceeds maximum size of {MAX_MESSAGE_BYTES} bytes")).into());
                }
                (addr, payload.domain, raw.into_bytes())
            };

        let (address, domain) = parse_address(&raw_address)?;

        if let Some(ref declared) = explicit_domain {
            let declared_norm = normalize_domain(declared)?;
            if declared_norm != domain {
                return Err(MailFailure(format!(
                    "payload domain `{declared_norm}` does not match recipient domain `{domain}`"
                ))
                .into());
            }
        }

        let domain_row =
            db::query!("SELECT enabled, worker_secret_hash FROM mail_domains WHERE domain = {domain} LIMIT 1")
                .select_one()
                .await?
                .ok_or_else(|| MailUnauthorized("invalid mail worker secret".to_owned()))?;

        let expected_hash: String = domain_row.try_get("worker_secret_hash")?;
        if !verify_worker_secret(provided_secret, &expected_hash) {
            return Err(MailUnauthorized("invalid mail worker secret".to_owned()).into());
        }

        let enabled: bool = domain_row.try_get("enabled")?;
        if !enabled {
            return Err(MailFailure(format!("domain `{domain}` is disabled")).into());
        }

        let parsed =
            parse_email(&raw_rfc5322).map_err(|msg| MailFailure(format!("could not parse RFC 5322 email: {msg}")))?;

        // Belt-and-suspenders C10 guarantee: ensure sanitized HTML has passed
        // through the sanitizer before persistence.
        let sanitized_html = parsed.sanitized_html.map(|html| sanitize_html(&html));
        let codes = extract_codes(&parsed.text_body, sanitized_html.as_deref());
        let links = extract_links(&parsed.text_body, sanitized_html.as_deref());

        let codes_json =
            serde_json::to_string(&codes).map_err(|err| laravel::Error::msg(format!("serialize codes: {err}")))?;
        let links_json =
            serde_json::to_string(&links).map_err(|err| laravel::Error::msg(format!("serialize links: {err}")))?;
        let attachments_json = serde_json::to_string(&parsed.attachments)
            .map_err(|err| laravel::Error::msg(format!("serialize attachments: {err}")))?;
        let received_at = laravel::now().timestamp().to_string();

        let id = db::query!(
            "INSERT INTO mail_emails \
             (address, domain, sender, subject, text_body, sanitized_html, attachments_json, codes_json, links_json, received_at, created_at, updated_at) \
             VALUES ({address}, {domain}, {parsed.sender}, {parsed.subject}, {parsed.text_body}, {sanitized_html}, {attachments_json}, {codes_json}, {links_json}, {received_at}, {received_at}, {received_at}) \
             RETURNING id"
        )
        .insert_returning_id()
        .await?
        .ok_or_else(|| laravel::Error::msg("inserting mail_emails did not return an id"))?;

        Ok(Created(StoredEmail {
            id,
            address,
            domain,
            sender: parsed.sender,
            subject: parsed.subject,
            text_body: parsed.text_body,
            sanitized_html,
            attachments: parsed.attachments,
            codes,
            links,
            received_at,
        }))
    }

    /// `GET /api/mail/messages?address=<addr>` — list stored Emails for an
    /// Address when its Domain is enabled. Addresses are never stored in a table
    /// of their own.
    pub async fn messages(Query(query): Query<MessagesQuery>) -> laravel::Result<Json<serde_json::Value>> {
        let raw_address = query
            .address
            .ok_or_else(|| MailFailure("address query parameter is required".to_owned()))?;
        let (address, domain) = parse_address(&raw_address)?;

        let domain_row = db::query!("SELECT enabled FROM mail_domains WHERE domain = {domain} LIMIT 1")
            .select_one()
            .await?
            .ok_or_else(|| MailNotFound(format!("domain `{domain}` is not onboarded")))?;

        let enabled: bool = domain_row.try_get("enabled")?;
        if !enabled {
            return Err(MailFailure(format!("domain `{domain}` is disabled")).into());
        }

        let rows = db::query!(
            "SELECT id, address, domain, sender, subject, text_body, sanitized_html, attachments_json, codes_json, links_json, received_at \
             FROM mail_emails WHERE address = {address} ORDER BY id DESC LIMIT 100"
        )
        .select()
        .await?;

        let mut emails = Vec::with_capacity(rows.len());
        for row in rows {
            let attachments_raw: String = row.try_get("attachments_json")?;
            let codes_raw: String = row.try_get("codes_json")?;
            let links_raw: String = row.try_get("links_json")?;

            emails.push(StoredEmail {
                id: row.try_get("id")?,
                address: row.try_get("address")?,
                domain: row.try_get("domain")?,
                sender: row.try_get("sender")?,
                subject: row.try_get("subject")?,
                text_body: row.try_get("text_body")?,
                sanitized_html: row.try_get("sanitized_html")?,
                attachments: serde_json::from_str(&attachments_raw).unwrap_or_default(),
                codes: serde_json::from_str(&codes_raw).unwrap_or_default(),
                links: serde_json::from_str(&links_raw).unwrap_or_default(),
                received_at: row.try_get("received_at")?,
            });
        }

        Ok(Json(serde_json::json!({
            "address": address,
            "domain": domain,
            "emails": emails,
        })))
    }

    /// `POST /api/mail/extract` — extract ranked codes, links and sanitized HTML
    /// without storing anything.
    pub async fn extract(request: Request) -> laravel::Result<Json<ExtractResult>> {
        let input: ExtractInput = request.json()?;

        let has_raw = input.raw.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_html = input.html.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_text = input.text.as_deref().is_some_and(|s| !s.trim().is_empty());

        if !has_raw && !has_html && !has_text {
            return Err(MailFailure("at least one of `raw`, `html`, or `text` must be non-empty".to_owned()).into());
        }

        let (text_body, sanitized_html) = if has_raw {
            let parsed = parse_email(input.raw.as_deref().unwrap_or_default().as_bytes())
                .map_err(|msg| MailFailure(format!("could not parse RFC 5322 email: {msg}")))?;
            let clean_html = parsed.sanitized_html.map(|h| sanitize_html(&h));
            let mut combined = parsed.text_body;
            if let Some(subj) = input.subject.filter(|s| !s.trim().is_empty())
                && parsed.subject.is_empty()
            {
                combined = format!("{subj}\n{combined}");
            }
            (combined, clean_html)
        } else {
            let clean_html = input.html.filter(|s| !s.trim().is_empty()).map(|h| sanitize_html(&h));
            let text = match input.text.filter(|s| !s.trim().is_empty()) {
                Some(t) => t,
                None => clean_html.as_deref().map(html_to_clean_text).unwrap_or_default(),
            };
            (text, clean_html)
        };

        let codes = extract_codes(&text_body, sanitized_html.as_deref());
        let links = extract_links(&text_body, sanitized_html.as_deref());

        Ok(Json(ExtractResult {
            codes,
            links,
            sanitized_html,
            text_body,
        }))
    }

    /// `GET /api/mail/worker-script?domain=<domain>` — generate the standalone
    /// Cloudflare Mail Worker ES module for an onboarded Domain (no secrets embedded).
    pub async fn worker_script(Query(query): Query<WorkerScriptQuery>) -> laravel::Result<Response> {
        let raw_domain = query
            .domain
            .ok_or_else(|| MailFailure("domain query parameter is required".to_owned()))?;
        let domain = normalize_domain(&raw_domain)?;

        let exists = db::query!("SELECT id FROM mail_domains WHERE domain = {domain} LIMIT 1")
            .select_one()
            .await?;

        if exists.is_none() {
            return Err(MailNotFound(format!("domain `{domain}` is not onboarded")).into());
        }

        let ingest_url = match query.ingest_url.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(raw) => {
                let parsed =
                    Url::parse(raw.trim()).map_err(|_| MailFailure("ingest_url must be a valid URL".to_owned()))?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return Err(MailFailure(
                        "ingest_url must be an http or https URL without embedded credentials".to_owned(),
                    )
                    .into());
                }
                Some(parsed.to_string())
            }
            None => None,
        };

        let script = generate_worker_script(&domain, ingest_url.as_deref());
        let mut safe_script = String::with_capacity(script.len());
        for ch in script.chars() {
            if ch == '\u{2028}' || ch == '\u{2029}' {
                let _ = write!(safe_script, "\\u{:04X}", ch as u32);
            } else {
                safe_script.push(ch);
            }
        }

        Ok((
            [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
            safe_script,
        )
            .into_response())
    }
}
