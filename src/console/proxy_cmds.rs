use laravel::console::{Console, command};
use serde_json::{Map, Value, json};

use crate::console::identity_generate::call_host;

/// Percent-encode one path segment so Proxy names cannot inject path delimiters.
fn encode_segment(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes()).collect()
}

/// List every imported Proxy through the running Host.
#[command("proxy:list")]
pub async fn list(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Optional Client Key (`qgc_...`) when `home.require_key` is enabled.
    /// Falls back to the `QGATEWAY_KEY` environment variable.
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    call_host("proxy:list", &data_dir, key, "GET", "/api/proxy", &[], None, console).await
}

/// Import and validate a Proxy through the running Host.
#[command("proxy:import")]
#[allow(clippy::too_many_arguments)]
pub async fn import(
    /// Unique Proxy name (`[a-z0-9][a-z0-9_-]*`).
    #[arg(long, value_name = "NAME")]
    name: String,
    /// Proxy kind (`share_link`, `wireguard`, `proxy_url`, `openvpn`, `psiphon`, `warp`, or `chain`).
    #[arg(long, value_name = "KIND")]
    kind: String,
    /// Share link (`ss://`, `vmess://`, `vless://`, `trojan://`, etc.).
    #[arg(long, value_name = "LINK")]
    link: Option<String>,
    /// Raw Proxy config text (WireGuard `.conf`, OpenVPN `.ovpn`, or Psiphon JSON).
    #[arg(long, value_name = "CONFIG")]
    config: Option<String>,
    /// Proxy URL (`socks5://`, `socks5h://`, `http://`, or `https://`).
    #[arg(long, value_name = "URL")]
    url: Option<String>,
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Optional Client Key (`qgc_...`) when `home.require_key` is enabled.
    /// Falls back to the `QGATEWAY_KEY` environment variable.
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let mut payload = Map::new();
    payload.insert("name".to_owned(), Value::String(name));
    payload.insert("kind".to_owned(), Value::String(kind));
    if let Some(link_val) = link {
        payload.insert("link".to_owned(), Value::String(link_val));
    }
    if let Some(config_val) = config {
        payload.insert("config".to_owned(), Value::String(config_val));
    }
    if let Some(url_val) = url {
        payload.insert("url".to_owned(), Value::String(url_val));
    }

    let body = Value::Object(payload).to_string();
    call_host(
        "proxy:import",
        &data_dir,
        key,
        "POST",
        "/api/proxy/import",
        &[],
        Some(&body),
        console,
    )
    .await
}

/// Run a live Check against an imported Proxy through the running Host.
#[command("proxy:check")]
pub async fn check(
    /// Name of the Proxy to check.
    name: String,
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Optional Client Key (`qgc_...`) when `home.require_key` is enabled.
    /// Falls back to the `QGATEWAY_KEY` environment variable.
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let encoded = encode_segment(&name);
    let path = format!("/api/proxy/{encoded}/check");
    call_host(
        "proxy:check",
        &data_dir,
        key,
        "POST",
        &path,
        &[],
        Some(&json!({}).to_string()),
        console,
    )
    .await
}
