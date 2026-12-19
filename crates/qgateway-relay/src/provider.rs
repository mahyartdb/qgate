//! Relays' routes, migrations, service registration, and handlers
//! (GLOSSARY.md, Relays; DESIGN.md §8).

use std::net::IpAddr;

use laravel::container::{Inject, Registrar};
use laravel::db;
use laravel::foundation::ServiceProvider;
use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::routing::{Params, Router};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::allowlist::{Platform, generate_relay_secret, last4_chars, normalize_allowlist, validate_relay_name};
use crate::seam::{DeployError, RelayService, platform_credential_key, relay_secret_key};
use crate::templates::script_for;
use crate::terms::terms_warning;

/// One route group under the Interface's `/api` prefix (DESIGN.md §8):
/// `EncryptCookies` + `StartSession` so the Console reaches every
/// handler with the Owner's Session and a local Client reaches the same
/// handler with none.
fn routes(route: &mut Router) {
    route.group(|route| {
        route.get("/relay", handler::list);
        route.get("/relay/terms", handler::terms);
        route.post("/relay/deploy", handler::deploy);
        route.post("/relay/{name}/allowlist", handler::update_allowlist);
        route.get("/relay/{name}/script", handler::script);
        route.delete("/relay/{name}", handler::remove);
    });
}

/// The Relays Capability's service provider: routes, migrations, and the
/// default `RelayService` over the `SecretStore` and `DeployTransport` seams.
#[derive(Debug)]
pub struct RelayServiceProvider;

impl ServiceProvider for RelayServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.routing().api(routes);
        app.migrations().add(crate::migrations());
        app.instance(RelayService::with_defaults());
    }
}

/// Stored Relay metadata returned by `GET /api/relay`.
///
/// Never carries the raw Relay secret, its hash, or any platform Credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, db::FromRow)]
pub struct RelaySummary {
    pub id: i64,
    pub name: String,
    pub platform: String,
    pub endpoint_url: String,
    pub allowlist_json: String,
    pub secret_last4: String,
    pub platform_credential_last4: Option<String>,
    /// The platform's own id for what was deployed, when removal needs it.
    pub platform_resource_id: Option<String>,
    pub enabled: bool,
    pub deployed_at: String,
}

/// Request body for `POST /api/relay/deploy`.
#[derive(Debug, Clone, Deserialize)]
pub struct DeployRelayRequest {
    pub name: String,
    pub platform: String,
    pub allowlist: Vec<String>,
    pub platform_credential: String,
    #[serde(default)]
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub acknowledge_terms: bool,
}

/// Request body for `POST /api/relay/{name}/allowlist`.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateAllowlistRequest {
    pub allowlist: Vec<String>,
}

#[derive(Debug, Serialize)]
struct TermsRequiredResponse {
    error: &'static str,
    acknowledge_terms_required: bool,
    terms: crate::terms::TermsWarning,
}

#[derive(Debug, Serialize)]
struct ListRelaysResponse {
    relays: Vec<RelayView>,
}

#[derive(Debug, Serialize)]
struct RelayView {
    id: i64,
    name: String,
    platform: String,
    endpoint_url: String,
    allowlist: Vec<String>,
    secret_last4: String,
    platform_credential_last4: Option<String>,
    platform_resource_id: Option<String>,
    enabled: bool,
    deployed_at: String,
}

#[derive(Debug, Serialize)]
struct DeployRelayResponse {
    name: String,
    platform: String,
    endpoint_url: String,
    allowlist: Vec<String>,
    /// Returned ONCE on deploy; never stored in plaintext and never
    /// returned by any other route.
    relay_secret: String,
    secret_last4: String,
    platform_credential_last4: String,
    deployed_at: String,
    script: String,
}

