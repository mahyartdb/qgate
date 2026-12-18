use laravel::console::{Console, command};
use laravel::http::{Method, client};

use crate::console::status::{self, Found};
use crate::host::data_folder;

/// Send one Capability Request to the running Host over loopback HTTP.
///
/// Every Request Command is an HTTP client (DESIGN.md §5): it never opens
/// SQLite directly, writes only the Result to stdout, reports diagnostics on
/// stderr, and exits `0` on 2xx, `1` on 4xx/5xx Failure, or `2` when the Host
/// is not running, arguments are invalid, or the Host cannot be reached.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn call_host(
    command_name: &str,
    data_dir: &str,
    key: Option<String>,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    body: Option<&str>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let data = match data_folder(data_dir) {
        Ok(data) => data,
        Err(error) => {
            console.error(format!("qgateway {command_name}: {error}"));
            return Ok(2);
        }
    };
    let host = match status::find(&data) {
        Found::Host(host) => host,
        Found::NoHost(reason) => {
            console.error(format!("qgateway {command_name}: {reason}\n  Run qgateway start."));
            return Ok(2);
        }
    };

    let Ok(parsed_method) = Method::from_bytes(method.as_bytes()) else {
        console.error(format!("qgateway {command_name}: invalid HTTP method `{method}`"));
        return Ok(2);
    };

    let url = format!("http://{}{path}", host.address);
    let mut request = client::request(parsed_method, url);
    if !query.is_empty() {
        request = request.query(query);
    }
    if let Some(client_key) = resolve_client_key(key) {
        request = request.header("x-qgateway-key", client_key);
    }
    if let Some(json_body) = body {
        request = request.body(json_body.to_owned(), "application/json");
    }

    let reply = match request.await {
        Ok(reply) => reply,
        Err(error) => {
            console.error(format!(
                "qgateway {command_name}: could not reach the Host at {}: {error}\n  \
                 Try qgateway status.",
                host.address
            ));
            return Ok(2);
        }
    };

    if !reply.successful() {
        // A Failure body names what to fix, so it travels with the
        // status code on stderr (DESIGN.md §3).
        let body = reply.text();
        let detail = if body.trim().is_empty() {
            String::new()
        } else {
            format!("\n  {body}")
        };
        console.error(format!(
            "qgateway {command_name}: the Host answered {} instead of a Result.{detail}\n  \
             Try qgateway status; if the Host requires a Client Key, pass --key or set QGATEWAY_KEY.",
            reply.status()
        ));
        return Ok(1);
    }

    // Stdout carries only the Result (DESIGN.md §5).
    let text = reply.text();
    if !text.is_empty() {
        console.line(text);
    }
    Ok(0)
}

/// Resolve the optional Client Key from `--key` or `QGATEWAY_KEY`.
pub(crate) fn resolve_client_key(key: Option<String>) -> Option<String> {
    key.or_else(|| std::env::var("QGATEWAY_KEY").ok().filter(|v| !v.trim().is_empty()))
}

/// Generate one identity, through the running Host.
///
/// A Command is an HTTP client (DESIGN.md §5): it never opens the
/// database, so it works only while a Host is running, and what it
/// prints is exactly what the Interface returned — the same JSON shape,
/// from the same handler, through the same Log.
#[command("identity:generate")]
pub async fn generate(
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
        "identity:generate",
        &data_dir,
        key,
        "POST",
        "/api/identity/generate",
        &[],
        Some("{}"),
        console,
    )
    .await
}
