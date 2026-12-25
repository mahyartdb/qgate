use std::process::Command;

use laravel::config::database::{ConnectionConfig, SqliteJournalMode, SqliteOptions, SqliteSynchronous};
use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::model::create;
use laravel::prelude::*;

use crate::host::program_folder;
use crate::models::User;

/// The Owner's fixed username. There is one Owner and no way to add another.
pub const OWNER_USERNAME: &str = "admin";

/// The file inside the Data folder that holds the database.
pub const DATABASE_FILE: &str = "qgateway.sqlite";

/// The name `init` gives the connection it opens before any `.env` exists.
const SETUP_CONNECTION: &str = "qgateway-setup";

/// Set up Qgateway for the first time: create the Data folder, write a boot
/// `.env`, run the Migrations, create the Owner, and print the Setup
/// password.
///
/// This is the first command a person runs, on a machine that has nothing
/// yet: no `.env`, no database, no tables. So it reads no setting, works
/// out where the database is itself, and opens it before anything is
/// written into it.
///
/// The order is fixed by what depends on what:
///
/// 1. The `.env` is written first, because the Migrations are run by the
///    framework's own `migrate` command, which reads its settings from the
///    `.env`. The key it holds is created here and never reaches the
///    database it signs.
/// 2. The Migrations run next, as a child of this process: the same
///    program, the word `migrate`, `--force` because the `.env` this
///    command just wrote says production.
/// 3. The Owner is created last, over a connection `init` opens itself, so
///    no setting is read and no default connection is needed.
///
/// Refuses to overwrite an existing file: a `.env` holds `APP_KEY`, and
/// replacing it would sign out every session and make every sealed secret
/// unreadable.
///
/// `data_dir` is the name of a folder inside the program's folder: the
/// Host and the Migrations resolve the database's relative path against
/// the program folder, because that is where every process that reads the
/// settings starts.
#[command("init")]
pub async fn init(
    /// The name of the Data folder, created inside the program's folder:
    /// it holds the database and, later, the Log, the Backups and the
    /// downloaded Dependencies. Required.
    #[arg(long, value_name = "NAME")]
    data_dir: String,
    console: &mut Console,
    manager: Inject<DatabaseManager>,
) -> laravel::Result<u8> {
    // One install folder: the program beside its `.env` beside its Data
    // folder. `start` reads the `.env` beside the program, so the pieces
    // have no other home, and a person cannot scatter them.
    let program = program_folder().context("cannot find the qgateway program")?;
    let env_file = program.join(".env");
    let data = program.join(&data_dir);

    if env_file.exists() {
        console.error(format!(
            "`{}` already exists. init does not overwrite it: it holds APP_KEY, \
             and a new key would sign out every session and make sealed secrets unreadable.\n  \
             Move the file aside first if you mean to start over.",
            env_file.display()
        ));

        return Ok(2);
    }

    if let Err(error) = std::fs::create_dir_all(&data) {
        console.error(format!(
            "qgateway init: cannot create the Data folder {}: {error}",
            data.display()
        ));
        return Ok(2);
    }

    // The database the `.env` will describe, opened before that `.env`
    // exists. The path in the `.env` is relative to the program folder,
    // which is the base path of the Host and of the Migrations.
    let database = data.join(DATABASE_FILE);
    let database_existed = database.is_file() && std::fs::metadata(&database).map(|m| m.len() > 0).unwrap_or(false);

    // One Owner, ever. The tables may not exist yet, which a fresh install
    // is: that is what the Migrations below are for, so an error here is
    // only refused when it is something else.
    //
    // The connections below are typed and absolute on purpose: a relative
    // path in a URL would be resolved against this process's base path,
    // which is wherever the person stood, not the program folder.
    let setup = || {
        ConnectionConfig::sqlite(
            SqliteOptions::new()
                .filename(database.clone())
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal),
        )
    };
    let connection = manager
        .connect(setup())
        .context("cannot open the database init is setting up")?;
    let users_exist = connection.schema().has_table("users").await;
    if matches!(users_exist, Ok(true)) && owner_exists(&connection).await? {
        console.error(
            "Qgateway is already set up: an Owner exists in the database at \
             the Data folder that was given.\n  \
             Forgot the Password? Run `qgateway reset-password` on this machine.",
        );
        return Ok(2);
    }

    // C11 / DESIGN.md §7: if a non-empty database already existed in the Data
    // folder before init opened it, make a Backup before running Migrations.
    if database_existed {
        let backups = data.join("backups");
        match crate::console::backup::backup_database_file(&database, &backups).await {
            Ok(path) => console.line(format!("Backup written before migrations: {}", path.display())),
            Err(error) => {
                console.error(format!("qgateway init: could not back up existing database: {error}"));
                return Ok(2);
            }
        }
    }

    // The settings the Migrations run under, written before they run,
    // because the framework's own `migrate` command reads them from here.
    let key = laravel::crypt::Encrypter::generate_key(laravel::crypt::Cipher::Aes256Gcm);
    std::fs::write(&env_file, boot_env(&key, &data_dir))
        .with_context(|| format!("`{}` cannot be written", env_file.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&env_file, std::fs::Permissions::from_mode(0o600));
    }

    // The Migrations, by the framework's own command, as a child of this
    // process. It reads its settings from the `.env` in the folder it
    // starts in, so it runs from the program folder, where the `.env` and
    // the Data folder are.
    // `migrate` is this same binary: an installed program is named
    // `qgateway`/`qgateway.exe`, not the build's `qgate`.
    let current = std::env::current_exe().context("cannot find the qgateway program")?;
    let migrate = Command::new(&current)
        .arg("migrate")
        .arg("--force")
        .current_dir(&program)
        .output()
        .context("cannot run the framework's migrations")?;
    if !migrate.status.success() {
        let output = String::from_utf8_lossy(&migrate.stderr);
        console.error(format!(
            "qgateway init: the Migrations failed.\n  {output}\n  \
             Nothing was changed except the `.env` and the empty database. \
             Fix the problem and run init again."
        ));
        return Ok(2);
    }
    console.success("The Migrations ran.");

    // The Owner and the vault, over the connection init opened itself,
    // made the default for these statements so no configured default
    // connection is needed.
    //
    // Both in one scope, and in this order: the Owner's Password hash
    // and the sealed data key are made from the same Setup password, and
    // a login is refused unless both accept it. Sealing is slow on
    // purpose, one Argon2 derivation.
    manager.add_connection(SETUP_CONNECTION, setup());
    let setup_password = laravel::str::password(20);
    let made = manager
        .using_connection(SETUP_CONNECTION, async {
            create!(User {
                name: OWNER_USERNAME,
                username: OWNER_USERNAME,
                email: format!("{OWNER_USERNAME}@qgateway.local"),
                password: &setup_password,
            })
            .await?;

            // Sealing is one Argon2 derivation, pure CPU, so it runs
            // off the thread that is handling this command.
            let sealed = tokio::task::spawn_blocking({
                let password = setup_password.clone();
                move || crate::vault::wrap(&crate::vault::data_key(), password.as_bytes())
            })
            .await
            .map_err(|error| laravel::Error::msg(format!("the data key could not be sealed: {error}")))?;

            crate::vault::store(&sealed).await?;

            let meta_key = crate::console::backup::SCHEMA_VERSION_KEY;
            let meta_val = env!("CARGO_PKG_VERSION");
            let now = laravel::now();
            laravel::db::query!(
                "INSERT INTO host_meta (key, value, created_at, updated_at) \
                 VALUES ({meta_key}, {meta_val}, {now}, {now}) \
                 ON CONFLICT (key) DO UPDATE SET value = {meta_val}, updated_at = {now}"
            )
            .statement()
            .await
        })
        .await;

    if let Err(error) = made {
        console.error(format!(
            "qgateway init: the install could not be finished: {error}\n  \
             An Owner may have been created with no sealed data key, and such an \
             install cannot be logged in to. Move the `.env` and the Data folder \
             aside and run init again."
        ));
        return Ok(2);
    }

    console.line(format!("Setup password: {setup_password}"));
    console.new_line();
    console.line("Log in with username `admin` and this password, then set your own.");
    console.line("It is shown once and is not stored anywhere in plain text.");

    Ok(0)
}

