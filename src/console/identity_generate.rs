use laravel::console::{Console, command};
use laravel::http::client;

use crate::console::status::{self, Found};
use crate::host::data_folder;

/// Generate one identity, through the running Host.
///
/// A Command is an HTTP client (DESIGN.md §5): it never opens the
/// database, so it works only while a Host is running, and what it
/// prints is exactly what the Interface returned — the same JSON shape,
/// from the same handler, through the same Log.
#[command("identity:generate")]
pub async fn generate(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME")]
    data_dir: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let data = match data_folder(&data_dir) {
        Ok(data) => data,
        Err(error) => {
            console.error(format!("qgateway identity:generate: {error}"));
            return Ok(2);
        }
    };
    let host = match status::find(&data) {
        Found::Host(host) => host,
        Found::NoHost(reason) => {
            console.error(format!("qgateway identity:generate: {reason}\n  Run qgateway start."));
            return Ok(2);
        }
    };

    // The Guard asks application/json on every write, and the Request
    // takes no input: an empty object says so.
    let reply = client::post(format!("http://{}/api/identity/generate", host.address))
        .body("{}", "application/json")
        .await?;

    if !reply.successful() {
        console.error(format!(
            "qgateway identity:generate: the Host answered {} instead of a Result.\n  \
             Try qgateway status; if the Host is locked, log in once in the browser.",
            reply.status()
        ));
        return Ok(2);
    }

    // Stdout carries only the Result (DESIGN.md §5): the JSON, whole.
    console.line(reply.text());
    Ok(0)
}
