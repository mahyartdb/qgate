//! Proxies ServiceProvider and `/api/proxy/*` HTTP handlers
//! (DESIGN.md §2, §3, §6, §8).
//!
//! Registers the crate's migrations, default [`ProxyService`] (overridable by
//! the application crate in `with_services`), server-only supervisor tick, and
//! `/api/proxy/*` routes. The application's `api` middleware group supplies
//! cookie decryption, the session, and the vault lock around them (DESIGN §7).
//!
//! Registers NO pages, NO Menu entries, NO Commands, and NO authentication
//! guard; `boot()` starts NO processes and performs NO I/O (DESIGN.md D5).

use laravel::container::{Inject, Registrar};
use laravel::db;
use laravel::foundation::ServiceProvider;
use laravel::routing::Router;
use laravel::time::ToSpan;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::checks::{CheckTarget, run_check};
use crate::import::{
    ImportError, OpenVpnCredentials, ProxyKind, StoredProxyConfig, check_chain_cycle, parse_openvpn, parse_proxy_url,
    parse_share_link, parse_wireguard_conf, validate_two_hop_chain,
};
use crate::mihomo::{allocate_listen_port, is_listener_port, validate_proxy_name};
use crate::psiphon::{uses_public_placeholders, validate_psiphon_config};
use crate::seam::{ProxyService, proxy_secret_key};
use crate::warp::{WarpIdentity, WarpStore};

/// 404 Failure returned when a Proxy or Subscription name does not exist.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, laravel::errors::Status)]
#[status(404)]
#[error("Proxy `{0}` was not found")]
pub struct ProxyNotFound(pub String);

/// 404 Failure returned when a Subscription name does not exist.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, laravel::errors::Status)]
#[status(404)]
#[error("Subscription `{0}` was not found")]
pub struct SubscriptionNotFound(pub String);

fn routes(route: &mut Router) {
    route.group(|route| {
        route.get("/proxy", handler::list);
        route.post("/proxy/import", handler::import);
        route.post("/proxy/{name}/enable", handler::enable);
        route.post("/proxy/{name}/disable", handler::disable);
        route.post("/proxy/{name}/check", handler::check);
        route.delete("/proxy/{name}", handler::delete);

        route.get("/proxy/subscriptions", handler::list_subscriptions);
        route.post("/proxy/subscriptions", handler::create_subscription);
        route.delete("/proxy/subscriptions/{name}", handler::delete_subscription);

        route.get("/proxy/mihomo/preview", handler::mihomo_preview);
    });
}

/// Server-only tick callback that polls the Dependency Supervisor.
///
/// Never runs in `boot()`, never runs in queue workers (`Host::Worker`), and
/// never runs in one-off CLI commands (`Host::Command`).
pub async fn supervisor_tick(service: Inject<ProxyService>) {
    let report = service.supervisor().tick();
    for name in &report.restarted {
        tracing::warn!(proxy = %name, "restarted supervised Proxy Dependency");
    }
    for name in &report.marked_unready {
        tracing::error!(proxy = %name, "Proxy Dependency exceeded restart cap; marked Unready");
    }

    // A fresh Host (or one whose vault just opened) has no managed child
    // yet: start mihomo for enabled mihomo-backed Proxies once the vault can
    // open their credentials. A crashed child is left to the backoff above,
    // and an Unready one stays unready until a Proxy mutation reconciles it.
    if service.store().is_open() {
        let binary = service.default_mihomo_binary_path();
        if binary.is_file() && service.supervisor().status("mihomo").is_none() {
            let _ = service.reconcile_mihomo(&binary).await;
        }
        // Psiphon children are keyed by Proxy name, so a Host that has just
        // opened its vault has none of them yet either.
        if let Err(error) = service.reconcile_psiphon().await {
            tracing::warn!(%error, "could not start Psiphon for enabled Proxies");
        }
    }
}

