use laravel::console::{Console, command};

use crate::console::identity_generate::call_host;

/// List configured LLM Endpoints and their declared Models and Levels through
/// the running Host.
#[command("llm:endpoints")]
pub async fn endpoints(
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
        "llm:endpoints",
        &data_dir,
        key,
        "GET",
        "/api/llm/endpoints",
        &[],
        None,
        console,
    )
    .await
}

/// List LLM Keys (prefixes and status only; raw keys are never returned)
/// through the running Host.
#[command("llm:keys")]
pub async fn keys(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Optional Client Key (`qgc_...`) when `home.require_key` is enabled.
    /// Falls back to the `QGATEWAY_KEY` environment variable.
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    call_host("llm:keys", &data_dir, key, "GET", "/api/llm/keys", &[], None, console).await
}

/// List recent LLM traffic records through the running Host.
#[command("llm:requests")]
pub async fn requests(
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
        "llm:requests",
        &data_dir,
        key,
        "GET",
        "/api/llm/requests",
        &[],
        None,
        console,
    )
    .await
}
