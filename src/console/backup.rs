use std::path::{Path, PathBuf};

use laravel::config::database::{ConnectionConfig, SqliteJournalMode, SqliteOptions, SqliteSynchronous};
use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::prelude::*;

use crate::console::init::DATABASE_FILE;
use crate::host::{PID_FILE, data_folder};

/// Key in `host_meta` recording the Qgateway Version that last wrote or
/// migrated the database (C11).
pub const SCHEMA_VERSION_KEY: &str = "schema_version";

/// Copy `database` into `backups_dir` using SQLite's `VACUUM INTO`.
///
/// Shared by `qgateway backup` and `qgateway init` (before migrations run on an
/// existing database). Never overwrites an existing Backup file.
pub async fn backup_database_file(database: &Path, backups_dir: &Path) -> Result<PathBuf, String> {
    backup_database_file_named(database, backups_dir, &backup_name()).await
}

/// Copy `database` into `backups_dir` under an explicit file name using
/// SQLite's `VACUUM INTO`.
pub async fn backup_database_file_named(
    database: &Path,
    backups_dir: &Path,
    file_name: &str,
) -> Result<PathBuf, String> {
    if !database.is_file() {
        return Err(format!("there is no database at {}", database.display()));
    }

    std::fs::create_dir_all(backups_dir)
        .map_err(|error| format!("cannot create the backups folder {}: {error}", backups_dir.display()))?;

    let target = backups_dir.join(file_name);
    if target.exists() {
        return Err(format!(
            "{} already exists, and a Backup is never written over",
            target.display()
        ));
    }

    let manager = DatabaseManager::new(&laravel::config::database::Database::default(), PathBuf::new());
    let connection = manager
        .connect(setup_connection(database))
        .map_err(|error| format!("cannot open the database to back up: {error}"))?;

    // `VACUUM INTO` takes no parameters, so the path is part of the SQL.
    // It is this process's own output, not input from anyone: the folder
    // is Qgateway's, the name is the Version and the clock.
    let escaped = target.display().to_string().replace('\'', "''");
    let sql = format!("VACUUM INTO '{escaped}'");
    connection
        .query(laravel::db::AssertSqlSafe(sql))
        .statement()
        .await
        .map_err(|error| format!("cannot write the Backup to {}: {error}", target.display()))?;

    Ok(target)
}

/// C11 database version compatibility check before launching the Host.
///
/// Reads `host_meta.schema_version` via `DatabaseManager`. When the stored
/// Version is strictly newer than `binary_version` (parsed via `semver::Version`),
/// refuses to start and names the latest Backup file in `backups_dir` to
/// restore. Equal, older, or absent versions pass cleanly.
pub async fn check_database_version(database: &Path, backups_dir: &Path, binary_version: &str) -> Result<(), String> {
    if !database.is_file() {
        return Ok(());
    }

    let manager = DatabaseManager::new(&laravel::config::database::Database::default(), PathBuf::new());
    let connection = manager
        .connect(read_only_connection(database))
        .map_err(|error| format!("cannot open {} for version check: {error}", database.display()))?;

    let has_meta = connection
        .schema()
        .has_table("host_meta")
        .await
        .map_err(|error| format!("cannot inspect schema of {}: {error}", database.display()))?;
    if !has_meta {
        return Ok(());
    }

    let row = connection
        .query("SELECT value FROM host_meta WHERE key = ? LIMIT 1")
        .bind(SCHEMA_VERSION_KEY)
        .select_one()
        .await
        .map_err(|error| format!("cannot read `{SCHEMA_VERSION_KEY}` from host_meta: {error}"))?;

    let Some(row) = row else {
        return Ok(());
    };

    let stored_raw: String = row
        .try_get("value")
        .map_err(|error| format!("cannot decode `host_meta.value`: {error}"))?;
    let stored_str = stored_raw.trim().trim_start_matches('v');
    let binary_str = binary_version.trim().trim_start_matches('v');

    let stored_ver = semver::Version::parse(stored_str)
        .map_err(|error| format!("stored database schema_version `{stored_raw}` is not valid semver: {error}"))?;
    let binary_ver = semver::Version::parse(binary_str)
        .map_err(|error| format!("binary version `{binary_version}` is not valid semver: {error}"))?;

    if stored_ver > binary_ver {
        let restore_hint = match latest_backup(backups_dir) {
            Some(latest) => format!(
                "A newer Qgateway Version ({stored_ver}) wrote this database; this binary is {binary_ver} and \
                 refuses to start.\n  Restore the latest Backup or upgrade Qgateway:\n  Latest Backup: {}",
                latest.display()
            ),
            None => format!(
                "A newer Qgateway Version ({stored_ver}) wrote this database; this binary is {binary_ver} and \
                 refuses to start.\n  No Backup was found in {}.",
                backups_dir.display()
            ),
        };
        return Err(restore_hint);
    }

    Ok(())
}

/// Return the latest `.sqlite` Backup file in `backups_dir` by filename order
/// (filenames begin with `<version>-<YYYYMMDD-HHMMSS>`).
pub fn latest_backup(backups_dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(backups_dir).ok()?;
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".sqlite"))
        })
        .max()
}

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

fn read_only_connection(database: &Path) -> ConnectionConfig {
    ConnectionConfig::sqlite(SqliteOptions::new().filename(database).read_only(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn backup_database_file_copies_sqlite_and_refuses_overwrite() {
        let dir = std::env::temp_dir().join(format!("qgate-backup-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join(DATABASE_FILE);
        let backups_dir = dir.join("backups");

        let manager = DatabaseManager::new(&laravel::config::database::Database::default(), PathBuf::new());
        let conn = manager
            .connect(ConnectionConfig::sqlite(
                SqliteOptions::new().filename(&db_path).create_if_missing(true),
            ))
            .unwrap();
        conn.query("CREATE TABLE host_meta (id INTEGER PRIMARY KEY, key TEXT UNIQUE, value TEXT)")
            .statement()
            .await
            .unwrap();
        conn.query("INSERT INTO host_meta (key, value) VALUES ('schema_version', '0.1.0')")
            .statement()
            .await
            .unwrap();

        let file_name = "0.1.0-20261217-000001.sqlite";
        let first = backup_database_file_named(&db_path, &backups_dir, file_name)
            .await
            .expect("first backup succeeds");
        assert!(first.is_file());
        assert!(
            std::fs::read(&first)
                .unwrap()
                .windows(b"SQLite format 3".len())
                .any(|w| w == b"SQLite format 3")
        );

        let dup = backup_database_file_named(&db_path, &backups_dir, file_name).await;
        assert!(dup.is_err(), "must refuse overwriting existing Backup");

        assert!(check_database_version(&db_path, &backups_dir, "0.1.0").await.is_ok());
        assert!(check_database_version(&db_path, &backups_dir, "0.2.0").await.is_ok());
        let err = check_database_version(&db_path, &backups_dir, "0.0.9")
            .await
            .expect_err("older binary must refuse newer DB");
        assert!(err.contains("0.1.0-20261217-000001.sqlite"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
