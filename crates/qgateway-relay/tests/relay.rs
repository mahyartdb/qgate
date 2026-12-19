//! Package tests for `qgateway-relay` against a real temporary SQLite file
//! (`tempfile::TempDir`) and a standalone `laravel::Application` registering
//! ONLY `RelayServiceProvider` (never importing the application crate).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::crypt::{Cipher, Encrypter};
use laravel::db::DatabaseManager;
use laravel::testing::{InteractsWithDatabase, MakesConsoleRequests, MakesHttpRequests};
use qgateway_relay::seam::BoxFuture;
use qgateway_relay::{DeployError, DeployOutcome, DeployTransport, Platform, RelayServiceProvider, SecretStore};
use serde_json::json;
use tempfile::TempDir;

struct RecordingSecretStore {
    sealed: Mutex<HashMap<String, String>>,
}

impl RecordingSecretStore {
    fn new() -> Self {
        Self {
            sealed: Mutex::new(HashMap::new()),
        }
    }
}

impl SecretStore for RecordingSecretStore {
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

#[derive(Default)]
struct RecordingDeployTransport {
    calls: Mutex<Vec<(Platform, String, String)>>,
    removed: Mutex<Vec<(Platform, String, Option<String>)>>,
    fail_with: Mutex<Option<String>>,
}

impl RecordingDeployTransport {
    fn new() -> Self {
        Self::default()
    }
}

impl DeployTransport for RecordingDeployTransport {
    fn deploy<'a>(
        &'a self,
        platform: Platform,
        name: &'a str,
        _script: &'a str,
        relay_secret: &'a str,
        _platform_credential: &'a str,
    ) -> BoxFuture<'a, Result<DeployOutcome, DeployError>> {
        Box::pin(async move {
            if let Some(msg) = self.fail_with.lock().unwrap().clone() {
                return Err(DeployError::new(msg));
            }
            self.calls
                .lock()
                .unwrap()
                .push((platform, name.to_owned(), relay_secret.to_owned()));
            Ok(DeployOutcome {
                endpoint_url: format!("https://{}.relay.example.workers.dev", name),
                platform_resource_id: (platform == Platform::Vercel).then(|| format!("dpl_{name}")),
            })
        })
    }

    fn remove<'a>(
        &'a self,
        platform: Platform,
        name: &'a str,
        platform_resource_id: Option<&'a str>,
        _platform_credential: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), DeployError>> {
        Box::pin(async move {
            self.removed
                .lock()
                .unwrap()
                .push((platform, name.to_owned(), platform_resource_id.map(ToOwned::to_owned)));
            Ok(())
        })
    }
}

fn build_test_app() -> (
    TempDir,
    std::path::PathBuf,
    Application,
    Arc<RecordingSecretStore>,
    Arc<RecordingDeployTransport>,
) {
    let dir = TempDir::new().expect("create tempdir");
    let db_path = dir.path().join("relay_test.sqlite");
    let db_url = format!("sqlite:{}?mode=rwc", db_path.display());

    let store = Arc::new(RecordingSecretStore::new());
    let transport = Arc::new(RecordingDeployTransport::new());
    let store_for_app = Arc::clone(&store);
    let transport_for_app = Arc::clone(&transport);

    let app_key = Encrypter::generate_key(Cipher::Aes256Gcm);
    let app = Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            ("APP_KEY", app_key.as_str()),
            ("SESSION_DRIVER", "cookie"),
        ]))
        .with_config(move |config, _| {
            config.database.default = "sqlite".into();
            config
                .database
                .connections
                .insert("sqlite".into(), ConnectionConfig::new(db_url.clone()));
        })
        .with_providers(|providers| {
            providers.add(RelayServiceProvider);
        })
        .with_services(move |services| {
            services.instance(qgateway_relay::RelayService::new(
                Arc::clone(&store_for_app) as Arc<dyn SecretStore>,
                Arc::clone(&transport_for_app) as Arc<dyn DeployTransport>,
            ));
        })
        .create();

    (dir, db_path, app, store, transport)
}

