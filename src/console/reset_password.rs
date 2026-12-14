use std::path::Path;

use laravel::config::database::{ConnectionConfig, SqliteJournalMode, SqliteOptions, SqliteSynchronous};
use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::prelude::ErrorContext as _;

use crate::console::init::{DATABASE_FILE, OWNER_USERNAME};
use crate::host::{PID_FILE, data_folder};

/// Issue a new Setup password for the one Owner, and with it a new data
/// key.
///
/// The Password is the one thing that cannot be recovered from the Data
/// folder, so this runs only where the person is: a local terminal. It
/// refuses while a Host is running, because the Host is the only writer
/// of the database (DESIGN.md §5), and a Password set here while a Host
/// still served the old one would say one thing and mean another.
///
/// The new Password cannot unwrap a data key sealed with the old one:
/// that is the whole point of the seal. So this makes a new data key
/// under the new Password, and every Credential sealed with the old key
/// becomes unreadable and must be entered again. It says so, and asks,
/// before it changes anything. Without the ask, a person who mistyped a
/// command would lose every Credential they have stored.
#[command("reset-password")]
pub async fn reset_password(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME")]
    data_dir: String,
    /// Seal a new data key without asking. For scripts: a run like this
    /// still makes every Credential unreadable.
    #[arg(long)]
    forget_credentials: bool,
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

    // The ask, before anything is changed. A Credential may not exist
    // yet, but the person is the only one who knows, and a run that says
    // nothing costs them nothing.
    if !forget_credentials
        && !console
            .confirm(
                "The data key will be replaced, and every Credential Qgateway has \
                 stored becomes unreadable until you enter it again. Go on?",
            )
            .default(false)
            .await?
    {
        console.info("Nothing was changed.");
        return Ok(0);
    }

    // The new Password, and a data key sealed with it. Both are made
    // before either is written, so a failure here changes nothing.
    let setup_password = laravel::str::password(20);
    let hash = laravel::hash::make(&setup_password).await?;
    let wrapped = tokio::task::spawn_blocking({
        let password = setup_password.clone();
        move || crate::vault::wrap(&crate::vault::data_key(), password.as_bytes())
    })
    .await
    .map_err(|error| laravel::Error::msg(format!("the data key could not be sealed: {error}")))?;

    let sealed = wrapped.sealed.clone();
    let salt = wrapped.salt.clone();
    let numbers = wrapped.cost_numbers();
    let (m_cost, t_cost, p_cost) = (i64::from(numbers.0), i64::from(numbers.1), i64::from(numbers.2));
    let kind = "data_key";
    let name = OWNER_USERNAME;
    let now = laravel::now();

    connection
        .query("UPDATE users SET password = ? WHERE username = ?")
        .bind(hash.as_str())
        .bind(OWNER_USERNAME)
        .statement()
        .await
        .context("cannot save the new Password")?;

    // One row of this kind: the old wrapped key is replaced, not added
    // to, so nothing stale is left beside the new one.
    connection
        .query("DELETE FROM secrets WHERE kind = ?")
        .bind(kind)
        .statement()
        .await?;
    connection
        .query(
            "INSERT INTO secrets (kind, name, sealed, salt, m_cost, t_cost, p_cost, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(kind)
        .bind(name)
        .bind(&sealed)
        .bind(&salt)
        .bind(m_cost)
        .bind(t_cost)
        .bind(p_cost)
        .bind(&now)
        .bind(&now)
        .statement()
        .await
        .context("cannot store the sealed data key")?;

    console.line(format!("Setup password: {setup_password}"));
    console.new_line();
    console.line(format!(
        "Log in with username `{OWNER_USERNAME}` and this password, then set your own."
    ));
    console.line("It is shown once and is not stored anywhere in plain text.");
    console.line(
        "Every Credential Qgateway had stored is unreadable now. Enter it again to seal it under the new Password.",
    );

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
