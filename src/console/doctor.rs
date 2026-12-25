use std::path::PathBuf;
use std::time::Duration;

use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db;
use laravel::db::DatabaseManager;
use laravel::http::Method;
use laravel::http::client::Client;

use crate::console::backup::{SCHEMA_VERSION_KEY, latest_backup};
use crate::console::init::DATABASE_FILE;
use crate::console::status::{self, Found};
use crate::host::{data_folder, program_folder};

/// Report install health (`.env`, Data folder, database, Backups, Host status,
/// and pinned Dependencies) without ever printing any secret.
///
/// With `--live`, also prints the live check summary noting which external
/// checks require Owner credentials and are run by hand, never in CI
/// (DESIGN.md §11).
#[command("doctor")]
pub async fn doctor(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    /// Include the live external checks (requires Owner accounts; run by hand).
    #[arg(long)]
    live: bool,
    /// Read the Owner Password from stdin instead of prompting (for scripts).
    #[arg(long)]
    password_stdin: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let version = env!("CARGO_PKG_VERSION");
    console.line(format!("Qgateway doctor (version {version})"));

    let program = match program_folder() {
        Ok(dir) => dir,
        Err(error) => {
            console.error(format!("  program folder: ERROR ({error})"));
            return Ok(3);
        }
    };
    console.line(format!("  program folder: {}", program.display()));

    // Never read or print APP_KEY or any secret value from `.env`.
    let env_path = program.join(".env");
    if env_path.is_file() {
        console.line(format!("  .env:           present ({})", env_path.display()));
    } else {
        console.line(format!(
            "  .env:           missing ({}) — run `qgateway init --data-dir {data_dir}`",
            env_path.display()
        ));
    }

    let data = match data_folder(&data_dir) {
        Ok(dir) => dir,
        Err(error) => {
            console.error(format!("  data folder:    INVALID ({error})"));
            return Ok(2);
        }
    };
    if data.is_dir() {
        console.line(format!("  data folder:    present ({})", data.display()));
    } else {
        console.line(format!("  data folder:    missing ({})", data.display()));
    }

    let database = data.join(DATABASE_FILE);
    if database.is_file() {
        let size = std::fs::metadata(&database).map(|m| m.len()).unwrap_or(0);
        let schema_summary = inspect_database_schema(&database, version).await;
        console.line(format!("  database:       present ({} bytes, {schema_summary})", size));
    } else {
        console.line(format!("  database:       missing ({})", database.display()));
    }

    let backups_dir = data.join("backups");
    if backups_dir.is_dir() {
        match latest_backup(&backups_dir) {
            Some(latest) => {
                let count = count_backups(&backups_dir);
                let name = latest.file_name().and_then(|n| n.to_str()).unwrap_or("<backup>");
                console.line(format!("  backups:        {count} present (latest: {name})"));
            }
            None => console.line("  backups:        0 present"),
        }
    } else {
        console.line(format!("  backups:        none ({})", backups_dir.display()));
    }

    if data.is_dir() {
        match status::find(&data) {
            Found::Host(host) => {
                console.line(format!(
                    "  host:           running (pid {}, http://{})",
                    host.pid, host.address
                ));
            }
            Found::NoHost(_) => {
                console.line("  host:           stopped");
            }
        }
    } else {
        console.line("  host:           stopped");
    }

    let platform = qgateway_proxy::mihomo::current_platform_key();
    let mihomo_version = qgateway_proxy::mihomo::MIHOMO_VERSION;
    if let Some(release) = qgateway_proxy::mihomo::pinned_release_for_platform(platform) {
        let binary = crate::console::deps::installed_mihomo_path(&data);
        let installed = if binary.is_file() {
            format!("installed at {}", binary.display())
        } else {
            "not downloaded".to_owned()
        };
        console.line(format!(
            "  deps (mihomo):  pinned {mihomo_version} ({platform}, {}, sha256: {}..., {installed})",
            release.archive,
            &release.sha256[..12]
        ));
    } else {
        console.line(format!(
            "  deps (mihomo):  pinned {mihomo_version} (no pinned archive for platform `{platform}`)"
        ));
    }

    if live {
        console.line("  live checks:    Owner Password required; by hand, never in CI (DESIGN.md 11)");
        let password = if password_stdin {
            let mut line = String::new();
            let _ = std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line);
            line.trim_end_matches(['\r', '\n']).to_owned()
        } else {
            console
                .password("  Owner Password (empty skips live credential checks): ")
                .default("")
                .await
                .unwrap_or_default()
        };
        if password.is_empty() {
            console.line("    skipped: no Password given; credential-backed checks not run");
        } else {
            let vault: Inject<crate::vault::Vault> = laravel::resolve().await?;
            match vault.unlock(password).await {
                Ok(true) => run_live_checks(console).await?,
                Ok(false) => console.line("    vault did not open: wrong Password (nothing was sent)"),
                Err(error) => console.line(format!("    vault unlock failed: {error}")),
            }
        }
    }

    Ok(0)
}