async fn run_package_migrations(app: &Application) {
    app.boot().await.expect("boot standalone test app");
    app.command("migrate").await.assert_successful();
    app.assert_database_count("relays", 0).await;
}

#[tokio::test]
async fn migration_creates_relays_table_and_is_idempotent() {
    let (_dir, _db_path, app, _store, _transport) = build_test_app();
    app.boot().await.expect("boot standalone test app");
    app.command("migrate")
        .await
        .assert_successful()
        .assert_error_output_contains("relay_2026_12_15_040000_create_relays_table");

    let manager = app.resolve::<DatabaseManager>().await;
    let conn = manager.default_connection().unwrap();
    let rows = conn
        .query("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'relays'")
        .select()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);

    let second_raw = app.command("migrate").await;
    second_raw.assert_successful();
    assert!(
        !second_raw
            .error_output()
            .contains("relay_2026_12_15_040000_create_relays_table"),
        "re-running migrate must not re-run already-applied migration"
    );
    assert!(
        !second_raw
            .error_output()
            .contains("relay_2026_12_19_050000_add_platform_resource_id_to_relays_table"),
        "re-running migrate must not re-run the already-applied column migration"
    );

    // The forward migration added a nullable column for the platform's own
    // id, and it stays NULL for a Cloudflare Worker, which is removed by name.
    let columns = app
        .scope(async || {
            laravel::db::query!("SELECT name, \"notnull\", type FROM pragma_table_info('relays') ORDER BY cid")
                .select()
                .await
                .unwrap()
        })
        .await;
    let resource_id = columns
        .iter()
        .find(|row| {
            row.try_get::<String>("name")
                .is_ok_and(|name| name == "platform_resource_id")
        })
        .expect("platform_resource_id column exists after migrate");
    assert_eq!(
        resource_id.try_get::<i64>("notnull").unwrap(),
        0,
        "the column is nullable"
    );
    assert_eq!(resource_id.try_get::<String>("type").unwrap(), "TEXT");
}

#[tokio::test]
async fn deploy_rejects_invalid_name_platform_missing_credential_and_duplicate() {
    let (_dir, _db_path, app, _store, _transport) = build_test_app();
    run_package_migrations(&app).await;

    // Bad Relay names.
    for bad_name in ["", "UpperCase", "-leading", "_leading", "has/slash", "deploy", "init"] {
        app.post("/api/relay/deploy")
            .json(json!({
                "name": bad_name,
                "platform": "cloudflare",
                "allowlist": ["api.example.com"],
                "platform_credential": "cred_1234",
                "acknowledge_terms": true
            }))
            .await
            .assert_status(422);
    }

    // Unknown platform.
    app.post("/api/relay/deploy")
        .json(json!({
            "name": "valid-name",
            "platform": "aws",
            "allowlist": ["api.example.com"],
            "platform_credential": "cred_1234",
            "acknowledge_terms": true
        }))
        .await
        .assert_status(422);

    // Missing credential.
    app.post("/api/relay/deploy")
        .json(json!({
            "name": "valid-name",
            "platform": "cloudflare",
            "allowlist": ["api.example.com"],
            "platform_credential": "   ",
            "acknowledge_terms": true
        }))
        .await
        .assert_status(422);

    // Duplicate Relay name returns 409.
    app.post("/api/relay/deploy")
        .json(json!({
            "name": "dup-relay",
            "platform": "cloudflare",
            "allowlist": ["api.example.com"],
            "platform_credential": "cred_1234",
            "acknowledge_terms": true
        }))
        .await
        .assert_ok();

    app.post("/api/relay/deploy")
        .json(json!({
            "name": "dup-relay",
            "platform": "vercel",
            "allowlist": ["api.example.com"],
            "platform_credential": "cred_5678",
            "acknowledge_terms": true
        }))
        .await
        .assert_status(409);

    // Missing Relay returns 404 on script, allowlist update, and delete.
    app.get("/api/relay/missing/script").await.assert_status(404);
    app.post("/api/relay/missing/allowlist")
        .json(json!({ "allowlist": ["api.example.com"] }))
        .await
        .assert_status(404);
    app.delete("/api/relay/missing").await.assert_status(404);
}

