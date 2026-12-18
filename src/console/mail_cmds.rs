use laravel::console::{Console, command};
use serde_json::{Map, Value, json};

use crate::console::identity_generate::call_host;

/// List onboarded Mailbox Domains through the running Host.
#[command("mail:domains")]
pub async fn domains(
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
        "mail:domains",
        &data_dir,
        key,
        "GET",
        "/api/mail/domains",
        &[],
        None,
        console,
    )
    .await
}

/// List stored Emails for an Address through the running Host.
#[command("mail:messages")]
pub async fn messages(
    /// Recipient Address (`local@domain`) to list stored Emails for.
    #[arg(long, value_name = "ADDR")]
    address: String,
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
        "mail:messages",
        &data_dir,
        key,
        "GET",
        "/api/mail/messages",
        &[("address", address.as_str())],
        None,
        console,
    )
    .await
}

/// Extract verification codes, links, and sanitized HTML from an Email body
/// through the running Host.
///
/// Pass `--raw`, `--text`, and/or `--html`. When none of those flags are given,
/// reads the Email body (raw RFC 5322 or a JSON object with `raw`/`html`/`text`)
/// from stdin.
#[command("mail:extract")]
pub async fn extract(
    /// Raw RFC 5322 email message.
    #[arg(long, value_name = "RAW")]
    raw: Option<String>,
    /// Plain-text email body.
    #[arg(long, value_name = "TEXT")]
    text: Option<String>,
    /// HTML email body.
    #[arg(long, value_name = "HTML")]
    html: Option<String>,
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Optional Client Key (`qgc_...`) when `home.require_key` is enabled.
    /// Falls back to the `QGATEWAY_KEY` environment variable.
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let payload = if raw.is_none() && text.is_none() && html.is_none() {
        let mut stdin_buf = String::new();
        if let Err(error) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut stdin_buf) {
            console.error(format!("qgateway mail:extract: stdin must be valid UTF-8: {error}"));
            return Ok(2);
        }
        if stdin_buf.trim().is_empty() {
            console.error("qgateway mail:extract: pass --raw, --text, --html, or pipe input on stdin.");
            return Ok(2);
        }
        if stdin_buf.trim_start().starts_with('{')
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&stdin_buf)
            && (map.contains_key("raw") || map.contains_key("html") || map.contains_key("text"))
        {
            Value::Object(map).to_string()
        } else {
            json!({ "raw": stdin_buf }).to_string()
        }
    } else {
        let mut map = Map::new();
        if let Some(raw_val) = raw {
            map.insert("raw".to_owned(), Value::String(raw_val));
        }
        if let Some(text_val) = text {
            map.insert("text".to_owned(), Value::String(text_val));
        }
        if let Some(html_val) = html {
            map.insert("html".to_owned(), Value::String(html_val));
        }
        Value::Object(map).to_string()
    };

    call_host(
        "mail:extract",
        &data_dir,
        key,
        "POST",
        "/api/mail/extract",
        &[],
        Some(&payload),
        console,
    )
    .await
}
