use laravel::console::{Console, command};
use serde_json::json;

use crate::console::identity_generate::call_host;

/// List deployed forwarding Relays through the running Host.
#[command("relay:list")]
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
    call_host("relay:list", &data_dir, key, "GET", "/api/relay", &[], None, console).await
}

/// Read platform Terms of Service warnings for a Relay platform through the
/// running Host.
#[command("relay:terms")]
pub async fn terms(
    /// Hosting platform (`cloudflare`, `vercel`, or `netlify`).
    #[arg(long, value_name = "PLATFORM")]
    platform: String,
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Optional Client Key (`qgc_...`) when `home.require_key` is enabled.
    /// Falls back to the `QGATEWAY_KEY` environment variable.
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    call_host(
        "relay:terms",
        &data_dir,
        key,
        "GET",
        "/api/relay/terms",
        &[("platform", platform.as_str())],
        None,
        console,
    )
    .await
}

/// Deploy a forwarding Relay with its Allowlist and platform Credential
/// through the running Host.
#[command("relay:deploy")]
#[allow(clippy::too_many_arguments)]
pub async fn deploy(
    /// Unique Relay name (`[a-z0-9][a-z0-9_-]*`).
    #[arg(long, value_name = "NAME")]
    name: String,
    /// Hosting platform (`cloudflare`, `vercel`, or `netlify`).
    #[arg(long, value_name = "PLATFORM")]
    platform: String,
    /// Comma-separated Allowlist of target hostnames (e.g. `api.example.com,hooks.example.com`).
    #[arg(long, value_name = "CSV")]
    allowlist: String,
    /// Hosting platform Credential (sealed in the Host vault).
    #[arg(long, value_name = "CRED")]
    credential: String,
    /// Optional explicit Relay endpoint URL.
    #[arg(long, value_name = "URL")]
    endpoint_url: Option<String>,
    /// Acknowledge the hosting platform's Terms of Service before deploying.
    #[arg(long)]
    acknowledge_terms: bool,
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Optional Client Key (`qgc_...`) when `home.require_key` is enabled.
    /// Falls back to the `QGATEWAY_KEY` environment variable.
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let allowlist_entries: Vec<String> = allowlist
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    if allowlist_entries.is_empty() {
        console.error("qgateway relay:deploy: --allowlist must include at least one hostname.");
        return Ok(2);
    }

    let body = json!({
        "name": name,
        "platform": platform,
        "allowlist": allowlist_entries,
        "platform_credential": credential,
        "endpoint_url": endpoint_url,
        "acknowledge_terms": acknowledge_terms,
    })
    .to_string();

    call_host(
        "relay:deploy",
        &data_dir,
        key,
        "POST",
        "/api/relay/deploy",
        &[],
        Some(&body),
        console,
    )
    .await
}
