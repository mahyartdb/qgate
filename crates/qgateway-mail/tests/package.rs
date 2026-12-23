//! End-to-end package tests for `qgateway-mail` against a real temporary
//! SQLite database (`tempfile::TempDir`), never importing `app` (DESIGN.md §10).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use qgateway_mail::MailServiceProvider;
use qgateway_mail::provider::hash_worker_secret;
use qgateway_mail::seam::{BoxFuture, SecretStore};
use qgateway_mail::worker_script::{MAX_MESSAGE_BYTES, SECRET_HEADER};
use tempfile::TempDir;

/// In-memory stand-in for the application's vault-backed `SecretStore`.
#[derive(Debug, Default)]
struct FakeSecretStore {
    sealed: Mutex<HashMap<String, String>>,
}

impl FakeSecretStore {
    fn get(&self, name: &str) -> Option<String> {
        self.sealed.lock().unwrap().get(name).cloned()
    }

    fn raw_values(&self) -> Vec<String> {
        self.sealed.lock().unwrap().values().cloned().collect()
    }
}

impl SecretStore for FakeSecretStore {
    fn seal<'a>(&'a self, name: &'a str, secret: &'a str) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            self.sealed.lock().unwrap().insert(name.to_owned(), secret.to_owned());
            Ok(())
        })
    }

    fn open<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<Option<String>>> {
        Box::pin(async move { Ok(self.sealed.lock().unwrap().get(name).cloned()) })
    }

    fn forget<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            self.sealed.lock().unwrap().remove(name);
            Ok(())
        })
    }
}

struct TestEnv {
    _dir: TempDir,
    db_path: std::path::PathBuf,
    db_url: String,
}

impl TestEnv {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir for sqlite db");
        let db_path = dir.path().join("mail_test.sqlite");
        let db_url = format!(
            "sqlite://{}?mode=rwc&journal_mode=wal&synchronous=normal",
            db_path.display()
        );
        Self {
            _dir: dir,
            db_path,
            db_url,
        }
    }

    fn configure(&self, store: Arc<FakeSecretStore>) -> ApplicationBuilder {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_envs([
                ("APP_ENV", "testing"),
                ("APP_DEBUG", "true"),
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", self.db_url.as_str()),
                ("SESSION_DRIVER", "memory"),
                ("CACHE_STORE", "memory"),
                ("QUEUE_CONNECTION", "sync"),
                ("MAIL_MAILER", "log"),
                ("OTEL_SDK_DISABLED", "true"),
            ])
            .with_providers(|providers| {
                providers.add(MailServiceProvider);
            })
            .with_services(move |services| {
                services.instance_as(Arc::clone(&store) as Arc<dyn SecretStore>);
            })
            .refresh_database()
    }

    fn app(&self, store: Arc<FakeSecretStore>) -> Application {
        self.configure(store).create()
    }

    fn app_without_refresh(&self, store: Arc<FakeSecretStore>) -> Application {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_envs([
                ("APP_ENV", "testing"),
                ("APP_DEBUG", "true"),
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", self.db_url.as_str()),
                ("SESSION_DRIVER", "memory"),
                ("CACHE_STORE", "memory"),
                ("QUEUE_CONNECTION", "sync"),
                ("MAIL_MAILER", "log"),
                ("OTEL_SDK_DISABLED", "true"),
            ])
            .with_providers(|providers| {
                providers.add(MailServiceProvider);
            })
            .with_services(move |services| {
                services.instance_as(Arc::clone(&store) as Arc<dyn SecretStore>);
            })
            .create()
    }
}

fn sample_rfc5322(recipient: &str, code: &str) -> String {
    format!(
        concat!(
            "From: Acme Auth <noreply@acme.test>\r\n",
            "To: {recipient}\r\n",
            "Subject: Your verification code\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/alternative; boundary=\"bnd\"\r\n",
            "\r\n",
            "--bnd\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "\r\n",
            "Your verification code is {code}.\r\n",
            "Reset link: https://acme.test/reset-password?u=9\r\n",
            "--bnd\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<html><body><p>Your verification code is <b>{code}</b>.</p>",
            "<script>alert('xss')</script>",
            "<img src=\"https://pixel.evil/track.png\">",
            "<form action=\"https://evil.test\"><input name=\"code\"></form>",
            "<a href=\"https://acme.test/verify?code={code}\">Verify Now</a>",
            "<a href=\"https://acme.test/unsubscribe\">Unsubscribe</a>",
            "</body></html>\r\n",
            "--bnd--\r\n"
        ),
        recipient = recipient,
        code = code
    )
}

