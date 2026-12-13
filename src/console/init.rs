use laravel::console::{Console, command};
use laravel::model::create;
use laravel::prelude::*;

use crate::models::User;

/// The Owner's fixed username. There is one Owner and no way to add another.
pub const OWNER_USERNAME: &str = "admin";

/// Set up Qgateway for the first time: create the Owner, write a boot `.env`
/// to `env_path`, and print the one-time Setup password.
///
/// Refuses to run again once an Owner exists, so a second Owner can never
/// be created by accident. Refuses to overwrite an existing file: a `.env`
/// holds `APP_KEY`, and replacing it would sign out every session and make
/// every sealed secret unreadable.
///
/// `env_path` has no default on purpose. A default of `.env` is a default
/// that overwrites the real one, and a test that forgot the option did
/// exactly that.
#[command("init")]
pub async fn init(
    /// Where to write the boot `.env`. Required.
    #[arg(long, value_name = "PATH")]
    env_path: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    if User::query().count().await? > 0 {
        console.error(
            "Qgateway is already set up: an Owner exists.\n  \
             Forgot the Password? Run `qgateway reset-password` on this machine.",
        );

        return Ok(2);
    }

    if std::path::Path::new(&env_path).exists() {
        console.error(format!(
            "`{env_path}` already exists. init does not overwrite it: it holds APP_KEY, \
             and a new key would sign out every session and make sealed secrets unreadable.\n  \
             Move the file aside first if you mean to start over."
        ));

        return Ok(2);
    }

    let setup_password = laravel::str::password(20);

    create!(User {
        name: OWNER_USERNAME,
        username: OWNER_USERNAME,
        email: format!("{OWNER_USERNAME}@qgateway.local"),
        password: &setup_password,
    })
    .await?;

    let key = laravel::crypt::Encrypter::generate_key(laravel::config().app.cipher);
    std::fs::write(&env_path, boot_env(&key)).with_context(|| format!("cannot write {env_path}"))?;

    console.line(format!("Setup password: {setup_password}"));
    console.new_line();
    console.line("Log in with username `admin` and this password, then set your own.");
    console.line("It is shown once and is not stored anywhere in plain text.");

    Ok(0)
}

/// Boot settings only. Everything the Owner can change lives in the
/// `settings` table, never here (DESIGN.md §7).
fn boot_env(key: &str) -> String {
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
         DATABASE_URL=sqlite://data/qgateway.sqlite?mode=rwc&journal_mode=wal&synchronous=normal\n\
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
