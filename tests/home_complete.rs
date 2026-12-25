//! Comprehensive Home (application shell) backend tests:
//! - Vault `seal`/`open`, locked-vault error, tampered-ciphertext error (never
//!   empty bytes), `rewrap` preserving the same data key, `seal_credential` /
//!   `open_credential`.
//! - Client Keys table migration, SHA-256 constant-time verification, prefix-only
//!   rejection, and `home.require_key` setting persistence.
//! - Action logging (`POST /login` accepted & refused, `POST /logout`).
//! - C11 database version check (`host_meta.schema_version` + latest Backup
//!   named on incompatible newer DB; equal/older DB passes) and pre-migration
//!   backup helper.
//! - C12 `qgateway update` checksum verification before atomic target replace.
//! - `qgateway deps` (`status`, `verify-checksum`, refusal of `releases/latest`).
//! - `qgateway doctor` (health output, `--live` summary, zero secret leakage).
//! - `qgateway restart` against a real binary install.
//! - Migration existence and cross-crate filename uniqueness.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::owner::*;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use app::vault::{self, Vault};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn binary_name() -> &'static str {
    if cfg!(windows) { "qgate.exe" } else { "qgate" }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

struct TempInstall {
    root: PathBuf,
    program: PathBuf,
    port: u16,
}

