use std::path::Path;

use laravel::config::database::{ConnectionConfig, SqliteJournalMode, SqliteOptions, SqliteSynchronous};
use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::prelude::*;

use crate::console::init::DATABASE_FILE;
use crate::host::{PID_FILE, data_folder};

/// Copy the database to the Data folder's backups, as it is at this
/// moment.
///
/// The copy is made by SQLite itself, `VACUUM INTO`, which writes a
/// compacted, self-consistent file even if the database is mid-write, so
/// a Backup is never half a transaction. The file is named with the
/// Version and the time, and the Backup is never written over an older
/// one.
///
/// This refuses while a Host is running: the Host is the only writer of
/// the database (DESIGN.md §5), and a Backup taken while it serves
/// requests would not be the database a person thinks they are copying.
/// Stop the Host first; a Backup is a moment of rest, not a snapshot
/// under load.
#[command("backup")]
pub async fn backup(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME")]
    data_dir: String,
    console: &mut Console,
    manager: Inject<DatabaseManager>,
) -> laravel::Result<u8> {
    if host_is_running(&data_dir) {
        console.error(
            "Qgateway is running. Stop it first, then back up:\n  \
             qgateway stop\n  \
             qgateway backup --data-dir <the same name>",
        );
        return Ok(2);
    }

    let data = match data_folder(&data_dir) {
        Ok(data) => data,
        Err(error) => {
            console.error(format!("qgateway backup: {error}"));
            return Ok(2);
        }
    };
    let database = data.join(DATABASE_FILE);
    if !database.is_file() {
        console.error(format!(
            "qgateway backup: there is no database at {}.\n  \
             Has Qgateway been set up here? Run qgateway init --data-dir {data_dir} first.",
            database.display()
        ));
        return Ok(2);
    }

    let backups = data.join("backups");
    if let Err(error) = std::fs::create_dir_all(&backups) {
        console.error(format!(
            "qgateway backup: cannot create the backups folder {}: {error}",
            backups.display()
        ));
        return Ok(2);
    }
    let target = backups.join(backup_name());
    if target.exists() {
        console.error(format!(
            "qgateway backup: {} already exists, and a Backup is never written over. \
             Run it again in a moment.",
            target.display()
        ));
        return Ok(2);
    }

    let connection = manager
        .connect(setup_connection(&database))
        .context("cannot open the database to back up")?;

    // `VACUUM INTO` takes no parameters, so the path is part of the SQL.
    // It is this process's own output, not input from anyone: the folder
    // is Qgateway's, the name is the Version and the clock.
    let sql = format!("VACUUM INTO '{}'", target.display());
    connection
        .query(laravel::db::AssertSqlSafe(sql))
        .statement()
        .await
        .with_context(|| format!("cannot write the Backup to {}", target.display()))?;

    let bytes = std::fs::metadata(&target).map(|meta| meta.len()).unwrap_or(0);
    console.line(format!("Backup written: {}", target.display()));
    console.line(format!("  {} kilobytes", bytes / 1024));
    console.line("Copy the whole Data folder to keep your own Backup.");

    Ok(0)
}

/// The Backup's file name: the Version and the moment, so Backups sort
/// themselves and a later run never replaces an earlier one.
fn backup_name() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let now = laravel::now().strftime("%Y%m%d-%H%M%S").to_string();
    format!("{version}-{now}.sqlite")
}

/// Whether the pid file names a Host that answers.
fn host_is_running(data_dir: &str) -> bool {
    let Ok(data) = data_folder(data_dir) else {
        return false;
    };
    if !data.join(PID_FILE).is_file() {
        return false;
    }
    matches!(
        crate::console::status::find(&data),
        crate::console::status::Found::Host(_)
    )
}

/// The connection to the database, typed and absolute, so no setting is
/// read and no relative path is resolved against this process's base
/// path. Read-only in spirit: `VACUUM INTO` writes the Backup, not the
/// database, but SQLite opens the source read-write all the same.
fn setup_connection(database: &Path) -> ConnectionConfig {
    ConnectionConfig::sqlite(
        SqliteOptions::new()
            .filename(database)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal),
    )
}