#[derive(Debug, Serialize)]
struct AllowlistResponse {
    name: String,
    allowlist: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ScriptResponse {
    name: String,
    platform: String,
    script: String,
}

fn json_response<T: Serialize>(status: StatusCode, body: &T) -> Response {
    let bytes = serde_json::to_vec(body).expect("JSON response serializes");
    Response::new(bytes)
        .with_status(status)
        .with_header("content-type", "application/json")
}

fn now_iso8601() -> String {
    laravel::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn validate_endpoint_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).map_err(|_| "endpoint_url must be a valid URL".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("endpoint_url must use http or https".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("endpoint_url must not contain userinfo".to_owned());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "endpoint_url must include a host".to_owned())?;
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err("endpoint_url must not point to localhost".to_owned());
    }
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        let loopback_or_unspecified = match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified() || v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
        };
        if loopback_or_unspecified {
            return Err("endpoint_url must not point to a loopback or private IP".to_owned());
        }
    }
    Ok(trimmed.to_owned())
}

fn parse_json_body<T: for<'de> Deserialize<'de>>(request: &Request) -> laravel::Result<T> {
    let is_json = request
        .header("content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("application/json"));
    if !is_json {
        return Err(laravel::abort_with(415, "Content-Type must be application/json"));
    }
    let Some(bytes) = request.content() else {
        return Err(laravel::abort_with(400, "request body is required"));
    };
    serde_json::from_slice(bytes).map_err(|error| laravel::abort_with(400, format!("invalid JSON body: {error}")))
}

pub mod handler {
    use super::*;

    /// `GET /api/relay` — list all Relays (never returns raw secrets or credentials).
    pub async fn list() -> laravel::Result<Response> {
        let rows = db::query!(
            "SELECT id, name, platform, endpoint_url, allowlist_json, secret_last4, platform_credential_last4, platform_resource_id, enabled, deployed_at FROM relays ORDER BY name ASC"
        )
        .select_as::<RelaySummary>()
        .await?;

        let relays = rows
            .into_iter()
            .map(|row| {
                let allowlist: Vec<String> = serde_json::from_str(&row.allowlist_json).unwrap_or_default();
                RelayView {
                    id: row.id,
                    name: row.name,
                    platform: row.platform,
                    endpoint_url: row.endpoint_url,
                    allowlist,
                    secret_last4: row.secret_last4,
                    platform_credential_last4: row.platform_credential_last4,
                    platform_resource_id: row.platform_resource_id,
                    enabled: row.enabled,
                    deployed_at: row.deployed_at,
                }
            })
            .collect();

        Ok(json_response(StatusCode::OK, &ListRelaysResponse { relays }))
    }

    /// `GET /api/relay/terms?platform=<cloudflare|vercel|netlify>` — platform terms warning.
    pub async fn terms(request: Request) -> laravel::Result<Response> {
        let query = request.uri().query().unwrap_or_default();
        let raw_platform = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "platform")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();

        let Some(platform) = Platform::parse(&raw_platform) else {
            return Err(laravel::abort_with(
                422,
                "platform query parameter must be one of: cloudflare, vercel, netlify",
            ));
        };

        let warning = terms_warning(platform);
        Ok(json_response(StatusCode::OK, &warning))
    }

    /// `POST /api/relay/deploy` — validate terms gate, name, Allowlist, and platform;
    /// generate `qgr_...` Relay secret (returned ONCE), seal via `SecretStore`,
    /// deploy via `DeployTransport`, store ONLY SHA-256 hash + last4 in SQLite.
    pub async fn deploy(relays: Inject<RelayService>, request: Request) -> laravel::Result<Response> {
        let input: DeployRelayRequest = parse_json_body(&request)?;
        let Some(platform) = Platform::parse(&input.platform) else {
            return Err(laravel::abort_with(
                422,
                "platform must be one of: cloudflare, vercel, netlify",
            ));
        };

        if !input.acknowledge_terms {
            let warning = terms_warning(platform);
            return Ok(json_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                &TermsRequiredResponse {
                    error: "platform terms must be acknowledged before deploying",
                    acknowledge_terms_required: true,
                    terms: warning,
                },
            ));
        }

        let name = validate_relay_name(&input.name).map_err(|error| laravel::abort_with(422, error.message))?;

        let allowlist =
            normalize_allowlist(&input.allowlist).map_err(|error| laravel::abort_with(422, error.message))?;

        if input.platform_credential.trim().is_empty() {
            return Err(laravel::abort_with(
                422,
                "platform_credential is required to deploy a Relay",
            ));
        }

        if let Some(ref raw_url) = input.endpoint_url
            && !raw_url.trim().is_empty()
        {
            validate_endpoint_url(raw_url).map_err(|msg| laravel::abort_with(422, msg))?;
        }

        let existing_name = name.clone();
        let existing = db::query!("SELECT id FROM relays WHERE name = {existing_name}")
            .scalar::<i64>()
            .await?;
        if existing.is_some() {
            return Err(laravel::abort_with(
                409,
                format!("a Relay named `{name}` already exists"),
            ));
        }

        let generated = generate_relay_secret();
        let credential = input.platform_credential.trim();
        let credential_last4 = last4_chars(credential);
        let script = script_for(platform, &allowlist);

        // Seal both the platform Credential and the Relay secret through the
        // SecretStore seam so nothing sensitive touches SQLite in plaintext.
        relays
            .store()
            .seal(&platform_credential_key(&name), credential)
            .await
            .map_err(|error| laravel::abort_with(500, format!("failed to seal platform Credential: {error}")))?;
        if let Err(error) = relays.store().seal(&relay_secret_key(&name), &generated.secret).await {
            let _ = relays.store().forget(&platform_credential_key(&name)).await;
            return Err(laravel::abort_with(
                500,
                format!("failed to seal Relay secret: {error}"),
            ));
        }

        let outcome = match relays
            .transport()
            .deploy(platform, &name, &script, &generated.secret, credential)
            .await
        {
            Ok(outcome) => outcome,
            Err(DeployError { message }) => {
                let _ = relays.store().forget(&platform_credential_key(&name)).await;
                let _ = relays.store().forget(&relay_secret_key(&name)).await;
                return Err(laravel::abort_with(502, message));
            }
        };

        let endpoint_url = input
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(outcome.endpoint_url);

        if let Err(msg) = validate_endpoint_url(&endpoint_url) {
            let _ = relays.store().forget(&platform_credential_key(&name)).await;
            let _ = relays.store().forget(&relay_secret_key(&name)).await;
            return Err(laravel::abort_with(422, msg));
        }

        let allowlist_json = serde_json::to_string(&allowlist).expect("Vec<String> serializes");
        let deployed_at = now_iso8601();

        let insert_name = name.clone();
        let insert_platform = platform.as_str().to_owned();
        let insert_endpoint = endpoint_url.clone();
        let insert_allowlist = allowlist_json.clone();
        let insert_hash = generated.secret_hash.clone();
        let insert_secret_last4 = generated.last4.clone();
        let insert_cred_last4 = credential_last4.clone();
        let insert_resource_id = outcome.platform_resource_id.clone();
        let insert_enabled = true;
        let insert_deployed = deployed_at.clone();
        let insert_now = deployed_at.clone();

        let insert_result = db::query!(
            "INSERT INTO relays (name, platform, endpoint_url, allowlist_json, secret_hash, secret_last4, platform_credential_last4, platform_resource_id, enabled, deployed_at, created_at, updated_at) VALUES ({insert_name}, {insert_platform}, {insert_endpoint}, {insert_allowlist}, {insert_hash}, {insert_secret_last4}, {insert_cred_last4}, {insert_resource_id}, {insert_enabled}, {insert_deployed}, {insert_now}, {insert_now})"
        )
        .insert()
        .await;

        if let Err(error) = insert_result {
            let _ = relays.store().forget(&platform_credential_key(&name)).await;
            let _ = relays.store().forget(&relay_secret_key(&name)).await;
            if db::is_unique_violation(&error) {
                return Err(laravel::abort_with(
                    409,
                    format!("a Relay named `{name}` already exists"),
                ));
            }
            return Err(error);
        }

        Ok(json_response(
            StatusCode::OK,
            &DeployRelayResponse {
                name,
                platform: platform.as_str().to_owned(),
                endpoint_url,
                allowlist,
                relay_secret: generated.secret,
                secret_last4: generated.last4,
                platform_credential_last4: credential_last4,
                deployed_at,
                script,
            },
        ))
    }

    /// `POST /api/relay/{name}/allowlist` — replace a Relay's Allowlist after
    /// strict hostname validation.
    pub async fn update_allowlist(Params(name): Params<String>, request: Request) -> laravel::Result<Response> {
        let input: UpdateAllowlistRequest = parse_json_body(&request)?;
        let allowlist =
            normalize_allowlist(&input.allowlist).map_err(|error| laravel::abort_with(422, error.message))?;
        let allowlist_json = serde_json::to_string(&allowlist).expect("Vec<String> serializes");
        let updated_at = now_iso8601();

        let affected = db::query!(
            "UPDATE relays SET allowlist_json = {allowlist_json}, updated_at = {updated_at} WHERE name = {name}"
        )
        .update()
        .await?;

        if affected == 0 {
            return Err(laravel::abort_with(404, format!("no Relay named `{name}` exists")));
        }

        Ok(json_response(StatusCode::OK, &AllowlistResponse { name, allowlist }))
    }

    /// `GET /api/relay/{name}/script` — generated platform script with Allowlist
    /// baked in and `env.RELAY_SECRET` placeholder (NEVER the actual secret).
    pub async fn script(Params(name): Params<String>) -> laravel::Result<Response> {
        let row = db::query!("SELECT name, platform, allowlist_json FROM relays WHERE name = {name}")
            .select_one()
            .await?
            .ok_or_else(|| laravel::abort_with(404, format!("no Relay named `{name}` exists")))?;

        let stored_name: String = row.try_get("name")?;
        let platform_raw: String = row.try_get("platform")?;
        let allowlist_json: String = row.try_get("allowlist_json")?;

        let platform =
            Platform::parse(&platform_raw).ok_or_else(|| laravel::Error::msg("stored Relay platform is invalid"))?;
        let allowlist: Vec<String> = serde_json::from_str(&allowlist_json)
            .map_err(|_| laravel::Error::msg("stored Relay Allowlist is invalid JSON"))?;

        let script = script_for(platform, &allowlist);

        Ok(json_response(
            StatusCode::OK,
            &ScriptResponse {
                name: stored_name,
                platform: platform.as_str().to_owned(),
                script,
            },
        ))
    }

    /// `DELETE /api/relay/{name}` — remove Relay from platform, forget sealed
    /// secrets, and delete the database row.
    pub async fn remove(relays: Inject<RelayService>, Params(name): Params<String>) -> laravel::Result<NoContent> {
        let row = db::query!("SELECT name, platform, platform_resource_id FROM relays WHERE name = {name}")
            .select_one()
            .await?
            .ok_or_else(|| laravel::abort_with(404, format!("no Relay named `{name}` exists")))?;

        let stored_name: String = row.try_get("name")?;
        let platform_raw: String = row.try_get("platform")?;
        let platform_resource_id: Option<String> = row.try_get("platform_resource_id")?;
        let platform =
            Platform::parse(&platform_raw).ok_or_else(|| laravel::Error::msg("stored Relay platform is invalid"))?;

        let sealed_credential = relays
            .store()
            .open(&platform_credential_key(&stored_name))
            .await
            .map_err(|error| laravel::abort_with(500, format!("failed to read platform Credential: {error}")))?;

        relays
            .transport()
            .remove(
                platform,
                &stored_name,
                platform_resource_id.as_deref(),
                sealed_credential.as_deref(),
            )
            .await
            .map_err(|error| laravel::abort_with(502, error.message))?;

        let _ = relays.store().forget(&platform_credential_key(&stored_name)).await;
        let _ = relays.store().forget(&relay_secret_key(&stored_name)).await;

        db::query!("DELETE FROM relays WHERE name = {name}").delete().await?;

        Ok(NoContent)
    }
}
