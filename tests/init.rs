use laravel::testing::prelude::*;

/// `qgateway init` creates the one Owner and prints a one-time Setup
/// password. It refuses to run twice: a second Owner must never exist.
///
/// `init` writes a boot `.env` only where it is told to. These tests point
/// it at a file of their own inside a fresh directory, never at the real
/// `.env`: an earlier version defaulted to `.env` and overwrote it.
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// A `.env` path that cannot exist yet, inside a directory created fresh
/// for each test. The directory lives under `storage/app`, which git
/// ignores, because the file `init` writes holds a generated `APP_KEY`.
fn fresh_env_path(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::path::Path::new(ROOT)
        .join("storage")
        .join("app")
        .join("init-tests")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    (dir.join(".env"), dir)
}

#[laravel::test]
async fn init_creates_the_owner_and_prints_a_setup_password_once(app: Application) {
    let (env, _dir) = fresh_env_path("creates-owner");

    let result = app.command_args(["init", "--env-path", env.to_str().unwrap()]).await;

    result.assert_successful();

    let stored: Vec<_> = laravel::db::query!("SELECT username FROM users")
        .select()
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "init creates exactly one Owner");
    assert_eq!(
        stored[0].try_get::<String>("username").unwrap(),
        "admin",
        "the Owner's username is admin"
    );
}

#[laravel::test]
async fn init_refuses_to_run_twice(app: Application) {
    let (env, _dir) = fresh_env_path("twice");
    app.command_args(["init", "--env-path", env.to_str().unwrap()])
        .await
        .assert_successful();

    let (second_env, _dir2) = fresh_env_path("twice-again");
    let second = app
        .command_args(["init", "--env-path", second_env.to_str().unwrap()])
        .await;

    second.assert_exit_code(2);
    second.assert_error_output_contains("already");
    let stored: Vec<_> = laravel::db::query!("SELECT username FROM users")
        .select()
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "a second init must not create a second Owner");
    assert!(!second_env.exists(), "a refused init must not write a .env");
}

#[laravel::test]
async fn the_setup_password_is_printed_and_stored_hashed(app: Application) {
    let (env, _dir) = fresh_env_path("setup-password");

    let result = app.command_args(["init", "--env-path", env.to_str().unwrap()]).await;

    result.assert_successful();
    let shown = result.output().to_owned();
    let setup_password = shown
        .lines()
        .find_map(|line| line.strip_prefix("Setup password: "))
        .expect("init prints a `Setup password:` line")
        .trim();
    assert!(!setup_password.is_empty(), "the Setup password is not empty");

    let stored: Vec<_> = laravel::db::query!("SELECT password FROM users")
        .select()
        .await
        .unwrap();
    let hash = stored[0].try_get::<String>("password").unwrap();
    assert_ne!(
        hash, setup_password,
        "the Setup password is stored hashed, never as shown"
    );
}

#[laravel::test]
async fn init_writes_a_boot_env_with_production_defaults(app: Application) {
    let (env, _dir) = fresh_env_path("boot-env");

    app.command_args(["init", "--env-path", env.to_str().unwrap()])
        .await
        .assert_successful();

    let written = std::fs::read_to_string(&env).unwrap();
    assert!(written.contains("APP_ENV=production"), "{written}");
    assert!(written.contains("APP_DEBUG=false"), "{written}");
    assert!(written.contains("APP_CIPHER=AES-256-GCM"), "{written}");
    assert!(written.contains("SERVER_HOST=127.0.0.1"), "{written}");
    assert!(written.contains("APP_KEY=base64:"), "{written}");
}

#[laravel::test]
async fn init_requires_to_be_told_where_to_write(app: Application) {
    let result = app.command("init").await;

    result.assert_exit_code(2);
    let stored: Vec<_> = laravel::db::query!("SELECT username FROM users")
        .select()
        .await
        .unwrap();
    assert!(stored.is_empty(), "init with no --env-path must not create an Owner");
}

#[laravel::test]
async fn init_does_not_overwrite_an_existing_env(app: Application) {
    let (env, _dir) = fresh_env_path("existing-env");
    std::fs::write(&env, "APP_KEY=base64:keep-me\n").unwrap();

    let result = app.command_args(["init", "--env-path", env.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("APP_KEY");
    assert_eq!(
        std::fs::read_to_string(&env).unwrap(),
        "APP_KEY=base64:keep-me\n",
        "an existing .env is left exactly as it was"
    );
    let stored: Vec<_> = laravel::db::query!("SELECT username FROM users")
        .select()
        .await
        .unwrap();
    assert!(stored.is_empty(), "a refused init must not create an Owner");
}