#[tokio::test]
async fn terms_endpoint_returns_warnings_and_rejects_unknown_platform() {
    let (_dir, _db_path, app, _store, _transport) = build_test_app();
    run_package_migrations(&app).await;

    for (platform, expect_forbid) in [("cloudflare", true), ("vercel", true), ("netlify", false)] {
        let res = app.get(format!("/api/relay/terms?platform={platform}")).await;
        res.assert_ok();
        let body = res.json();
        assert_eq!(body["platform"], platform);
        assert_eq!(body["forbids_proxying"], expect_forbid);
        let notice = body["notice"].as_str().unwrap();
        assert!(notice.contains("Owner"));
    }

    app.get("/api/relay/terms?platform=unknown").await.assert_status(422);
    app.get("/api/relay/terms").await.assert_status(422);
}

#[tokio::test]
async fn terms_gate_blocks_deploy_without_acknowledge_and_succeeds_with_it() {
    let (_dir, _db_path, app, store, transport) = build_test_app();
    run_package_migrations(&app).await;

    // Without acknowledge_terms: 422 with terms warning, nothing deployed or sealed.
    let refused = app
        .post("/api/relay/deploy")
        .json(json!({
            "name": "edge-one",
            "platform": "cloudflare",
            "allowlist": ["api.example.com"],
            "platform_credential": "cf_live_canary_credential_9876",
            "acknowledge_terms": false
        }))
        .await;
    refused.assert_status(422);
    let refused_body = refused.json();
    assert_eq!(refused_body["acknowledge_terms_required"], true);
    assert_eq!(refused_body["terms"]["platform"], "cloudflare");
    assert_eq!(refused_body["terms"]["forbids_proxying"], true);
    assert!(transport.calls.lock().unwrap().is_empty());
    assert!(store.sealed.lock().unwrap().is_empty());

    // With acknowledge_terms == true: 200 returning Relay secret ONCE.
    let deployed = app
        .post("/api/relay/deploy")
        .json(json!({
            "name": "edge-one",
            "platform": "cloudflare",
            "allowlist": ["API.Example.COM", "models.example.org"],
            "platform_credential": "cf_live_canary_credential_9876",
            "acknowledge_terms": true
        }))
        .await;
    deployed.assert_ok();
    let body = deployed.json();
    assert_eq!(body["name"], "edge-one");
    assert_eq!(body["platform"], "cloudflare");
    assert_eq!(body["endpoint_url"], "https://edge-one.relay.example.workers.dev");
    assert_eq!(body["allowlist"], json!(["api.example.com", "models.example.org"]));

    let relay_secret = body["relay_secret"].as_str().unwrap().to_owned();
    assert!(relay_secret.starts_with("qgr_"));
    assert_eq!(relay_secret.len(), 36);
    let last4 = &relay_secret[relay_secret.len() - 4..];
    assert_eq!(body["secret_last4"], last4);
    assert_eq!(body["platform_credential_last4"], "9876");

    // Transport received the script and Relay secret once.
    {
        let calls = transport.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, Platform::Cloudflare);
        assert_eq!(calls[0].1, "edge-one");
        assert_eq!(calls[0].2, relay_secret);
    }

    // GET /api/relay shows ONLY last4 — NEVER the raw secret or credential.
    let list_res = app.get("/api/relay").await;
    list_res.assert_ok();
    let list_text = list_res.text();
    assert!(
        !list_text.contains(&relay_secret),
        "raw secret leaked in GET /api/relay"
    );
    assert!(
        !list_text.contains("cf_live_canary_credential_9876"),
        "raw credential leaked in GET /api/relay"
    );
    let list_json = list_res.json();
    assert_eq!(list_json["relays"].as_array().unwrap().len(), 1);
    assert_eq!(list_json["relays"][0]["name"], "edge-one");
    assert_eq!(list_json["relays"][0]["secret_last4"], last4);
    assert_eq!(list_json["relays"][0]["platform_credential_last4"], "9876");
    assert!(list_json["relays"][0].get("relay_secret").is_none());
    assert!(list_json["relays"][0].get("secret_hash").is_none());
    assert!(list_json["relays"][0].get("platform_credential").is_none());
}

