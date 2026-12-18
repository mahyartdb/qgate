//! Page handlers for the Capability pages the application crate owns
//! (DESIGN.md §2, ADR 0001). Backend crates expose services and JSON
//! routes; every Inertia page lives here.

use laravel::db;
use laravel::inertia::{self, Page, props};
use serde_json::json;

/// `GET /llm`: Endpoints and LLM Keys. Credentials and Keys show only
/// prefixes / last four characters, never stored hashes or ciphertext.
pub async fn llm_index() -> laravel::Result<Page> {
    let ep_rows = db::query!(
        "SELECT id, name, base_url, shape, credential_last4, exit_name, enabled \
         FROM llm_endpoints ORDER BY name ASC"
    )
    .select()
    .await?;

    let model_rows = db::query!("SELECT endpoint_id, model_id FROM llm_models ORDER BY model_id ASC")
        .select()
        .await?;

    let mut models_by_ep: std::collections::BTreeMap<i64, Vec<serde_json::Value>> = std::collections::BTreeMap::new();
    for row in model_rows {
        let ep_id: i64 = row.try_get("endpoint_id")?;
        let model_id: String = row.try_get("model_id")?;
        models_by_ep
            .entry(ep_id)
            .or_default()
            .push(json!({ "model_id": model_id }));
    }

    let endpoints: Vec<_> = ep_rows
        .iter()
        .map(|row| {
            let id: i64 = row.try_get("id").unwrap_or_default();
            let models = models_by_ep.remove(&id).unwrap_or_default();
            json!({
                "name": row.try_get::<String>("name").unwrap_or_default(),
                "base_url": row.try_get::<String>("base_url").unwrap_or_default(),
                "shape": row.try_get::<String>("shape").unwrap_or_default(),
                "credential_last4": row.try_get::<Option<String>>("credential_last4").ok().flatten(),
                "exit_name": row.try_get::<Option<String>>("exit_name").ok().flatten(),
                "enabled": row.try_get::<bool>("enabled").unwrap_or(true),
                "models": models,
            })
        })
        .collect();

    let key_rows = db::query!(
        "SELECT id, name, prefix, allowed_models_json, expires_at, disabled \
         FROM llm_keys ORDER BY id DESC"
    )
    .select()
    .await?;

    let keys: Vec<_> = key_rows
        .iter()
        .map(|row| {
            let allowed: Option<Vec<String>> = row
                .try_get::<Option<String>>("allowed_models_json")
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok());
            json!({
                "id": row.try_get::<i64>("id").unwrap_or_default(),
                "name": row.try_get::<String>("name").unwrap_or_default(),
                "prefix": row.try_get::<String>("prefix").unwrap_or_default(),
                "disabled": row.try_get::<bool>("disabled").unwrap_or(false),
                "allowed_models": allowed,
                "expires_at": row.try_get::<Option<i64>>("expires_at").ok().flatten(),
            })
        })
        .collect();

    Ok(inertia::render(
        "Llm/Index",
        props! { endpoints => endpoints, keys => keys },
    ))
}

/// `GET /mail`: Onboarded Mailbox Domains. Secrets show only last four
/// characters.
pub async fn mail_index() -> laravel::Result<Page> {
    let rows = db::query!(
        "SELECT domain, enabled, worker_secret_last4, cf_credential_last4 \
         FROM mail_domains ORDER BY domain ASC"
    )
    .select()
    .await?;

    let domains: Vec<_> = rows
        .iter()
        .map(|row| {
            json!({
                "domain": row.try_get::<String>("domain").unwrap_or_default(),
                "enabled": row.try_get::<bool>("enabled").unwrap_or(true),
                "worker_secret_last4": row.try_get::<Option<String>>("worker_secret_last4").ok().flatten(),
                "cf_credential_last4": row.try_get::<Option<String>>("cf_credential_last4").ok().flatten(),
            })
        })
        .collect();

    Ok(inertia::render("Mail/Index", props! { domains => domains }))
}

/// `GET /proxy`: Configured Proxies, loopback listener addresses, and
/// latest Check status. Never passes credentials or private keys.
pub async fn proxy_index() -> laravel::Result<Page> {
    let rows = db::query!(
        "SELECT name, kind, enabled, ready, listen_port, region, \
         last_check_ok, last_check_ms, last_error \
         FROM proxies ORDER BY name ASC"
    )
    .select()
    .await?;

    let proxies: Vec<_> = rows
        .iter()
        .map(|row| {
            let port = u16::try_from(row.try_get::<i64>("listen_port").unwrap_or_default()).unwrap_or(0);
            let address = if qgateway_proxy::is_listener_port(port) {
                Some(format!("socks5h://127.0.0.1:{port}"))
            } else {
                None
            };
            let last_check = row.try_get::<Option<bool>>("last_check_ok").ok().flatten().map(|ok| {
                json!({
                    "ok": ok,
                    "latency_ms": row.try_get::<Option<i64>>("last_check_ms").ok().flatten(),
                    "error": row.try_get::<Option<String>>("last_error").ok().flatten(),
                })
            });

            json!({
                "name": row.try_get::<String>("name").unwrap_or_default(),
                "kind": row.try_get::<String>("kind").unwrap_or_default(),
                "enabled": row.try_get::<bool>("enabled").unwrap_or(true),
                "ready": row.try_get::<bool>("ready").unwrap_or(false),
                "address": address,
                "region": row.try_get::<Option<String>>("region").ok().flatten(),
                "last_error": row.try_get::<Option<String>>("last_error").ok().flatten(),
                "last_check": last_check,
            })
        })
        .collect();

    Ok(inertia::render("Proxy/Index", props! { proxies => proxies }))
}

/// `GET /relay`: Deployed Relays with their Allowlists and last-four
/// secret display. Never passes Relay secrets or platform Credentials.
pub async fn relay_index() -> laravel::Result<Page> {
    let rows = db::query!(
        "SELECT name, platform, endpoint_url, allowlist_json, secret_last4, enabled \
         FROM relays ORDER BY name ASC"
    )
    .select()
    .await?;

    let relays: Vec<_> = rows
        .iter()
        .map(|row| {
            let allowlist: Vec<String> = row
                .try_get::<String>("allowlist_json")
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            json!({
                "name": row.try_get::<String>("name").unwrap_or_default(),
                "platform": row.try_get::<String>("platform").unwrap_or_default(),
                "endpoint_url": row.try_get::<String>("endpoint_url").unwrap_or_default(),
                "allowlist": allowlist,
                "secret_last4": row.try_get::<Option<String>>("secret_last4").ok().flatten(),
                "enabled": row.try_get::<bool>("enabled").unwrap_or(true),
            })
        })
        .collect();

    Ok(inertia::render("Relay/Index", props! { relays => relays }))
}