/// Live checks run by hand with the Owner's Password: each enabled LLM
/// Endpoint, Proxy listener, Relay credential and onboarded Domain is
/// exercised once. Never prints a secret, a token, or a response body.
async fn run_live_checks(console: &mut Console) -> laravel::Result<()> {
    let vault: Inject<crate::vault::Vault> = laravel::resolve().await?;

    // LLM Endpoints: one minimal request per enabled Endpoint.
    let enabled = true;
    let endpoints = db::query!(
        "SELECT id, name, base_url, shape, credential_sealed FROM llm_endpoints \
         WHERE enabled = {enabled} ORDER BY name ASC"
    )
    .select()
    .await?;
    if endpoints.is_empty() {
        console.line("    LLM Endpoints:  none configured");
    }
    for row in endpoints {
        let id: i64 = row.try_get("id")?;
        let name: String = row.try_get("name")?;
        let base_url: String = row.try_get("base_url")?;
        let shape: String = row.try_get("shape")?;
        let sealed: Option<String> = row.try_get("credential_sealed")?;
        let Some(sealed) = sealed else {
            console.line(format!("    LLM Endpoint `{name}`: skipped (no Credential)"));
            continue;
        };
        let credential = match vault.open(&sealed) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => {
                console.line(format!(
                    "    LLM Endpoint `{name}`: FAILED to decrypt Credential ({error})"
                ));
                continue;
            }
        };
        let model: Option<String> = db::query!(
            "SELECT model_id FROM llm_models WHERE endpoint_id = {id} AND enabled = {enabled} ORDER BY id ASC LIMIT 1"
        )
        .select_one()
        .await?
        .and_then(|row| row.try_get::<String>("model_id").ok());
        let Some(model) = model else {
            console.line(format!("    LLM Endpoint `{name}`: skipped (no enabled Model)"));
            continue;
        };
        let trimmed = base_url.trim_end_matches('/');
        let (url, body, headers) = if shape == "anthropic" {
            (
                format!("{trimmed}/messages"),
                serde_json::json!({
                    "model": model,
                    "max_tokens": 16,
                    "messages": [{ "role": "user", "content": "ping" }],
                })
                .to_string(),
                vec![
                    ("x-api-key".to_owned(), credential.clone()),
                    ("anthropic-version".to_owned(), "2023-06-01".to_owned()),
                ],
            )
        } else {
            (
                format!("{trimmed}/chat/completions"),
                serde_json::json!({
                    "model": model,
                    "max_tokens": 16,
                    "messages": [{ "role": "user", "content": "ping" }],
                })
                .to_string(),
                vec![("authorization".to_owned(), format!("Bearer {credential}"))],
            )
        };
        let mut request = Client::new()
            .timeout(Duration::from_secs(30))
            .request(Method::POST, url.as_str());
        for (header, value) in headers {
            request = request.header(header.as_str(), value);
        }
        match request.body(body, "application/json").send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                if (200..=299).contains(&status) {
                    console.line(format!("    LLM Endpoint `{name}`: ok (HTTP {status})"));
                } else {
                    console.line(format!("    LLM Endpoint `{name}`: FAILED (HTTP {status})"));
                }
            }
            Err(error) => console.line(format!("    LLM Endpoint `{name}`: FAILED ({error})")),
        }
    }

    // Proxies: every enabled Proxy listener must answer on loopback.
    let proxies = db::query!("SELECT name, listen_port FROM proxies WHERE enabled = {enabled} ORDER BY name ASC")
        .select()
        .await?;
    if proxies.is_empty() {
        console.line("    Proxies:        none enabled");
    }
    for row in proxies {
        let name: String = row.try_get("name")?;
        let port: i64 = row.try_get("listen_port")?;
        let reachable = u16::try_from(port).ok().is_some_and(|port| {
            let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok()
        });
        if reachable {
            console.line(format!("    Proxy `{name}`: ok (127.0.0.1:{port})"));
        } else {
            console.line(format!("    Proxy `{name}`: FAILED (127.0.0.1:{port} not listening)"));
        }
    }

    // Relays: each stored platform Credential is verified with the platform.
    let relays = db::query!("SELECT name, platform FROM relays ORDER BY name ASC")
        .select()
        .await?;
    if relays.is_empty() {
        console.line("    Relays:         none deployed");
    }
    for row in relays {
        let name: String = row.try_get("name")?;
        let platform: String = row.try_get("platform")?;
        let key = qgateway_relay::seam::platform_credential_key(&name);
        let credential = crate::vault::open_credential(&key).await?;
        let Some(credential) = credential else {
            console.line(format!("    Relay `{name}`: skipped (no platform Credential)"));
            continue;
        };
        let credential = String::from_utf8_lossy(&credential).into_owned();
        let url = match platform.as_str() {
            "cloudflare" => "https://api.cloudflare.com/client/v4/user/tokens/verify",
            "vercel" => "https://api.vercel.com/v2/user",
            "netlify" => "https://api.netlify.com/api/v1/user",
            _ => {
                console.line(format!("    Relay `{name}`: skipped (unknown platform `{platform}`)"));
                continue;
            }
        };
        match live_get(url, &credential).await {
            Ok(status) if (200..=299).contains(&status) => {
                console.line(format!("    Relay `{name}` ({platform}): ok (HTTP {status})"));
            }
            Ok(status) => console.line(format!("    Relay `{name}` ({platform}): FAILED (HTTP {status})")),
            Err(error) => console.line(format!("    Relay `{name}` ({platform}): FAILED ({error})")),
        }
    }

    // Mailbox Domains: verify the stored Cloudflare Credential when present.
    let domains = db::query!("SELECT domain FROM mail_domains WHERE enabled = {enabled} ORDER BY domain ASC")
        .select()
        .await?;
    if domains.is_empty() {
        console.line("    Mailbox:        no enabled Domains");
    }
    for row in domains {
        let domain: String = row.try_get("domain")?;
        let key = qgateway_mail::seam::credential_name(&domain);
        let credential = crate::vault::open_credential(&key).await?;
        let Some(credential) = credential else {
            console.line(format!("    Mailbox `{domain}`: skipped (no Cloudflare Credential)"));
            continue;
        };
        let credential = String::from_utf8_lossy(&credential).into_owned();
        match live_get("https://api.cloudflare.com/client/v4/user/tokens/verify", &credential).await {
            Ok(status) if (200..=299).contains(&status) => {
                console.line(format!("    Mailbox `{domain}` (cloudflare): ok (HTTP {status})"));
            }
            Ok(status) => console.line(format!("    Mailbox `{domain}` (cloudflare): FAILED (HTTP {status})")),
            Err(error) => console.line(format!("    Mailbox `{domain}` (cloudflare): FAILED ({error})")),
        }
    }

    Ok(())
}

