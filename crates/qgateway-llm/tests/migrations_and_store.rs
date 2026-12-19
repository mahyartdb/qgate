//! Standalone SQLite migration, CRUD, and retention pruning tests using
//! `tempfile::TempDir` + `DatabaseManager` (never importing `app`).

use std::fmt;
use std::sync::Arc;

use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::console::Console;
use laravel::db::DatabaseManager;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel::{Application, console::clap};
use qgateway_llm::{LlmServiceProvider, MemorySecretStore, SealedSecret, SeamError, SecretStore, prune_traffic, store};
use tempfile::TempDir;

struct TestOwnerStore(MemorySecretStore);

impl fmt::Debug for TestOwnerStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestOwnerStore").finish_non_exhaustive()
    }
}

impl SecretStore for TestOwnerStore {
    fn seal(&self, plaintext: &str) -> Result<SealedSecret, SeamError> {
        self.0.seal(plaintext)
    }

    fn open(&self, sealed: &SealedSecret) -> Result<String, SeamError> {
        self.0.open(sealed)
    }

    fn is_owner_session(&self, _session_authenticated: bool) -> bool {
        self.0.is_available()
    }
}

fn build_test_app(dir: &TempDir, db_file: &str, secret_store: Arc<TestOwnerStore>) -> Application {
    let db_path = dir.path().join(db_file);
    let options = SqliteOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .foreign_keys(true);

    #[derive(clap::Parser)]
    #[command(name = "test:prune")]
    struct PruneCmd;

    #[laravel::console::command]
    impl PruneCmd {
        async fn handle(self, console: &mut Console) -> laravel::Result<()> {
            let removed = prune_traffic(30).await?;
            console.line(removed.to_string());
            Ok(())
        }
    }

    Application::configure()
        .for_testing(dir.path())
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_DEBUG", "true"),
            ("SESSION_DRIVER", "memory"),
            ("CACHE_STORE", "memory"),
            ("QUEUE_CONNECTION", "sync"),
            ("OTEL_SDK_DISABLED", "true"),
        ])
        .with_config(move |config, _| {
            config.app.key = Some("base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_owned());
            let mut database = Database {
                default: "sqlite".to_owned(),
                ..Database::default()
            };
            database.add_connection("sqlite", ConnectionConfig::sqlite(options.clone()));
            config.set(database);
        })
        .with_providers(|providers| {
            providers.add(LlmServiceProvider);
        })
        .with_commands(|commands, _| {
            commands.add::<PruneCmd>();
        })
        .with_services(move |services| {
            services.instance_as(secret_store.clone() as Arc<dyn qgateway_llm::SecretStore>);
        })
        .create()
}

#[tokio::test]
async fn migrations_create_all_four_tables_and_run_idempotently() {
    let dir = TempDir::new().unwrap();
    let app = build_test_app(
        &dir,
        "migrations.sqlite",
        Arc::new(TestOwnerStore(MemorySecretStore::new())),
    );

    app.command("migrate").await.assert_successful();
    // Second run is a clean idempotent no-op.
    app.command("migrate").await.assert_successful();

    let tables: Vec<String> = app
        .scope(async || {
            laravel::db::query!(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'llm_%' ORDER BY name"
            )
            .select()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.try_get("name").unwrap())
            .collect()
        })
        .await;

    assert_eq!(
        tables,
        vec![
            "llm_endpoints",
            "llm_failovers",
            "llm_keys",
            "llm_models",
            "llm_requests"
        ]
    );

    // Verify shape CHECK constraint on llm_endpoints rejects unknown shapes.
    let bad = app
        .scope(async || {
            let now = laravel::now();
            laravel::db::query!(
                "INSERT INTO llm_endpoints (name, base_url, shape, owner_owned, enabled, created_at, updated_at) \
                 VALUES ('bad', 'https://example.com', 'unknown_shape', true, true, {now}, {now})"
            )
            .statement()
            .await
        })
        .await;
    assert!(bad.is_err(), "shape column must reject values outside openai|anthropic");

    // Verify direct DatabaseManager opens and queries the temp SQLite file cleanly.
    let db_file = dir.path().join("direct.sqlite");
    let opts = SqliteOptions::new()
        .filename(&db_file)
        .create_if_missing(true)
        .foreign_keys(true);
    let mut cfg = Database {
        default: "sqlite".to_owned(),
        ..Database::default()
    };
    cfg.add_connection("sqlite", ConnectionConfig::sqlite(opts));
    let manager = DatabaseManager::new(&cfg, dir.path());
    let conn = manager.connection("sqlite").unwrap();
    assert_eq!(conn.driver_name(), "SQLite");
    conn.query("SELECT 1").select_one().await.unwrap();
    assert!(db_file.exists());
}