/// The Proxies Capability's ServiceProvider.
#[derive(Debug)]
pub struct ProxyServiceProvider;

impl ServiceProvider for ProxyServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.singleton(async |_| Ok(ProxyService::default_unbound()));

        app.routing().api(routes);
        app.migrations().add(crate::migrations());

        app.ticks()
            .every(2_i64.seconds(), supervisor_tick)
            .name("proxy:supervisor")
            .when(|host| host.is_server())
            .run_on_shutdown();

        let errors = app.errors();
        errors.dont_report::<ImportError>();
        errors.dont_report::<ProxyNotFound>();
        errors.dont_report::<SubscriptionNotFound>();
    }
}

#[derive(Debug, Deserialize)]
struct ImportRequest {
    name: String,
    kind: String,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    config: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    binary_path: Option<String>,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    hops: Option<Vec<String>>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    endpoint_override: Option<String>,
    #[serde(default)]
    warp_identity: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSubscriptionRequest {
    pub name: String,
    pub url: String,
}

fn proxy_address(listen_port: u16) -> String {
    format!("socks5h://127.0.0.1:{listen_port}")
}

async fn used_ports() -> laravel::Result<Vec<u16>> {
    let rows = db::query!("SELECT listen_port FROM proxies ORDER BY listen_port ASC")
        .select()
        .await?;
    let mut ports = Vec::with_capacity(rows.len());
    for row in rows {
        let raw: i64 = row.try_get("listen_port")?;
        if let Ok(port) = u16::try_from(raw) {
            ports.push(port);
        }
    }
    Ok(ports)
}

async fn load_proxy_row(name: &str) -> laravel::Result<Option<(String, bool, i64)>> {
    let Some(row) = db::query!("SELECT kind, enabled, listen_port FROM proxies WHERE name = {name} LIMIT 1")
        .select_one()
        .await?
    else {
        return Ok(None);
    };
    let kind: String = row.try_get("kind")?;
    let enabled: bool = row.try_get("enabled")?;
    let listen_port: i64 = row.try_get("listen_port")?;
    Ok(Some((kind, enabled, listen_port)))
}

pub mod handler {
    use super::*;

    /// `GET /api/proxy` — list every imported Proxy.
    ///
    /// Never returns credentials, passwords, private keys, or raw configs.
    pub async fn list() -> laravel::Result<laravel::axum::Json<Value>> {
        let rows = db::query!(
            "SELECT name, kind, enabled, ready, listen_port, region, \
             last_check_ok, last_check_ms, last_error \
             FROM proxies ORDER BY name ASC"
        )
        .select()
        .await?;

        let mut proxies = Vec::with_capacity(rows.len());
        for row in rows {
            let name: String = row.try_get("name")?;
            let kind: String = row.try_get("kind")?;
            let enabled: bool = row.try_get("enabled")?;
            let ready: bool = row.try_get("ready")?;
            let port_i64: i64 = row.try_get("listen_port")?;
            let port = u16::try_from(port_i64).unwrap_or(0);
            let region: Option<String> = row.try_get("region")?;
            let last_check_ok: Option<bool> = row.try_get("last_check_ok")?;
            let last_check_ms: Option<i64> = row.try_get("last_check_ms")?;
            let last_error: Option<String> = row.try_get("last_error")?;

            let last_check = last_check_ok.map(|ok| {
                json!({
                    "ok": ok,
                    "latency_ms": last_check_ms,
                    "error": last_error,
                })
            });

            proxies.push(json!({
                "name": name,
                "kind": kind,
                "enabled": enabled,
                "ready": ready,
                "address": if is_listener_port(port) { Some(proxy_address(port)) } else { None },
                "region": region,
                "last_check": last_check,
            }));
        }

        Ok(laravel::axum::Json(json!({ "proxies": proxies })))
    }