#[tokio::test]
async fn allowlist_validation_and_update_flow() {
    let (_dir, _db_path, app, _store, _transport) = build_test_app();
    run_package_migrations(&app).await;

    // Reject invalid Allowlist entries at deploy time.
    for bad_host in [
        "*.example.com",
        "https://api.example.com",
        "api.example.com/path",
        "api.example.com:443",
        "user@api.example.com",
        "127.0.0.1",
        "localhost",
        "box.local",
        "svc.internal",
        "metadata.google.internal",
    ] {
        app.post("/api/relay/deploy")
            .json(json!({
                "name": "bad-allow",
                "platform": "cloudflare",
                "allowlist": [bad_host],
                "platform_credential": "cred_1234",
                "acknowledge_terms": true
            }))
            .await
            .assert_status(422);
    }

    // Empty allowlist refused.
    app.post("/api/relay/deploy")
        .json(json!({
            "name": "empty-allow",
            "platform": "vercel",
            "allowlist": [],
            "platform_credential": "cred_1234",
            "acknowledge_terms": true
        }))
        .await
        .assert_status(422);

    // Deploy valid Relay, then update Allowlist and verify script updates.
    app.post("/api/relay/deploy")
        .json(json!({
            "name": "my-vercel",
            "platform": "vercel",
            "allowlist": ["api.one.example"],
            "platform_credential": "vercel_tok_4321",
            "acknowledge_terms": true
        }))
        .await
        .assert_ok();

    // Reject invalid update.
    app.post("/api/relay/my-vercel/allowlist")
        .json(json!({ "allowlist": ["*.evil.example"] }))
        .await
        .assert_status(422);

    // Apply valid update.
    let updated = app
        .post("/api/relay/my-vercel/allowlist")
        .json(json!({ "allowlist": ["API.Two.EXAMPLE", "three.example.org"] }))
        .await;
    updated.assert_ok();
    let updated_json = updated.json();
    assert_eq!(
        updated_json["allowlist"],
        json!(["api.two.example", "three.example.org"])
    );

    // Script reflects updated Allowlist.
    let script_res = app.get("/api/relay/my-vercel/script").await;
    script_res.assert_ok();
    let script = script_res.json()["script"].as_str().unwrap().to_owned();
    assert!(script.contains("api.two.example,three.example.org"));
    assert!(!script.contains("api.one.example"));
}

