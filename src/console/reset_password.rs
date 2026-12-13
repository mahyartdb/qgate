use std::path::Path;

use laravel::config::database::{ConnectionConfig, SqliteJournalMode, SqliteOptions, SqliteSynchronous};
use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::prelude::*;

use crate::console::init::{DATABASE_FILE, OWNER_USERNAME};
use crate::host::{PID_FILE, data_folder};

/// Issue a new Setup password for the one Owner.
///
/// The Password is the one thing that cannot be recovered from the Data
/// folder, so this runs only where the person is: a local terminal. It
/// refuses while a Host is running, because the Host is the only writer
/// of the database (DESIGN.md §5), and a Password set here while a Host
/// still served the old one would say one thing and mean another.
///
/// There is no vault yet (milestone one), so the Setup password is the
/// Owner's Password: the hash in the `users` table is replaced, and the
/// new password is shown once. When the vault exists, this command also
/// re-wraps the data key, which means every Credential must be entered
/// again; it will say so then.
#[command("reset-password")]
pub async fn reset_password(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME")]
    data_dir: String,
    console: &mut Console,
    manager: Inject<DatabaseManager>,
) -> laravel::Result<u8> {
    if host_is_running(&data_dir) {
        console.error(
            "Qgateway is running. Stop it first, then reset the Password:\n  \
             qgateway stop\n  \
             qgateway reset-password --data-dir <the same name>",
        );
        return Ok(2);
    }

    let data = match data_folder(&data_dir) {
        Ok(data) => data,
        Err(error) => {
            console.error(format!("qgateway reset-password: {error}"));
            return Ok(2);
        }
    };
    let database = data.join(DATABASE_FILE);
    if !database.is_file() {
        console.error(format!(
            "qgateway reset-password: there is no database at {}.\n  \
             Has Qgateway been set up here? Run qgateway init --data-dir {data_dir} first.",
            database.display()
        ));
        return Ok(2);
    }

    let connection = manager
        .connect(setup_connection(&database))
        .context("cannot open the Owner's database")?;

    let found = connection
        .query("SELECT COUNT(*) AS count FROM users WHERE username = ?")
        .bind(OWNER_USERNAME)
        .select_one()
        .await?
        .ok_or_else(|| laravel::Error::msg("the users table holds no rows to count"))?;
    if found.try_get::<i64>("count")? == 0 {
        console.error(format!(
            "qgateway reset-password: no Owner named {OWNER_USERNAME} exists in the \
             database at {}.",
            database.display()
        ));
        return Ok(2);
    }

    let setup_password = laravel::str::password(20);
    let hash = laravel::hash::make(&setup_password).await?;
    connection
        .query("UPDATE users SET password = ? WHERE username = ?")
        .bind(hash.as_str())
        .bind(OWNER_USERNAME)
        .statement()
        .await
        .context("cannot save the new Password")?;

    console.line(format!("Setup password: {setup_password}"));
    console.new_line();
    console.line(format!(
        "Log in with username `{OWNER_USERNAME}` and this password, then set your own."
    ));
    console.line("It is shown once and is not stored anywhere in plain text.");

    Ok(0)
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

/// The connection to the Owner's database, typed and absolute, so no
/// setting is read and no relative path is resolved against this
/// process's base path.
fn setup_connection(database: &Path) -> ConnectionConfig {
    ConnectionConfig::sqlite(
        SqliteOptions::new()
            .filename(database)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal),
    )
}