#[laravel::test]
async fn migrations_create_mail_tables_on_real_sqlite_file() -> laravel::Result<()> {
    let env = TestEnv::new();
    let store = Arc::new(FakeSecretStore::default());
    let app = env.app(store);

    let (domain_table, emails_table, address_table): (Option<String>, Option<String>, Option<String>) = app
        .scope(async || {
            let domain_table =
                db::query!("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'mail_domains'")
                    .scalar::<String>()
                    .await?;
            let emails_table =
                db::query!("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'mail_emails'")
                    .scalar::<String>()
                    .await?;
            // Address-not-kept rule: no addresses table may ever exist.
            let address_table =
                db::query!("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'mail_addresses'")
                    .scalar::<String>()
                    .await?;
            Ok::<(Option<String>, Option<String>, Option<String>), laravel::Error>((
                domain_table,
                emails_table,
                address_table,
            ))
        })
        .await?;

    assert_eq!(domain_table.as_deref(), Some("mail_domains"));
    assert_eq!(emails_table.as_deref(), Some("mail_emails"));
    assert_eq!(address_table, None);

    app.assert_database_empty("mail_domains").await;
    app.assert_database_empty("mail_emails").await;

    Ok(())
}

#[laravel::test]
async fn domain_crud_generates_secret_once_seals_credential_and_cleans_up() -> laravel::Result<()> {
    let env = TestEnv::new();
    let store = Arc::new(FakeSecretStore::default());
    let app = env.app(Arc::clone(&store));

    // Reject invalid hostnames.
    for bad in [
        "",
        "localhost",
        "127.0.0.1",
        "https://acme.test",
        "bad label.test",
        "-bad.test",
    ] {
        app.post("/api/mail/domains")
            .json(json!({ "domain": bad }))
            .await
            .assert_unprocessable();
    }

    // Create domain: generates qgm_<32-alnum> secret and seals cf_credential.
    let cf_canary = "CF_CANARY_TOKEN_SUPER_SECRET_987654";
    let create_resp = app
        .post("/api/mail/domains")
        .json(json!({
            "domain": "Acme.TEST",
            "cf_credential": cf_canary,
        }))
        .await;
    create_resp.assert_created();

    let created_json = create_resp.json();
    assert_eq!(created_json["domain"], "acme.test");
    assert_eq!(created_json["enabled"], true);
    assert_eq!(created_json["created"], true);
    assert_eq!(created_json["cf_credential_last4"], "7654");
    assert!(created_json.get("cf_credential").is_none());

    let generated_secret = created_json["worker_secret"]
        .as_str()
        .expect("worker_secret returned once on creation")
        .to_owned();
    assert!(
        generated_secret.starts_with("qgm_"),
        "expected qgm_ prefix, got {generated_secret}"
    );
    assert_eq!(generated_secret.len(), 4 + 32);
    assert!(
        generated_secret[4..].chars().all(|c| c.is_ascii_alphanumeric()),
        "expected 32 alphanumeric chars after qgm_, got {generated_secret}"
    );
    let expected_last4 = &generated_secret[generated_secret.len() - 4..];
    assert_eq!(created_json["worker_secret_last4"], expected_last4);

    // SecretStore sealed the Cloudflare credential under mail.cloudflare.<domain>.
    assert_eq!(store.get("mail.cloudflare.acme.test").as_deref(), Some(cf_canary));

    // Database stores ONLY SHA-256 hash and last4, never raw secrets.
    let row = app
        .scope(async || {
            db::query!(
                "SELECT domain, enabled, worker_secret_hash, worker_secret_last4, cf_credential_last4 \
                 FROM mail_domains WHERE domain = 'acme.test'"
            )
            .select_one()
            .await
        })
        .await?
        .expect("row exists");
    let stored_hash: String = row.try_get("worker_secret_hash")?;
    assert_eq!(stored_hash, hash_worker_secret(&generated_secret));
    assert_ne!(stored_hash, generated_secret);
    let stored_last4: String = row.try_get("worker_secret_last4")?;
    assert_eq!(stored_last4, expected_last4);

    // GET /api/mail/domains NEVER exposes raw worker_secret or cf_credential.
    let list_resp = app.get("/api/mail/domains").await;
    list_resp.assert_ok();
    let list_text = list_resp.text();
    assert!(!list_text.contains(&generated_secret));
    assert!(!list_text.contains(cf_canary));
    list_resp.assert_json(json!([
        {
            "domain": "acme.test",
            "enabled": true,
            "worker_secret_last4": expected_last4,
            "cf_credential_last4": "7654",
        }
    ]));

    // Updating domain keeps existing worker_secret and omits worker_secret from response.
    let update_resp = app
        .post("/api/mail/domains")
        .json(json!({
            "domain": "acme.test",
            "enabled": true,
        }))
        .await;
    update_resp.assert_ok();
    let update_json = update_resp.json();
    assert_eq!(update_json["created"], false);
    assert_eq!(update_json["worker_secret_last4"], expected_last4);
    assert!(update_json.get("worker_secret").is_none());

    // Toggle without body flips enabled -> false, then explicit enabled -> true.
    let toggle_off = app.post("/api/mail/domains/acme.test/toggle").await;
    toggle_off.assert_ok().assert_json(json!({
        "domain": "acme.test",
        "enabled": false,
        "worker_secret_last4": expected_last4,
        "cf_credential_last4": "7654",
    }));

    let toggle_on = app
        .post("/api/mail/domains/acme.test/toggle")
        .json(json!({ "enabled": true }))
        .await;
    toggle_on.assert_ok().assert_json(json!({
        "domain": "acme.test",
        "enabled": true,
        "worker_secret_last4": expected_last4,
        "cf_credential_last4": "7654",
    }));

    // Ingest an email, then delete domain and verify both domain & emails + sealed secret removed.
    app.post("/api/mail/ingest")
        .header(SECRET_HEADER, &generated_secret)
        .json(json!({
            "to": "temp@acme.test",
            "raw_rfc5322": sample_rfc5322("temp@acme.test", "112233"),
        }))
        .await
        .assert_created();
    app.assert_database_count("mail_emails", 1).await;

    app.delete("/api/mail/domains/acme.test")
        .await
        .assert_ok()
        .assert_json(json!({
            "deleted": true,
            "domain": "acme.test",
            "deleted_emails": 1,
        }));

    app.assert_database_empty("mail_domains").await;
    app.assert_database_empty("mail_emails").await;
    assert_eq!(store.get("mail.cloudflare.acme.test"), None);

    // Deleting a missing domain returns 404.
    app.delete("/api/mail/domains/acme.test").await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn ingest_verifies_secret_in_constant_time_sanitizes_html_and_enforces_address_not_kept() -> laravel::Result<()> {
    let env = TestEnv::new();
    let store = Arc::new(FakeSecretStore::default());
    let app = env.app(store);

    let created = app
        .post("/api/mail/domains")
        .json(json!({ "domain": "inbox.test" }))
        .await;
    created.assert_created();
    let secret = created.json()["worker_secret"].as_str().unwrap().to_owned();

    // Missing header -> 401.
    app.post("/api/mail/ingest")
        .json(json!({
            "to": "alice@inbox.test",
            "raw_rfc5322": sample_rfc5322("alice@inbox.test", "654321"),
        }))
        .await
        .assert_unauthorized();

    // Wrong secret -> 401.
    app.post("/api/mail/ingest")
        .header(SECRET_HEADER, "qgm_wrongsecretvalue0000000000000000")
        .json(json!({
            "to": "alice@inbox.test",
            "raw_rfc5322": sample_rfc5322("alice@inbox.test", "654321"),
        }))
        .await
        .assert_unauthorized();

    // Unknown domain -> 401.
    app.post("/api/mail/ingest")
        .header(SECRET_HEADER, &secret)
        .json(json!({
            "to": "alice@unknown.test",
            "raw_rfc5322": sample_rfc5322("alice@unknown.test", "654321"),
        }))
        .await
        .assert_unauthorized();

    // Arbitrary address at enabled domain works with NO prior address creation.
    let ingest_resp = app
        .post("/api/mail/ingest")
        .header(SECRET_HEADER, &secret)
        .json(json!({
            "to": "Random.Sig+42@INBOX.TEST",
            "raw_rfc5322": sample_rfc5322("random.sig+42@inbox.test", "654321"),
        }))
        .await;
    ingest_resp.assert_created();

    let ingested = ingest_resp.json();
    assert_eq!(ingested["address"], "random.sig+42@inbox.test");
    assert_eq!(ingested["domain"], "inbox.test");
    assert_eq!(ingested["sender"], "noreply@acme.test");
    assert_eq!(ingested["subject"], "Your verification code");
    assert_eq!(ingested["codes"][0]["code"], "654321");
    assert_eq!(ingested["links"][0]["kind"], "verification");
    assert_eq!(ingested["links"][1]["kind"], "reset");
    assert_eq!(ingested["links"][2]["kind"], "unsubscribe");

    // Stored HTML is C10 sanitized.
    let stored_html = ingested["sanitized_html"].as_str().unwrap();
    assert!(stored_html.contains("<b>654321</b>"));
    assert!(!stored_html.contains("<script"));
    assert!(!stored_html.contains("<img"));
    assert!(!stored_html.contains("<form"));
    assert!(!stored_html.contains("pixel.evil"));

    // Raw message/rfc822 ingest with ?address= also works.
    app.post("/api/mail/ingest?address=second@inbox.test")
        .header(SECRET_HEADER, &secret)
        .header("content-type", "message/rfc822")
        .body(sample_rfc5322("second@inbox.test", "774411"))
        .await
        .assert_created()
        .assert_json_path("codes.0.code", "774411");

    // GET /api/mail/messages for arbitrary address with no mail -> 200 empty list.
    app.get("/api/mail/messages?address=never-seen@inbox.test")
        .await
        .assert_ok()
        .assert_json(json!({
            "address": "never-seen@inbox.test",
            "domain": "inbox.test",
            "emails": [],
        }));

    // GET /api/mail/messages case-insensitive lookup returns stored email.
    let msgs = app.get("/api/mail/messages?address=RANDOM.SIG%2B42@INBOX.TEST").await;
    msgs.assert_ok()
        .assert_json_count_at("emails", 1)
        .assert_json_path("emails.0.codes.0.code", "654321");

    // A message larger than the framework's 2 MB default body limit must
    // reach the handler: the Mail Worker guard rail allows up to 10 MiB raw.
    let big_body = "A".repeat(3 * 1024 * 1024);
    let big_raw = format!(
        "From: sender@acme.test\r\nTo: big@inbox.test\r\nSubject: big message\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{big_body}"
    );
    let big = app
        .post("/api/mail/ingest")
        .header(SECRET_HEADER, &secret)
        .json(json!({
            "to": "big@inbox.test",
            "raw_rfc5322": big_raw,
        }))
        .await;
    big.assert_created();
    assert!(
        big.json()["text_body"].as_str().unwrap().len() >= 3 * 1024 * 1024,
        "the 3 MB message body was stored whole"
    );

    // Invalid or unknown domain address fails properly.
    app.get("/api/mail/messages?address=not-an-address")
        .await
        .assert_unprocessable();
    app.get("/api/mail/messages?address=anyone@unonboarded.test")
        .await
        .assert_not_found();

    // Disable domain -> messages fails 422 and ingest fails 422 (wrong secret still 401).
    app.post("/api/mail/domains/inbox.test/toggle")
        .json(json!({ "enabled": false }))
        .await
        .assert_ok();

    app.get("/api/mail/messages?address=random.sig%2B42@inbox.test")
        .await
        .assert_unprocessable();

    app.post("/api/mail/ingest")
        .header(SECRET_HEADER, &secret)
        .json(json!({
            "to": "alice@inbox.test",
            "raw_rfc5322": sample_rfc5322("alice@inbox.test", "111222"),
        }))
        .await
        .assert_unprocessable();

    app.post("/api/mail/ingest")
        .header(SECRET_HEADER, "qgm_wrongsecretvalue0000000000000000")
        .json(json!({
            "to": "alice@inbox.test",
            "raw_rfc5322": sample_rfc5322("alice@inbox.test", "111222"),
        }))
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn extract_route_extracts_without_storing_and_worker_script_embeds_no_secrets() -> laravel::Result<()> {
    let env = TestEnv::new();
    let store = Arc::new(FakeSecretStore::default());
    let app = env.app(store);

    let custom_secret = "qgm_CUSTOM_WORKER_SECRET_CANARY_1234";
    let cf_secret = "CF_API_KEY_CANARY_NEVER_EXPOSE_5678";

    app.post("/api/mail/domains")
        .json(json!({
            "domain": "worker.test",
            "worker_secret": custom_secret,
            "cf_credential": cf_secret,
        }))
        .await
        .assert_created()
        .assert_json_missing_path("worker_secret");

    // POST /api/mail/extract with { text, html } stores nothing.
    let extract_resp = app
        .post("/api/mail/extract")
        .json(json!({
            "text": "Your security code is 842910. Visit https://app.test/confirm?id=1",
            "html": "<div onclick=\"evil()\"><script>bad()</script><img src=\"https://x.test/p.png\"><p>Code: <b>842910</b></p></div>",
        }))
        .await;
    extract_resp.assert_ok();
    let extracted = extract_resp.json();
    assert_eq!(extracted["codes"][0]["code"], "842910");
    assert_eq!(extracted["links"][0]["kind"], "verification");
    let clean_html = extracted["sanitized_html"].as_str().unwrap();
    assert!(!clean_html.contains("<script"));
    assert!(!clean_html.contains("<img"));
    assert!(!clean_html.contains("onclick"));
    app.assert_database_empty("mail_emails").await;

    // POST /api/mail/extract with { raw } RFC 5322 email.
    app.post("/api/mail/extract")
        .json(json!({
            "raw": sample_rfc5322("x@worker.test", "314159"),
        }))
        .await
        .assert_ok()
        .assert_json_path("codes.0.code", "314159");
    app.assert_database_empty("mail_emails").await;

    // Empty extract fails 422.
    app.post("/api/mail/extract")
        .json(json!({}))
        .await
        .assert_unprocessable();

    // GET /api/mail/worker-script?domain=worker.test returns JS with zero secrets.
    let script_resp = app.get("/api/mail/worker-script?domain=worker.test").await;
    script_resp.assert_ok();
    assert_eq!(
        script_resp.header("content-type"),
        Some("application/javascript; charset=utf-8")
    );
    let script_text = script_resp.text();
    assert!(script_text.contains("export default"));
    assert!(script_text.contains("const EXPECTED_DOMAIN = \"worker.test\";"));
    assert!(script_text.contains(SECRET_HEADER));
    assert!(
        !script_text.contains("providedSecret") && !script_text.contains("message.headers.get"),
        "an inbound email never carries the worker secret; only Qgateway checks it on ingest"
    );
    assert!(script_text.contains(&MAX_MESSAGE_BYTES.to_string()));
    assert!(!script_text.contains(custom_secret));
    assert!(!script_text.contains("CANARY"));
    assert!(!script_text.contains(cf_secret));
    assert!(!script_text.contains("5678"));

    // Reject unsafe ingest_url (embedded credentials or non-http scheme).
    app.get("/api/mail/worker-script?domain=worker.test&ingest_url=https://user:pass@evil.test/ingest")
        .await
        .assert_unprocessable();
    app.get("/api/mail/worker-script?domain=worker.test&ingest_url=javascript:alert(1)")
        .await
        .assert_unprocessable();

    // Unknown domain returns 404.
    app.get("/api/mail/worker-script?domain=missing.test")
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn canary_secrets_never_appear_in_sqlite_file_or_any_response() -> laravel::Result<()> {
    let env = TestEnv::new();
    let store = Arc::new(FakeSecretStore::default());
    let app = env.app_without_refresh(Arc::clone(&store));

    // Run real package migrations against the temporary SQLite file so writes commit to disk.
    app.command("migrate").await.assert_successful();

    let worker_canary = "qgm_CANARY_WORKER_9988776655443322";
    let cf_canary = "CANARY_CF_CREDENTIAL_ZZXCVBNM123456";

    let create = app
        .post("/api/mail/domains")
        .json(json!({
            "domain": "canary.test",
            "worker_secret": worker_canary,
            "cf_credential": cf_canary,
        }))
        .await;
    create.assert_created();
    assert!(!create.text().contains(worker_canary));
    assert!(!create.text().contains(cf_canary));

    let list = app.get("/api/mail/domains").await;
    list.assert_ok();
    assert!(!list.text().contains(worker_canary));
    assert!(!list.text().contains(cf_canary));

    let script = app.get("/api/mail/worker-script?domain=canary.test").await;
    script.assert_ok();
    assert!(!script.text().contains(worker_canary));
    assert!(!script.text().contains(cf_canary));

    let msgs = app.get("/api/mail/messages?address=probe@canary.test").await;
    msgs.assert_ok();
    assert!(!msgs.text().contains(worker_canary));
    assert!(!msgs.text().contains(cf_canary));

    // Verify the row is physically committed in SQLite (checking the WAL-mode DB
    // plus any sidecar WAL, and a `VACUUM INTO` Backup), and neither canary
    // appears anywhere in the raw database bytes or Backup.
    let mut combined_db = std::fs::read(&env.db_path).expect("read committed sqlite file");
    let wal_path = env.db_path.with_extension("sqlite-wal");
    if let Ok(wal_bytes) = std::fs::read(&wal_path) {
        combined_db.extend_from_slice(&wal_bytes);
    }
    let db_haystack = String::from_utf8_lossy(&combined_db);
    assert!(
        db_haystack.contains("mail_domains"),
        "expected mail_domains table to exist in sqlite file"
    );
    assert!(!db_haystack.contains(worker_canary));
    assert!(!db_haystack.contains(cf_canary));

    // A Backup is SQLite's own `VACUUM INTO`, as `qgateway backup` makes it.
    let backup_path = env._dir.path().join("backup.sqlite");
    let backup_sql = format!("VACUUM INTO '{}'", backup_path.display());
    let backup = app
        .scope(async || {
            let manager = laravel::resolve::<laravel::db::DatabaseManager>().await?;
            let connection = manager.connect(setup_connection(&env.db_path))?;
            connection
                .query(laravel::db::AssertSqlSafe(backup_sql.clone()))
                .statement()
                .await?;
            Ok::<(), laravel::Error>(())
        })
        .await;
    backup.expect("VACUUM INTO backup");

    let backup_bytes = std::fs::read(&backup_path).expect("read backup sqlite file");
    let backup_haystack = String::from_utf8_lossy(&backup_bytes);
    assert!(
        backup_haystack.contains("canary.test"),
        "expected committed row `canary.test` to be present in Backup"
    );
    assert!(backup_haystack.contains("3322"));
    assert!(!backup_haystack.contains(worker_canary));
    assert!(!backup_haystack.contains(cf_canary));

    // And the fake vault holds ONLY the sealed Cloudflare credential, never the worker secret.
    let vaulted = store.raw_values();
    assert_eq!(vaulted, vec![cf_canary.to_owned()]);
    assert!(!vaulted.iter().any(|v| v.contains(worker_canary)));

    Ok(())
}

fn setup_connection(database: &std::path::Path) -> laravel::config::database::ConnectionConfig {
    use laravel::config::database::{ConnectionConfig, SqliteJournalMode, SqliteOptions, SqliteSynchronous};
    ConnectionConfig::sqlite(
        SqliteOptions::new()
            .filename(database)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal),
    )
}