#[tokio::test]
async fn templates_enforce_cfrelay_rules_for_all_three_platforms() {
    let (_dir, _db_path, app, _store, _transport) = build_test_app();
    run_package_migrations(&app).await;

    let canary_secret_marker = "qgr_never_appears_in_script";
    for (name, platform, expected_signature) in [
        ("cf-relay", "cloudflare", "export default {"),
        ("vc-relay", "vercel", "export const config = { runtime: 'edge' };"),
        ("nl-relay", "netlify", "export default async (request, context) =>"),
    ] {
        let deploy_res = app
            .post("/api/relay/deploy")
            .json(json!({
                "name": name,
                "platform": platform,
                "allowlist": ["target.example.com"],
                "platform_credential": "platform_secret_token_5555",
                "acknowledge_terms": true
            }))
            .await;
        deploy_res.assert_ok();
        let secret = deploy_res.json()["relay_secret"].as_str().unwrap().to_owned();

        let script_res = app.get(format!("/api/relay/{name}/script")).await;
        script_res.assert_ok();
        let script_json = script_res.json();
        assert_eq!(script_json["name"], name);
        assert_eq!(script_json["platform"], platform);
        let script = script_json["script"].as_str().unwrap();

        assert!(script.contains(expected_signature), "{platform}: wrong entrypoint");
        assert!(
            script.contains("redirect: 'manual'"),
            "{platform}: missing redirect manual"
        );
        assert!(
            script.contains("constantTimeEqual"),
            "{platform}: missing constant-time check"
        );
        assert!(script.contains("401"), "{platform}: missing 401");
        assert!(script.contains("403"), "{platform}: missing 403");
        assert!(
            script.contains("x-relay-secret"),
            "{platform}: must strip X-Relay-Secret"
        );
        assert!(
            script.contains("x-relay-target"),
            "{platform}: must strip X-Relay-Target"
        );
        assert!(script.contains("host"), "{platform}: must strip Host");
        assert!(
            script.contains("transfer-encoding"),
            "{platform}: must strip hop-by-hop"
        );
        assert!(script.contains("env.RELAY_SECRET") || script.contains("env && env.RELAY_SECRET"));
        assert!(script.contains("target.example.com"));
        assert!(!script.contains(&secret), "{platform}: raw secret leaked into script");
        assert!(!script.contains(canary_secret_marker));
        assert!(!script.contains("platform_secret_token_5555"));
    }
}

#[tokio::test]
async fn canary_secrets_never_touch_sqlite_bytes_script_or_list_responses() {
    let (_dir, db_path, app, _store, transport) = build_test_app();
    run_package_migrations(&app).await;

    let canary_cred = "CANARY_CREDENTIAL_CF_9f8e7d6c5b4a";
    let deploy_res = app
        .post("/api/relay/deploy")
        .json(json!({
            "name": "canary-relay",
            "platform": "netlify",
            "allowlist":["allowed.example.com"],
            "platform_credential": canary_cred,
            "acknowledge_terms": true
        }))
        .await;
    deploy_res.assert_ok();
    let deploy_json = deploy_res.json();
    let canary_secret = deploy_json["relay_secret"].as_str().unwrap().to_owned();
    let secret_last4 = deploy_json["secret_last4"].as_str().unwrap().to_owned();
    assert_eq!(secret_last4, &canary_secret[canary_secret.len() - 4..]);
    assert_eq!(deploy_json["platform_credential_last4"], "5b4a");

    // Flush/checkpoint SQLite by reading raw DB bytes from disk.
    let script_text = app.get("/api/relay/canary-relay/script").await.text();
    let list_text = app.get("/api/relay").await.text();

    assert!(!script_text.contains(&canary_secret), "secret leaked in script");
    assert!(!script_text.contains(canary_cred), "credential leaked in script");
    assert!(!list_text.contains(&canary_secret), "secret leaked in list response");
    assert!(!list_text.contains(canary_cred), "credential leaked in list response");

    // Drop the app/connections? Read raw bytes directly from the SQLite file on disk.
    let raw_db = std::fs::read(&db_path).expect("read sqlite file bytes");
    let db_lossy = String::from_utf8_lossy(&raw_db);
    assert!(
        !db_lossy.contains(&canary_secret),
        "canary Relay secret found in raw SQLite database file"
    );
    assert!(
        !db_lossy.contains(canary_cred),
        "canary platform Credential found in raw SQLite database file"
    );

    // Delete removes from transport, store, and DB.
    app.delete("/api/relay/canary-relay").await.assert_no_content();
    assert_eq!(transport.removed.lock().unwrap().len(), 1);
    assert_eq!(
        app.get("/api/relay").await.json()["relays"].as_array().unwrap().len(),
        0
    );
}