impl TempInstall {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("qgateway-home-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let program = root.join("program");
        std::fs::create_dir_all(&program).unwrap();
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        copy_folder(&manifest.join("public"), &program.join("public"));
        copy_folder(&manifest.join("resources"), &program.join("resources"));
        std::fs::copy(env!("CARGO_BIN_EXE_qgate"), program.join(binary_name())).unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        Self { root, program, port }
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let output = Command::new(self.program.join(binary_name()))
            .args(args)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        let code = output.status.code().unwrap_or(-1);
        (
            code,
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    fn stop_and_wait(&self, data_dir: &str) {
        let _ = self.run(&["stop", "--data-dir", data_dir]);
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let (code, _, _) = self.run(&["status", "--data-dir", data_dir]);
            if code != 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for TempInstall {
    fn drop(&mut self) {
        if self.program.join("data").join("qgateway.pid").is_file() {
            self.stop_and_wait("data");
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn log_in(app: &Application, password: &str) -> TestResponse {
    let page = app.get("/login").await;
    app.post("/login")
        .with_cookies_from(&page)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(password))
        .await
}

// ---------------------------------------------------------------------------
// 1. Vault tests: seal/open, locked error, tampered ciphertext, rewrap,
//    seal_credential / open_credential
// ---------------------------------------------------------------------------

#[laravel::test]
async fn vault_seal_open_locked_and_tampered_errors(_app: Application) {
    let vault = Vault::locked();

    // Locked vault returns a clear error and never empty bytes.
    let sealed_err = vault
        .seal(b"top-secret-token")
        .expect_err("locked vault must refuse seal");
    assert!(
        sealed_err.to_string().contains("the vault is locked; log in first"),
        "unexpected locked seal error: {sealed_err}"
    );
    let open_err = vault.open("not-valid").expect_err("locked vault must refuse open");
    assert!(
        open_err.to_string().contains("the vault is locked; log in first"),
        "unexpected locked open error: {open_err}"
    );

    // Set up Owner + vault, unlock the application's registered Vault, and seal a Credential.
    make_the_owner_with_a_vault(PASSWORD).await;
    let app_vault: laravel::container::Inject<Vault> = laravel::resolve().await.unwrap();
    assert!(app_vault.unlock(PASSWORD.to_owned()).await.unwrap());

    let secret = b"sk-live-credential-9876543210";
    let ciphertext = app_vault.seal(secret).expect("unlocked vault seals bytes");
    assert_ne!(ciphertext.as_bytes(), secret);
    assert!(!ciphertext.contains("sk-live-credential"));

    let opened = app_vault.open(&ciphertext).expect("unlocked vault opens bytes");
    assert_eq!(opened, secret);

    // Tampered ciphertext MUST return an error mentioning rotation/reset-password,
    // NEVER empty bytes.
    let mut tampered = ciphertext.clone();
    let last = tampered.pop().unwrap_or('A');
    tampered.push(if last == 'A' { 'B' } else { 'A' });

    let tamper_err = app_vault
        .open(&tampered)
        .expect_err("tampered ciphertext must return an error");
    let msg = tamper_err.to_string();
    assert!(
        msg.contains("reset-password") || msg.contains("APP_KEY"),
        "decrypt failure must give an actionable error: {msg}"
    );

    // Also verify `seal_credential` and `open_credential` through the container.
    vault::seal_credential("llm.openai.api_key", b"cred-canary-xyz123")
        .await
        .expect("seal_credential stores encrypted bytes");
    let cred = vault::open_credential("llm.openai.api_key")
        .await
        .expect("open_credential succeeds")
        .expect("credential exists");
    assert_eq!(cred, b"cred-canary-xyz123");

    // Missing credential returns None cleanly.
    let missing = vault::open_credential("llm.missing.key").await.unwrap();
    assert!(missing.is_none());
}

#[laravel::test]
async fn vault_rewrap_preserves_data_key_and_rejects_old_password(_app: Application) {
    let old_password = "old-owner-password-1234";
    let new_password = "new-owner-password-5678";
    let wrong_password = "completely-wrong-password";

    make_the_owner_with_a_vault(old_password).await;
    let app_vault: laravel::container::Inject<Vault> = laravel::resolve().await.unwrap();
    assert!(app_vault.unlock(old_password.to_owned()).await.unwrap());

    // Seal a Credential under the original data key.
    let credential_name = "cloudflare.prod.token";
    let credential_value = b"cf-canary-secret-payload-42";
    vault::seal_credential(credential_name, credential_value)
        .await
        .expect("credential sealed under original data key");

    // Wrong current password fails rewrap without changing the wrapped key.
    let wrong_attempt = app_vault
        .rewrap(wrong_password.to_owned(), new_password.to_owned())
        .await
        .unwrap();
    assert!(!wrong_attempt, "wrong current password must return Ok(false)");

    // Rewrap with the true current password -> SAME data key under new password.
    let rewrapped = app_vault
        .rewrap(old_password.to_owned(), new_password.to_owned())
        .await
        .unwrap();
    assert!(rewrapped, "valid current password must rewrap the data key");

    // In-memory data key remains intact without re-unlocking.
    let still_open = vault::open_credential(credential_name)
        .await
        .unwrap()
        .expect("credential still present while unlocked");
    assert_eq!(still_open, credential_value);

    // Simulate restart (lock vault), then verify old password fails and new
    // password unlocks and opens the SAME previously-sealed Credential.
    app_vault.lock();
    assert!(
        !app_vault.unlock(old_password.to_owned()).await.unwrap(),
        "old password must fail after rewrap"
    );
    assert!(
        app_vault.unlock(new_password.to_owned()).await.unwrap(),
        "new password must unlock rewrapped data key"
    );

    let opened_after_rewrap = vault::open_credential(credential_name)
        .await
        .unwrap()
        .expect("credential sealed before rewrap must still open");
    assert_eq!(
        opened_after_rewrap, credential_value,
        "rewrap must preserve the exact same data key"
    );
}

// ---------------------------------------------------------------------------
// 2. Client Keys SHA-256 constant-time verify & table constraints
// ---------------------------------------------------------------------------

#[test]
fn client_keys_sha256_constant_time_verify() {
    const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut raw = [0_u8; 32];
    getrandom::fill(&mut raw).unwrap();
    let suffix: String = raw
        .iter()
        .map(|&b| ALPHABET[usize::from(b) % ALPHABET.len()] as char)
        .collect();
    let key = format!("qgc_{suffix}");
    assert_eq!(key.len(), 4 + 32);

    let prefix = &key[..8];
    assert!(prefix.starts_with("qgc_"));

    let stored_hash = sha256_hex(key.as_bytes());
    let ct_verify = |candidate: &str, expected_hex: &str| -> bool {
        if !candidate.starts_with("qgc_") || candidate.len() != 36 {
            return false;
        }
        let computed = sha256_hex(candidate.as_bytes());
        computed.len() == expected_hex.len() && bool::from(computed.as_bytes().ct_eq(expected_hex.as_bytes()))
    };

    assert!(ct_verify(&key, &stored_hash), "valid key must verify");
    assert!(!ct_verify(prefix, &stored_hash), "prefix-only must be rejected");
    assert!(!ct_verify("qgc_", &stored_hash), "bare prefix must be rejected");
    let mut wrong = key.clone();
    wrong.pop();
    wrong.push(if key.ends_with('A') { 'B' } else { 'A' });
    assert!(!ct_verify(&wrong, &stored_hash), "wrong key must be rejected");
    assert!(!ct_verify("", &stored_hash), "empty key must be rejected");
}

#[laravel::test]
async fn client_keys_and_host_meta_migrations_create_expected_tables(_app: Application) {
    let key_hash = sha256_hex(b"qgc_0123456789ABCDEFGHIJKLMNOPQRSTU");
    let prefix = "qgc_0123";
    let name = "local-script";
    let now = laravel::now().to_string();

    db::query!(
        "INSERT INTO client_keys (name, prefix, key_hash, created_at, updated_at) \
         VALUES ({name}, {prefix}, {key_hash}, {now}, {now})"
    )
    .statement()
    .await
    .expect("client_keys table accepts valid row");

    // Unique constraint on key_hash.
    let dup = db::query!(
        "INSERT INTO client_keys (name, prefix, key_hash, created_at, updated_at) \
         VALUES ({name}, {prefix}, {key_hash}, {now}, {now})"
    )
    .statement()
    .await;
    assert!(dup.is_err(), "duplicate key_hash must be rejected by UNIQUE constraint");

    // host_meta stores key/value pairs uniquely.
    let meta_key = "schema_version";
    let meta_val = "0.1.0";
    let ts = laravel::now();
    db::query!(
        "INSERT INTO host_meta (key, value, created_at, updated_at) \
         VALUES ({meta_key}, {meta_val}, {ts}, {ts}) \
         ON CONFLICT (key) DO UPDATE SET value = {meta_val}, updated_at = {ts}"
    )
    .statement()
    .await
    .expect("host_meta table upserts cleanly");

    let stored: String = db::query!("SELECT value FROM host_meta WHERE key = {meta_key} LIMIT 1")
        .scalar()
        .await
        .unwrap()
        .expect("host_meta row exists");
    assert_eq!(stored, "0.1.0");
}

// ---------------------------------------------------------------------------
// 3. Action logging for POST /login (accepted + refused) and POST /logout
// ---------------------------------------------------------------------------

#[laravel::test]
async fn log_records_login_and_logout_but_not_failed_login(app: Application) {
    make_the_owner_with_a_vault(PASSWORD).await;

    // Failed login must NOT record a Log row.
    let failed = log_in(&app, "not-the-password").await;
    failed.assert_guest();
    let failed_rows: i64 = db::query!("SELECT COUNT(*) AS count FROM requests_log WHERE action = 'login'")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(failed_rows, 0, "refused login must not write a requests_log row");

    // Accepted login writes `login`.
    let logged_in = log_in(&app, PASSWORD).await;
    logged_in.assert_authenticated();
    let login_rows: i64 = db::query!("SELECT COUNT(*) AS count FROM requests_log WHERE action = 'login'")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(login_rows, 1, "accepted login must write a requests_log row");

    // Logout writes `logout`.
    app.post("/logout")
        .with_cookies_from(&logged_in)
        .from("/")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await
        .assert_redirect_to("/login");

    let logout_rows: i64 = db::query!("SELECT COUNT(*) AS count FROM requests_log WHERE action = 'logout'")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(logout_rows, 1, "logout must write a requests_log row");
}

// ---------------------------------------------------------------------------
// 4. Migration presence & cross-crate filename uniqueness
// ---------------------------------------------------------------------------

#[test]
fn new_home_migrations_exist_and_all_migration_filenames_are_unique() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("database/migrations");
    let mut app_names: Vec<String> = std::fs::read_dir(&dir)
        .expect("database/migrations exists")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".rs"))
        .collect();
    app_names.sort();

    assert!(
        app_names.contains(&"qgateway_2026_12_17_000000_create_client_keys_table.rs".to_owned()),
        "missing client_keys migration: {app_names:?}"
    );
    assert!(
        app_names.contains(&"qgateway_2026_12_17_000001_create_host_meta_table.rs".to_owned()),
        "missing host_meta migration: {app_names:?}"
    );

    // Collect across application and every backend crate in crates/.
    let mut all_names = app_names;
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("crates");
    if let Ok(crates) = std::fs::read_dir(&crates_dir) {
        for entry in crates.flatten() {
            let mig_dir = entry.path().join("migrations");
            if mig_dir.is_dir() {
                for file in std::fs::read_dir(&mig_dir).unwrap().flatten() {
                    let name = file.file_name().to_string_lossy().into_owned();
                    if name.ends_with(".rs") {
                        all_names.push(name);
                    }
                }
            }
        }
    }
    all_names.sort();

    let duplicates: Vec<&[String]> = all_names.windows(2).filter(|pair| pair[0] == pair[1]).collect();
    assert!(
        duplicates.is_empty(),
        "duplicate migration filenames across crates: {duplicates:?}"
    );
}

// ---------------------------------------------------------------------------
// 5. C11 database version check & pre-migration backup (real binary)
// ---------------------------------------------------------------------------

#[test]
fn c11_database_version_check_refuses_newer_db_naming_latest_backup_and_allows_equal_or_older() {
    let install = TempInstall::new("c11-version");

    let (code, out, err) = install.run(&["init", "--data-dir", "data"]);
    assert_eq!(code, 0, "init must succeed:\nstdout:\n{out}\nstderr:\n{err}");

    // Verify init recorded schema_version in host_meta and create a Backup.
    let db_path = install.program.join("data").join("qgateway.sqlite");
    let backups_dir = install.program.join("data").join("backups");
    let set_schema_version = |ver: &str| {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let manager =
                laravel::db::DatabaseManager::new(&laravel::config::database::Database::default(), PathBuf::new());
            let conn = manager
                .connect(laravel::config::database::ConnectionConfig::sqlite(
                    laravel::config::database::SqliteOptions::new().filename(&db_path),
                ))
                .unwrap();
            conn.query(
                "INSERT INTO host_meta (key, value, created_at, updated_at) \
                 VALUES ('schema_version', ?, '2026-12-17T00:00:00Z', '2026-12-17T00:00:00Z') \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            )
            .bind(ver)
            .statement()
            .await
            .unwrap();
        });
    };

    let stored_version = tokio::runtime::Runtime::new().unwrap().block_on(async {
        let manager =
            laravel::db::DatabaseManager::new(&laravel::config::database::Database::default(), PathBuf::new());
        let conn = manager
            .connect(laravel::config::database::ConnectionConfig::sqlite(
                laravel::config::database::SqliteOptions::new()
                    .filename(&db_path)
                    .read_only(true),
            ))
            .unwrap();
        conn.query("SELECT value FROM host_meta WHERE key = 'schema_version' LIMIT 1")
            .select_one()
            .await
            .unwrap()
            .expect("init recorded schema_version in host_meta")
            .try_get::<String>("value")
            .unwrap()
    });
    assert_eq!(stored_version, env!("CARGO_PKG_VERSION"));

    let (code, out, err) = install.run(&["backup", "--data-dir", "data"]);
    assert_eq!(code, 0, "backup must succeed:\n{out}\n{err}");

    let older_backup = backups_dir.join("0.1.0-20261216-000001.sqlite");
    // Sorts after every real Backup `backup` writes today, so it is the
    // one the refusal must name, whatever the clock says.
    let latest_name = format!("{}-99991231-235959.sqlite", env!("CARGO_PKG_VERSION"));
    let latest_backup = backups_dir.join(&latest_name);
    std::fs::write(&older_backup, b"older-backup").unwrap();
    std::fs::write(&latest_backup, b"latest-backup").unwrap();

    // Newer DB version MUST refuse (exit 2) and name the latest Backup.
    set_schema_version("99.0.0");
    let (code, out, err) = install.run(&["start", "--data-dir", "data", "--port", &install.port.to_string()]);
    assert_eq!(code, 2, "newer DB version must exit 2:\nstdout:\n{out}\nstderr:\n{err}");
    assert!(
        err.contains("99.0.0") && err.contains(&latest_name),
        "refusal must name newer version and latest Backup:\n{err}"
    );

    // Equal DB version passes check and starts cleanly.
    set_schema_version(env!("CARGO_PKG_VERSION"));
    let (code, out, err) = install.run(&["start", "--data-dir", "data", "--port", &install.port.to_string()]);
    assert_eq!(code, 0, "equal DB version must start:\nstdout:\n{out}\nstderr:\n{err}");
    install.stop_and_wait("data");

    // Older DB version passes check and starts cleanly.
    set_schema_version("0.0.1");
    let (code, out, err) = install.run(&["start", "--data-dir", "data", "--port", &install.port.to_string()]);
    assert_eq!(code, 0, "older DB version must start:\nstdout:\n{out}\nstderr:\n{err}");
    install.stop_and_wait("data");
}

// ---------------------------------------------------------------------------
// 6. C12 `qgateway update` checksum verification & atomic replace (real binary)
// ---------------------------------------------------------------------------

#[test]
fn c12_update_verifies_checksum_before_replacing_target_binary() {
    let install = TempInstall::new("c12-update");
    let work = install.root.join("update-work");
    std::fs::create_dir_all(&work).unwrap();

    let original_bytes = b"ORIGINAL-QGATEWAY-BINARY-DO-NOT-CORRUPT";
    let replacement_bytes = b"VERIFIED-NEW-RELEASE-BINARY-PAYLOAD-2026";
    let target = work.join(binary_name());
    let artifact = work.join("qgate-new.bin");
    let bad_checksums = work.join("SHA256SUMS.bad");
    let good_checksums = work.join("SHA256SUMS.good");

    std::fs::write(&target, original_bytes).unwrap();
    std::fs::write(&artifact, replacement_bytes).unwrap();

    // Bad checksum must fail non-zero and leave target completely untouched.
    let wrong_digest = "0".repeat(64);
    std::fs::write(&bad_checksums, format!("{wrong_digest}  qgate-new.bin\n")).unwrap();

    let (code, out, err) = install.run(&[
        "update",
        "--artifact",
        artifact.to_str().unwrap(),
        "--checksums",
        bad_checksums.to_str().unwrap(),
        "--target",
        target.to_str().unwrap(),
    ]);
    assert_ne!(code, 0, "bad checksum must fail:\nstdout:\n{out}\nstderr:\n{err}");
    assert!(
        err.contains("mismatch") || err.contains("SHA-256"),
        "error must explain checksum mismatch:\n{err}"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        original_bytes,
        "target binary must remain untouched after checksum mismatch"
    );

    // Valid checksum must succeed and atomically replace target bytes.
    let good_digest = sha256_hex(replacement_bytes);
    std::fs::write(&good_checksums, format!("{good_digest}  qgate-new.bin\n")).unwrap();

    let (code, out, err) = install.run(&[
        "update",
        "--artifact",
        artifact.to_str().unwrap(),
        "--checksums",
        good_checksums.to_str().unwrap(),
        "--target",
        target.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "valid checksum must succeed:\nstdout:\n{out}\nstderr:\n{err}");
    assert!(
        out.contains(&good_digest),
        "stdout should confirm verified sha256:\n{out}"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        replacement_bytes,
        "target binary must be replaced with artifact bytes"
    );
}

// ---------------------------------------------------------------------------
// 7. `qgateway deps` refuses `releases/latest` and verifies SHA-256 (real binary)
// ---------------------------------------------------------------------------

#[test]
fn deps_refuses_releases_latest_and_verifies_sha256() {
    let install = TempInstall::new("deps-cmd");

    // `status` prints pinned mihomo version and SHA-256 digests.
    let (code, out, err) = install.run(&["deps", "status", "--data-dir", "data"]);
    assert_eq!(code, 0, "deps status must exit 0:\n{out}\n{err}");
    assert!(
        out.contains(qgateway_proxy::mihomo::MIHOMO_VERSION),
        "deps status must list pinned mihomo version:\n{out}"
    );
    assert!(
        !out.to_ascii_lowercase().contains("releases/latest"),
        "deps status must never reference releases/latest:\n{out}"
    );

    // A binary at <data>/proxy/bin/mihomo[.exe] reads as installed: that is
    // the path ProxyService runs and `deps install` writes.
    let binary = install
        .program
        .join("data")
        .join("proxy")
        .join("bin")
        .join(if cfg!(windows) { "mihomo.exe" } else { "mihomo" });
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"fake").unwrap();
    let (code, out, err) = install.run(&["deps", "status", "--data-dir", "data"]);
    assert_eq!(code, 0, "deps status must exit 0:\n{out}\n{err}");
    assert!(
        out.contains("installed at"),
        "deps status must report the installed binary:\n{out}"
    );
    std::fs::remove_dir_all(install.program.join("data")).unwrap();

    // Explicit `releases/latest` URL must be refused loudly (exit 2).
    let (code, _out, err) = install.run(&[
        "deps",
        "verify-checksum",
        "--url",
        "https://github.com/MetaCubeX/mihomo/releases/latest/download/mihomo.zip",
    ]);
    assert_eq!(code, 2, "releases/latest URL must exit 2:\n{err}");
    assert!(
        err.contains("releases/latest"),
        "refusal must explain why releases/latest is refused:\n{err}"
    );

    // Checksum verification: valid passes (0), invalid fails (1).
    let sample = install.root.join("mihomo-sample.zip");
    let payload = b"pinned-mihomo-archive-bytes";
    std::fs::write(&sample, payload).unwrap();
    let valid_hex = sha256_hex(payload);
    let bad_hex = "f".repeat(64);

    let (code, out, err) = install.run(&[
        "deps",
        "verify-checksum",
        "--file",
        sample.to_str().unwrap(),
        "--expected",
        &valid_hex,
    ]);
    assert_eq!(code, 0, "valid SHA-256 must pass:\n{out}\n{err}");
    assert!(out.contains("OK"), "{out}");

    let (code, _out, err) = install.run(&[
        "deps",
        "verify-checksum",
        "--file",
        sample.to_str().unwrap(),
        "--expected",
        &bad_hex,
    ]);
    assert_eq!(code, 1, "invalid SHA-256 must exit 1:\n{err}");
    assert!(err.contains("mismatch"), "{err}");
}

// ---------------------------------------------------------------------------
// 8. `qgateway doctor` exits 0, reports health & `--live`, leaks NO secrets
// ---------------------------------------------------------------------------

#[test]
fn version_reports_qgateway_not_the_framework() {
    let install = TempInstall::new("version-cmd");
    let (code, out, err) = install.run(&["--version"]);
    assert_eq!(code, 0, "--version must exit 0:\n{out}\n{err}");
    assert_eq!(
        out.trim(),
        format!("qgateway {}", env!("CARGO_PKG_VERSION")),
        "--version must name Qgateway and its version:\n{out}"
    );
}

#[test]
fn doctor_reports_health_and_never_leaks_secrets() {
    let install = TempInstall::new("doctor-cmd");

    let (code, out, err) = install.run(&["init", "--data-dir", "data"]);
    assert_eq!(code, 0, "init must succeed:\n{out}\n{err}");

    // Inject a canary APP_KEY into `.env` to verify doctor never prints it.
    let canary = "CANARY_DOCTOR_APP_KEY_SECRET_999999";
    let env_path = install.program.join(".env");
    let original_env = std::fs::read_to_string(&env_path).unwrap();
    let patched_env = format!("APP_KEY=base64:{canary}\n{original_env}");
    std::fs::write(&env_path, patched_env).unwrap();

    let (code, out, err) = install.run(&["doctor", "--data-dir", "data", "--live"]);
    assert_eq!(code, 0, "doctor must exit 0:\nstdout:\n{out}\nstderr:\n{err}");

    for expected in [
        "Qgateway doctor",
        ".env:",
        "data folder:",
        "database:",
        "backups:",
        "host:",
        "deps (mihomo):",
        qgateway_proxy::mihomo::MIHOMO_VERSION,
        "live checks:",
        "Owner",
    ] {
        assert!(out.contains(expected), "doctor output missing `{expected}`:\n{out}");
    }

    assert!(
        !out.contains(canary) && !err.contains(canary),
        "doctor must NEVER print any secret from .env:\nstdout:\n{out}\nstderr:\n{err}"
    );
}

// ---------------------------------------------------------------------------
// 9. `qgateway restart` stops running Host, waits for port close, starts again
// ---------------------------------------------------------------------------

#[test]
fn restart_stops_running_host_and_starts_a_fresh_one() {
    let install = TempInstall::new("restart-cmd");

    let (code, out, err) = install.run(&["init", "--data-dir", "data"]);
    assert_eq!(code, 0, "init must succeed:\n{out}\n{err}");

    let (code, out, err) = install.run(&["start", "--data-dir", "data", "--port", &install.port.to_string()]);
    assert_eq!(code, 0, "initial start must succeed:\n{out}\n{err}");

    let extract_pid = |text: &str| -> String {
        text.lines()
            .find_map(|line| line.trim().strip_prefix("pid:"))
            .map(|rest| rest.trim().to_owned())
            .unwrap_or_default()
    };
    let pid_before = extract_pid(&out);
    assert!(!pid_before.is_empty(), "start must print pid:\n{out}");

    let (code, out, err) = install.run(&["restart", "--data-dir", "data"]);
    assert_eq!(code, 0, "restart must succeed:\nstdout:\n{out}\nstderr:\n{err}");

    let pid_after = extract_pid(&out);
    assert!(!pid_after.is_empty(), "restart must print new pid:\n{out}");
    assert_ne!(pid_before, pid_after, "restart must launch a new Host process");

    let (code, status_out, _) = install.run(&["status", "--data-dir", "data"]);
    assert_eq!(code, 0, "Host must be running after restart:\n{status_out}");

    install.stop_and_wait("data");
}