    /// `POST /api/proxy/import` — validate and store a Proxy, sealing all
    /// credentials via `SecretStore`.
    pub async fn import(
        service: Inject<ProxyService>,
        laravel::axum::Json(req): laravel::axum::Json<Value>,
    ) -> laravel::Result<laravel::axum::Json<Value>> {
        if service.store().is_noop() {
            return Err(ImportError::new(
                "cannot import Proxy: no SecretStore vault is bound (refusing to store credentials unsealed)",
            )
            .into());
        }

        let req: ImportRequest = serde_json::from_value(req).map_err(|e| {
            ImportError::new(format!(
                "invalid import payload (expected JSON with `name` and `kind`): {e}"
            ))
        })?;

        validate_proxy_name(&req.name).map_err(ImportError::new)?;

        let existing = load_proxy_row(&req.name).await?;
        if existing.is_some() {
            return Err(ImportError::new(format!(
                "Proxy `{}` already exists; delete it first or choose another name",
                req.name
            ))
            .into());
        }

        let kind = ProxyKind::parse(&req.kind)?;
        let used = used_ports().await?;
        let listen_port = allocate_listen_port(&used).map_err(ImportError::new)?;

        let (stored_config, region, provided_warp_identity): (StoredProxyConfig, Option<String>, Option<WarpIdentity>) =
            match kind {
                ProxyKind::ShareLink => {
                    let raw = req
                        .link
                        .as_deref()
                        .or(req.config.as_deref())
                        .ok_or_else(|| ImportError::new("share_link import requires `link`"))?;
                    let parsed = parse_share_link(&req.name, raw)?;
                    (
                        StoredProxyConfig::Mihomo {
                            outbound: Box::new(parsed.outbound),
                            upstream_hop: None,
                        },
                        None,
                        None,
                    )
                }
                ProxyKind::WireGuard => {
                    let raw = req
                        .config
                        .as_deref()
                        .or(req.link.as_deref())
                        .ok_or_else(|| ImportError::new("wireguard import requires `config` (.conf text)"))?;
                    let outbound = parse_wireguard_conf(&req.name, raw)?;
                    (
                        StoredProxyConfig::Mihomo {
                            outbound: Box::new(outbound),
                            upstream_hop: None,
                        },
                        None,
                        None,
                    )
                }
                ProxyKind::ProxyUrl => {
                    let raw = req
                        .url
                        .as_deref()
                        .or(req.link.as_deref())
                        .ok_or_else(|| ImportError::new("proxy_url import requires `url`"))?;
                    let (outbound, _) = parse_proxy_url(&req.name, raw)?;
                    (
                        StoredProxyConfig::Mihomo {
                            outbound: Box::new(outbound),
                            upstream_hop: None,
                        },
                        None,
                        None,
                    )
                }
                ProxyKind::OpenVpn => {
                    let raw = req
                        .config
                        .as_deref()
                        .ok_or_else(|| ImportError::new("openvpn import requires `config` (.ovpn text)"))?;
                    let outbound = parse_openvpn(
                        &req.name,
                        raw,
                        OpenVpnCredentials {
                            username: req.username,
                            password: req.password,
                        },
                    )?;
                    (
                        StoredProxyConfig::Mihomo {
                            outbound: Box::new(outbound),
                            upstream_hop: None,
                        },
                        None,
                        None,
                    )
                }
                ProxyKind::Psiphon => {
                    let binary_path = req.binary_path.as_deref().ok_or_else(|| {
                        ImportError::new("psiphon import requires `binary_path` (Qgateway bundles no binary)")
                    })?;
                    let config_json = req
                        .config
                        .as_deref()
                        .ok_or_else(|| ImportError::new("psiphon import requires `config` (JSON string)"))?;
                    let region = req.region.as_deref().unwrap_or("US");
                    let validated = validate_psiphon_config(binary_path, config_json, region, listen_port)?;
                    (
                        StoredProxyConfig::Psiphon {
                            binary_path: validated.binary_path,
                            config_json: validated.config_json,
                            region: validated.region.clone(),
                            uses_public_placeholders: uses_public_placeholders(config_json),
                        },
                        Some(validated.region),
                        None,
                    )
                }
                ProxyKind::Warp => {
                    if let Some(raw_identity) = req.warp_identity {
                        let identity: WarpIdentity = serde_json::from_value(raw_identity).map_err(|e| {
                            ImportError::new(format!("invalid `warp_identity` object for WARP Proxy: {e}"))
                        })?;
                        let outbound = identity.to_outbound(&req.name, req.endpoint_override.as_deref())?;
                        (
                            StoredProxyConfig::Mihomo {
                                outbound: Box::new(outbound),
                                upstream_hop: None,
                            },
                            Some("nearest".to_owned()),
                            Some(identity),
                        )
                    } else {
                        let warp_store = service.warp_store();
                        let (identity, _registered_new) = warp_store.load_or_register(&req.name, false).await?;
                        let outbound = identity.to_outbound(&req.name, req.endpoint_override.as_deref())?;
                        (
                            StoredProxyConfig::Mihomo {
                                outbound: Box::new(outbound),
                                upstream_hop: None,
                            },
                            Some("nearest".to_owned()),
                            None,
                        )
                    }
                }
                ProxyKind::Chain => {
                    let hops = req.hops.as_deref().ok_or_else(|| {
                        ImportError::new("chain import requires `hops` array of exactly 2 Proxy names")
                    })?;
                    let existing_rows =
                        db::query!("SELECT name, kind, upstream_chain_json FROM proxies ORDER BY name ASC")
                            .select()
                            .await?;

                    let mut known_outbounds: Vec<(String, bool)> = Vec::new();
                    let mut existing_hops: Vec<(String, Option<String>)> = Vec::new();
                    for row in existing_rows {
                        let n: String = row.try_get("name")?;
                        let k: String = row.try_get("kind")?;
                        let hop_json: Option<String> = row.try_get("upstream_chain_json")?;
                        let hop: Option<String> = hop_json
                            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                            .and_then(|v| v.into_iter().next());
                        // A chain is not a hop: chaining through one would make a
                        // path longer than the two hops a chain promises.
                        let chainable = k != "psiphon" && k != "chain";
                        known_outbounds.push((n.clone(), chainable));
                        existing_hops.push((n, hop));
                    }

                    let known_refs: Vec<(&str, bool)> = known_outbounds.iter().map(|(n, c)| (n.as_str(), *c)).collect();
                    let (entry, exit) = validate_two_hop_chain(hops, &known_refs)?;
                    check_chain_cycle(&entry, &exit, &existing_hops)?;

                    let entry_key = proxy_secret_key(&entry);
                    let exit_key = proxy_secret_key(&exit);
                    let entry_raw = service.store().open(&entry_key).await?.ok_or_else(|| {
                        ImportError::new(format!("chain entry `{entry}` credentials not found in vault"))
                    })?;
                    let exit_raw = service.store().open(&exit_key).await?.ok_or_else(|| {
                        ImportError::new(format!("chain exit `{exit}` credentials not found in vault"))
                    })?;

                    let entry_cfg = StoredProxyConfig::from_sealed_json(&entry_raw)?;
                    let exit_cfg = StoredProxyConfig::from_sealed_json(&exit_raw)?;

                    let (
                        StoredProxyConfig::Mihomo {
                            outbound: _entry_outbound,
                            upstream_hop: None,
                        },
                        StoredProxyConfig::Mihomo {
                            outbound: exit_outbound,
                            ..
                        },
                    ) = (entry_cfg, exit_cfg)
                    else {
                        return Err(ImportError::new("2-hop chain requires two non-Psiphon mihomo outbounds").into());
                    };

                    let mut chained_exit = exit_outbound;
                    chained_exit.set_name(req.name.clone());
                    chained_exit.set_dialer_proxy(entry.clone());

                    (
                        StoredProxyConfig::Mihomo {
                            outbound: chained_exit,
                            upstream_hop: Some(entry),
                        },
                        None,
                        None,
                    )
                }
            };

        let stored_kind = kind.as_str();
        let sealed_json = stored_config.to_sealed_json()?;
        let secret_key = proxy_secret_key(&req.name);
        service.store().seal(&secret_key, &sealed_json).await?;

        let name = req.name;
        let port_i64 = i64::from(listen_port);
        let enabled_val = true;
        let ready_val = false;
        let now = laravel::now();
        let upstream_chain_json: Option<String> = match &stored_config {
            StoredProxyConfig::Mihomo {
                upstream_hop: Some(h), ..
            } => Some(serde_json::to_string(&vec![h]).unwrap_or_default()),
            _ => None,
        };

        let insert_res = db::query!(
            "INSERT INTO proxies \
             (name, kind, enabled, ready, listen_port, region, config_sealed, \
              upstream_chain_json, created_at, updated_at) \
             VALUES ({name}, {stored_kind}, {enabled_val}, {ready_val}, {port_i64}, {region}, {secret_key}, \
                     {upstream_chain_json}, {now}, {now})"
        )
        .insert()
        .await;

        if let Err(err) = insert_res {
            let _ = service.store().forget(&secret_key).await;
            return Err(err);
        }

        if let Some(ref identity) = provided_warp_identity
            && let Err(err) = WarpStore::over_secret_store(service.store_arc())
                .save(&name, identity)
                .await
        {
            let _ = db::query!("DELETE FROM proxies WHERE name = {name}").delete().await;
            let _ = service.store().forget(&secret_key).await;
            return Err(err.into());
        }

        let _ = service
            .reconcile_dependencies(&service.default_mihomo_binary_path())
            .await;

        Ok(laravel::axum::Json(json!({
            "name": name,
            "kind": stored_kind,
            "enabled": true,
            "ready": false,
            "address": proxy_address(listen_port),
            "region": region,
            "last_check": Value::Null,
        })))
    }