async fn live_get(url: &str, credential: &str) -> Result<u16, String> {
    let response = Client::new()
        .timeout(Duration::from_secs(20))
        .request(Method::GET, url)
        .header("authorization", format!("Bearer {credential}"))
        .accept_json()
        .send()
        .await
        .map_err(|error| error.to_string())?;
    Ok(response.status().as_u16())
}

async fn inspect_database_schema(database: &PathBuf, binary_version: &str) -> String {
    let manager = DatabaseManager::new(&Database::default(), PathBuf::new());
    let config = ConnectionConfig::sqlite(SqliteOptions::new().filename(database).read_only(true));
    let Ok(connection) = manager.connect(config) else {
        return "unreadable".to_owned();
    };

    let has_meta = connection.schema().has_table("host_meta").await.unwrap_or(false);
    if !has_meta {
        return "schema_version: not recorded".to_owned();
    }

    match connection
        .query("SELECT value FROM host_meta WHERE key = ? LIMIT 1")
        .bind(SCHEMA_VERSION_KEY)
        .select_one()
        .await
    {
        Ok(Some(row)) => {
            if let Ok(stored) = row.try_get::<String>("value") {
                format!("schema_version: {stored}, binary: {binary_version}")
            } else {
                "schema_version: unreadable".to_owned()
            }
        }
        Ok(None) => "schema_version: not recorded".to_owned(),
        Err(_) => "schema_version: query failed".to_owned(),
    }
}

fn count_backups(backups_dir: &std::path::Path) -> usize {
    std::fs::read_dir(backups_dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.ends_with(".sqlite")))
                .count()
        })
        .unwrap_or(0)
}