/// Whether the users table holds a row.
async fn owner_exists(connection: &laravel::db::Connection) -> laravel::Result<bool> {
    let row = connection
        .query("SELECT COUNT(*) AS count FROM users")
        .select_one()
        .await?
        .ok_or_else(|| laravel::Error::msg("the users table holds no rows to count"))?;
    Ok(row.try_get::<i64>("count")? > 0)
}

/// Boot settings only. Everything the Owner can change lives in the
/// `settings` table, never here (DESIGN.md §7). The database is the one
/// `init` created in the Data folder, named by a path relative to the
/// folder this `.env` sits in, which is where the Host and the Migrations
/// start.
fn boot_env(key: &str, data_dir: &str) -> String {
    let url = format!(
        "sqlite://{}/{}?mode=rwc&journal_mode=wal&synchronous=normal",
        data_dir.replace('\\', "/"),
        DATABASE_FILE
    );
    format!(
        "APP_NAME=Qgateway\n\
         APP_ENV=production\n\
         APP_KEY={key}\n\
         APP_CIPHER=AES-256-GCM\n\
         APP_DEBUG=false\n\
         APP_URL=http://127.0.0.1:8000\n\
         SERVER_HOST=127.0.0.1\n\
         SERVER_PORT=8000\n\
         \n\
         LOG_CHANNEL=stderr\n\
         LOG_LEVEL=info\n\
         \n\
         DB_CONNECTION=sqlite\n\
         DATABASE_URL={url}\n\
         \n\
         SESSION_DRIVER=database\n\
         SESSION_LIFETIME=120\n\
         SESSION_ENCRYPT=false\n\
         SESSION_TABLE=sessions\n\
         \n\
         CACHE_STORE=database\n\
         DB_CACHE_TABLE=cache\n\
         DB_CACHE_LOCK_TABLE=cache_locks\n\
         \n\
         QUEUE_CONNECTION=database\n\
         DB_QUEUE_TABLE=jobs\n\
         DB_QUEUE=default\n\
         DB_QUEUE_FAILED_TABLE=failed_jobs\n\
         \n\
         BCRYPT_ROUNDS=12\n\
         \n\
         BROADCAST_CONNECTION=log\n\
         \n\
         FILESYSTEM_DISK=local\n\
         \n\
         MAIL_MAILER=log\n\
         MAIL_FROM_ADDRESS=hello@example.com\n\
         MAIL_FROM_NAME=\"Qgateway\"\n\
         \n\
         INERTIA_SSR=false\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `.env` describes production, debug off, and the cipher the
    /// vault is sealed with. Those are not defaults the framework picks;
    /// they are the design (DESIGN.md §7).
    #[test]
    fn the_boot_env_names_production_and_a_key() {
        let key = "base64:not-a-real-key-but-long-enough";
        let written = boot_env(key, "data");

        assert!(written.contains("APP_ENV=production"), "{written}");
        assert!(written.contains("APP_DEBUG=false"), "{written}");
        assert!(written.contains("APP_CIPHER=AES-256-GCM"), "{written}");
        assert!(
            written.contains("APP_KEY=base64:not-a-real-key-but-long-enough"),
            "{written}"
        );
        assert!(written.contains("SERVER_HOST=127.0.0.1"), "{written}");
        assert!(written.contains("SERVER_PORT=8000"), "{written}");
        assert!(
            written.contains("DATABASE_URL=sqlite://data/qgateway.sqlite?"),
            "{written}"
        );
        assert!(!written.contains("password"), "no password belongs in a `.env`");
    }
}