    /// `POST /api/proxy/{name}/enable` — switch a Proxy to Enabled.
    pub async fn enable(
        service: Inject<ProxyService>,
        laravel::axum::extract::Path(name): laravel::axum::extract::Path<String>,
    ) -> laravel::Result<laravel::axum::Json<Value>> {
        validate_proxy_name(&name).map_err(ImportError::new)?;
        let enabled_val = true;
        let now = laravel::now();
        let updated = db::query!("UPDATE proxies SET enabled = {enabled_val}, updated_at = {now} WHERE name = {name}")
            .update()
            .await?;
        if updated == 0 {
            return Err(ProxyNotFound(name).into());
        }

        let Some((kind, _, port_i64)) = load_proxy_row(&name).await? else {
            return Err(ProxyNotFound(name).into());
        };
        let _ = service
            .reconcile_dependencies(&service.default_mihomo_binary_path())
            .await;
        let port = u16::try_from(port_i64).unwrap_or(0);
        Ok(laravel::axum::Json(json!({
            "name": name,
            "kind": kind,
            "enabled": true,
            "address": proxy_address(port),
        })))
    }

    /// `POST /api/proxy/{name}/disable` — switch a Proxy to Disabled.
    pub async fn disable(
        service: Inject<ProxyService>,
        laravel::axum::extract::Path(name): laravel::axum::extract::Path<String>,
    ) -> laravel::Result<laravel::axum::Json<Value>> {
        validate_proxy_name(&name).map_err(ImportError::new)?;
        let enabled_val = false;
        let now = laravel::now();
        let updated = db::query!("UPDATE proxies SET enabled = {enabled_val}, updated_at = {now} WHERE name = {name}")
            .update()
            .await?;
        if updated == 0 {
            return Err(ProxyNotFound(name).into());
        }

        let Some((kind, _, port_i64)) = load_proxy_row(&name).await? else {
            return Err(ProxyNotFound(name).into());
        };
        let _ = service
            .reconcile_dependencies(&service.default_mihomo_binary_path())
            .await;
        let port = u16::try_from(port_i64).unwrap_or(0);
        Ok(laravel::axum::Json(json!({
            "name": name,
            "kind": kind,
            "enabled": false,
            "address": proxy_address(port),
        })))
    }