#[tokio::test]
async fn store_round_trip_and_traffic_retention_pruning() {
    let dir = TempDir::new().unwrap();
    let secret_store = TestOwnerStore(MemorySecretStore::new());
    let app = build_test_app(&dir, "store.sqlite", Arc::new(TestOwnerStore(MemorySecretStore::new())));
    app.command("migrate").await.assert_successful();

    let sealed = secret_store.seal("sk-super-secret-9999").unwrap();
    assert_eq!(sealed.last4, "9999");
    assert_eq!(secret_store.open(&sealed).unwrap(), "sk-super-secret-9999");

    let create_ep = app
        .post("/api/llm/endpoints")
        .json(serde_json::json!({
            "name": "openai",
            "base_url": "https://api.openai.com/v1",
            "shape": "openai",
            "credential": "sk-canary-endpoint-cred-1234",
            "models": [
                { "model_id": "gpt-5", "levels": ["low", "medium", "high"] }
            ]
        }))
        .await;
    create_ep.assert_created();
    let ep_json = create_ep.json();
    assert_eq!(ep_json["data"]["credential_last4"], "1234");
    assert!(!ep_json.to_string().contains("sk-canary-endpoint-cred-1234"));

    let list_ep = app.get("/api/llm/endpoints").await.assert_ok().json();
    assert_eq!(list_ep["data"].as_array().unwrap().len(), 1);
    assert_eq!(list_ep["data"][0]["name"], "openai");
    assert_eq!(list_ep["data"][0]["shape"], "openai");

    // Insert traffic rows: one 40 days old, one fresh.
    app.scope(async || {
        let old_ts = laravel::now()
            .timestamp()
            .checked_sub(laravel::time::ToSpan::hours(40 * 24))
            .unwrap();
        let fresh_ts = laravel::now().timestamp();

        laravel::db::query!(
            "INSERT INTO llm_requests (key_prefix, model, endpoint, status_code, outcome, input_tokens, output_tokens, duration_ms, created_at) \
             VALUES ('qgk_old1', 'openai/gpt-5', 'openai', 200, 'ok', 10, 5, 120, {old_ts})"
        )
        .statement()
        .await
        .unwrap();

        laravel::db::query!(
            "INSERT INTO llm_requests (key_prefix, model, endpoint, status_code, outcome, input_tokens, output_tokens, duration_ms, created_at) \
             VALUES ('qgk_new1', 'openai/gpt-5', 'openai', 200, 'ok', 20, 15, 95, {fresh_ts})"
        )
        .statement()
        .await
        .unwrap();
    })
    .await;

    let traffic_resp = app.get("/api/llm/requests?limit=10").await.assert_ok().json();
    assert_eq!(traffic_resp["data"].as_array().unwrap().len(), 2);

    // Run `prune_traffic(30)` inside application context via the test command.
    app.command("test:prune")
        .await
        .assert_successful()
        .assert_output_contains("1");

    let after_resp = app.get("/api/llm/requests?limit=10").await.assert_ok().json();
    assert_eq!(after_resp["data"].as_array().unwrap().len(), 1);
    assert_eq!(after_resp["data"][0]["key_prefix"], "qgk_new1");

    // Verify deleting the Endpoint removes it cleanly.
    app.delete("/api/llm/endpoints/openai").await.assert_ok();
    let after_del = app.get("/api/llm/endpoints").await.assert_ok().json();
    assert!(after_del["data"].as_array().unwrap().is_empty());

    let _ = (
        app.resolve::<DatabaseManager>(),
        store::list_requests,
        laravel::time::Timestamp::UNIX_EPOCH,
    );
}
