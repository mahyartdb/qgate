use std::path::PathBuf;

use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::console::{Console, command};
use laravel::db::DatabaseManager;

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
    /// Include the live external checks summary (requires Owner accounts; run by hand).
    #[arg(long)]
    live: bool,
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
        let dep_dir = data.join("deps").join("mihomo").join(mihomo_version);
        let installed = if dep_dir.is_dir() {
            "installed"
        } else {
            "not downloaded"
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
        console.line("  live checks:    manual-only (never run in CI; DESIGN.md §11)");
        console.line("    - Cloudflare Mail Worker & Email Routing: requires Owner Cloudflare Credential");
        console.line("    - LLM Endpoints (/v1): requires Owner Endpoint Credentials");
        console.line("    - Proxies (mihomo / WARP / Psiphon): requires Owner Proxy config and accounts");
        console.line("    - Relays (Cloudflare / Vercel / Netlify): requires Owner hosting platform Credentials");
    }

    Ok(0)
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