    /// `POST /api/proxy/{name}/check` — run a Check against a Proxy, updating
    /// `proxies` and recording a row in `proxy_checks`.
    pub async fn check(
        service: Inject<ProxyService>,
        laravel::axum::extract::Path(name): laravel::axum::extract::Path<String>,
    ) -> laravel::Result<laravel::axum::Json<Value>> {
        validate_proxy_name(&name).map_err(ImportError::new)?;
        let Some((kind, enabled, port_i64)) = load_proxy_row(&name).await? else {
            return Err(ProxyNotFound(name).into());
        };

        let port =
            u16::try_from(port_i64).map_err(|_| ImportError::new(format!("Proxy `{name}` has invalid listen port")))?;

        let target = CheckTarget {
            proxy_name: name.clone(),
            enabled,
            listen_port: port,
        };
        let outcome = run_check(&target, service.prober().as_ref())
            .await
            .map_err(|e| ImportError::new(e.to_string()))?;

        let ok = outcome.ok;
        let latency_i64 = i64::try_from(outcome.latency_ms).unwrap_or(i64::MAX);
        let checked_at = outcome.checked_at.clone();
        let error_text = outcome.error.clone();
        let now = laravel::now();

        db::query!(
            "UPDATE proxies \
             SET ready = {ok}, last_check_ok = {ok}, last_check_ms = {latency_i64}, \
                 last_error = {error_text}, updated_at = {now} \
             WHERE name = {name}"
        )
        .update()
        .await?;

        db::query!(
            "INSERT INTO proxy_checks (proxy_name, ok, latency_ms, error, checked_at) \
             VALUES ({name}, {ok}, {latency_i64}, {error_text}, {checked_at})"
        )
        .insert()
        .await?;

        Ok(laravel::axum::Json(json!({
            "name": name,
            "kind": kind,
            "ok": outcome.ok,
            "ready": outcome.ok,
            "latency_ms": outcome.latency_ms,
            "error": outcome.error,
            "checked_at": outcome.checked_at,
        })))
    }