/// A deploy over the seam round-trips the platform's resource id: the
/// transport returns one for Vercel, the row stores it, the list shows it,
/// and `remove` hands the stored id back to the transport.
#[tokio::test]
async fn vercel_deploy_stores_its_resource_id_and_remove_passes_it_back() {
    let (_dir, _db_path, app, store, transport) = build_test_app();
    run_package_migrations(&app).await;

    let deployed = app
        .post("/api/relay/deploy")
        .json(json!({
            "name": "vercel-edge",
            "platform": "vercel",
            "allowlist": ["api.example.com"],
            "platform_credential": "vercel_tok_8642",
            "acknowledge_terms": true
        }))
        .await;
    deployed.assert_ok();

    // The list carries the platform's id, and never the Credential.
    let list = app.get("/api/relay").await;
    list.assert_ok();
    let list_json = list.json();
    assert_eq!(list_json["relays"][0]["platform_resource_id"], "dpl_vercel-edge");
    assert!(!list.text().contains("vercel_tok_8642"));

    // The id is in SQLite as plain data: it names a resource, it is not a secret.
    let stored: Option<String> = app
        .scope(async || {
            laravel::db::query!("SELECT platform_resource_id FROM relays WHERE name = 'vercel-edge'")
                .select_one()
                .await
                .unwrap()
                .unwrap()
                .try_get("platform_resource_id")
                .unwrap()
        })
        .await;
    assert_eq!(stored.as_deref(), Some("dpl_vercel-edge"));

    // `remove` receives the stored id from the row, and the Credential from the store.
    app.delete("/api/relay/vercel-edge").await.assert_no_content();
    let removed = transport.removed.lock().unwrap();
    assert_eq!(
        removed.as_slice(),
        [(
            Platform::Vercel,
            "vercel-edge".to_owned(),
            Some("dpl_vercel-edge".to_owned())
        )]
    );
    assert!(
        store.sealed.lock().unwrap().is_empty(),
        "sealed secrets are forgotten after remove"
    );
}

/// A Cloudflare Worker is removed by name, so its row keeps no resource id,
/// and `remove` passes `None` rather than inventing one.
#[tokio::test]
async fn cloudflare_deploy_stores_no_resource_id_and_remove_passes_none() {
    let (_dir, _db_path, app, _store, transport) = build_test_app();
    run_package_migrations(&app).await;

    app.post("/api/relay/deploy")
        .json(json!({
            "name": "cf-edge",
            "platform": "cloudflare",
            "allowlist": ["api.example.com"],
            "platform_credential": "cf_tok_2468",
            "acknowledge_terms": true
        }))
        .await
        .assert_ok();

    let list_json = app.get("/api/relay").await.json();
    assert!(list_json["relays"][0]["platform_resource_id"].is_null());

    app.delete("/api/relay/cf-edge").await.assert_no_content();
    assert_eq!(
        transport.removed.lock().unwrap().as_slice(),
        [(Platform::Cloudflare, "cf-edge".to_owned(), None)]
    );
}

#[tokio::test]
async fn deploy_failure_cleans_up_sealed_secrets_and_writes_no_row() {
    let (_dir, db_path, app, store, transport) = build_test_app();
    run_package_migrations(&app).await;

    *transport.fail_with.lock().unwrap() = Some("upstream platform returned 503".to_owned());

    let canary_cred = "CANARY_ROLLBACK_CRED_1122";
    let res = app
        .post("/api/relay/deploy")
        .json(json!({
            "name": "failing-relay",
            "platform": "cloudflare",
            "allowlist": ["api.example.com"],
            "platform_credential": canary_cred,
            "acknowledge_terms": true
        }))
        .await;
    res.assert_status(502);

    assert!(
        store.sealed.lock().unwrap().is_empty(),
        "sealed secrets must be forgotten on deploy failure"
    );
    assert_eq!(
        app.get("/api/relay").await.json()["relays"].as_array().unwrap().len(),
        0
    );
    let raw_db = std::fs::read(&db_path).expect("read sqlite file");
    assert!(!String::from_utf8_lossy(&raw_db).contains(canary_cred));
}