    /// `DELETE /api/proxy/{name}` — delete a Proxy and forget its sealed config.
    pub async fn delete(
        service: Inject<ProxyService>,
        laravel::axum::extract::Path(name): laravel::axum::extract::Path<String>,
    ) -> laravel::Result<laravel::axum::Json<Value>> {
        validate_proxy_name(&name).map_err(ImportError::new)?;
        let Some((kind, _, _)) = load_proxy_row(&name).await? else {
            return Err(ProxyNotFound(name).into());
        };

        let _ = service.supervisor().stop(&name).await;
        db::query!("DELETE FROM proxy_checks WHERE proxy_name = {name}")
            .delete()
            .await?;
        db::query!("DELETE FROM proxies WHERE name = {name}").delete().await?;
        let key = proxy_secret_key(&name);
        let _ = service.store().forget(&key).await;
        if kind == "warp" {
            let _ = WarpStore::over_secret_store(service.store_arc()).forget(&name).await;
        }
        let _ = service
            .reconcile_dependencies(&service.default_mihomo_binary_path())
            .await;

        Ok(laravel::axum::Json(json!({ "deleted": name })))
    }

    /// `GET /api/proxy/subscriptions` — list configured Subscriptions.
    pub async fn list_subscriptions() -> laravel::Result<laravel::axum::Json<Value>> {
        let rows = db::query!(
            "SELECT name, url, enabled, node_count, last_refreshed_at \
             FROM proxy_subscriptions ORDER BY name ASC"
        )
        .select()
        .await?;

        let mut subs = Vec::with_capacity(rows.len());
        for row in rows {
            subs.push(json!({
                "name": row.try_get::<String>("name")?,
                "url": row.try_get::<String>("url")?,
                "enabled": row.try_get::<bool>("enabled")?,
                "node_count": row.try_get::<i64>("node_count")?,
                "last_refreshed_at": row.try_get::<Option<String>>("last_refreshed_at")?,
            }));
        }

        Ok(laravel::axum::Json(json!({ "subscriptions": subs })))
    }

    /// `POST /api/proxy/subscriptions` — register a Subscription URL.
    pub async fn create_subscription(
        laravel::axum::Json(req): laravel::axum::Json<CreateSubscriptionRequest>,
    ) -> laravel::Result<laravel::axum::Json<Value>> {
        validate_proxy_name(&req.name).map_err(ImportError::new)?;
        let parsed_url = url::Url::parse(req.url.trim())
            .map_err(|e| ImportError::new(format!("invalid subscription URL `{}`: {e}", req.url)))?;
        if parsed_url.scheme() != "https" && parsed_url.scheme() != "http" {
            return Err(ImportError::new(format!(
                "subscription URL scheme `{}` must be http or https",
                parsed_url.scheme()
            ))
            .into());
        }

        let name = req.name;
        let existing = db::query!("SELECT name FROM proxy_subscriptions WHERE name = {name} LIMIT 1")
            .select_one()
            .await?;
        if existing.is_some() {
            return Err(ImportError::new(format!("Subscription `{name}` already exists")).into());
        }

        let url_str = parsed_url.to_string();
        let now = laravel::now();
        db::query!(
            "INSERT INTO proxy_subscriptions (name, url, enabled, node_count, created_at, updated_at) \
             VALUES ({name}, {url_str}, 1, 0, {now}, {now})"
        )
        .insert()
        .await?;

        Ok(laravel::axum::Json(json!({
            "name": name,
            "url": url_str,
            "enabled": true,
            "node_count": 0,
        })))
    }

    /// `DELETE /api/proxy/subscriptions/{name}` — delete a Subscription.
    pub async fn delete_subscription(
        laravel::axum::extract::Path(name): laravel::axum::extract::Path<String>,
    ) -> laravel::Result<laravel::axum::Json<Value>> {
        validate_proxy_name(&name).map_err(ImportError::new)?;
        let deleted = db::query!("DELETE FROM proxy_subscriptions WHERE name = {name}")
            .delete()
            .await?;
        if deleted == 0 {
            return Err(SubscriptionNotFound(name).into());
        }
        Ok(laravel::axum::Json(json!({ "deleted": name })))
    }

    /// `GET /api/proxy/mihomo/preview` — render the generated mihomo YAML with
    /// controller secret and every Proxy credential/key redacted (`[redacted]`).
    pub async fn mihomo_preview(service: Inject<ProxyService>) -> laravel::Result<laravel::axum::Json<Value>> {
        let secret = service.controller_secret().await.map_err(laravel::Error::msg)?;
        let config = match service.build_mihomo_config_with_secret(&secret).await {
            Ok(cfg) => cfg,
            Err(_) => {
                // If the vault is locked/unbound or empty, still return the
                // loopback-only skeleton with zero secrets leaked.
                crate::mihomo::MihomoConfig::new(&secret).map_err(laravel::Error::msg)?
            }
        };
        let yaml = config.to_redacted_yaml().map_err(laravel::Error::msg)?;

        Ok(laravel::axum::Json(json!({
            "controller": config.external_controller,
            "allow_lan": config.allow_lan,
            "bind_address": config.bind_address,
            "listener_count": config.listeners.len(),
            "outbound_count": config.proxies.len(),
            "yaml": yaml,
        })))
    }
}
