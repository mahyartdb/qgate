//! Shared package test harness for `qgateway-proxy`.
//!
//! Runs the crate's own migrations against a real temporary SQLite file inside
//! `tempfile::TempDir` and NEVER imports the application crate (DESIGN.md §10).

#![allow(dead_code)]

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use qgateway_proxy::seam::BoxFuture;
use qgateway_proxy::{CheckOutcome, CheckProber, ProxyService, ProxyServiceProvider, SecretStore, Supervisor};
use tempfile::TempDir;

/// In-memory test `SecretStore` simulating the Host vault's sealing seam.
#[derive(Debug, Default)]
pub struct TestSecretStore {
    sealed: Mutex<HashMap<String, String>>,
}

impl TestSecretStore {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn raw_snapshot(&self) -> HashMap<String, String> {
        self.sealed.lock().unwrap().clone()
    }
}

impl SecretStore for TestSecretStore {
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

/// Offline scripted `CheckProber` so package tests never hit external networks.
pub struct FakeCheckProber {
    ok: bool,
    latency_ms: u64,
    error: Option<String>,
}

impl FakeCheckProber {
    pub fn passing(latency_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            ok: true,
            latency_ms,
            error: None,
        })
    }

    pub fn failing(message: &str) -> Arc<Self> {
        Arc::new(Self {
            ok: false,
            latency_ms: 12,
            error: Some(message.to_owned()),
        })
    }
}

impl CheckProber for FakeCheckProber {
    fn probe(&self, _listen_port: u16) -> Pin<Box<dyn Future<Output = CheckOutcome> + Send + '_>> {
        let ok = self.ok;
        let latency_ms = self.latency_ms;
        let error = self.error.clone();
        Box::pin(async move {
            CheckOutcome {
                ok,
                latency_ms,
                error,
                checked_at: laravel::now().to_string(),
            }
        })
    }
}

/// Isolated temporary test environment backed by a real SQLite file.
pub struct TestEnv {
    pub dir: TempDir,
    pub db_path: PathBuf,
    pub config_dir: PathBuf,
    pub vault: Arc<TestSecretStore>,
}

impl TestEnv {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir for proxy package test");
        let db_path = dir.path().join("proxy_test.sqlite");
        let config_dir = dir.path().join("proxy-configs");
        std::fs::create_dir_all(&config_dir).expect("create proxy config dir");
        Self {
            dir,
            db_path,
            config_dir,
            vault: TestSecretStore::new(),
        }
    }

    pub fn database_url(&self) -> String {
        format!("sqlite://{}?mode=rwc", self.db_path.display())
    }

    pub fn build_app(&self) -> Application {
        self.configure().create()
    }

    pub fn build_app_with_prober(&self, prober: Arc<dyn CheckProber>) -> Application {
        let service = ProxyService::new(Arc::clone(&self.vault) as Arc<dyn SecretStore>)
            .with_config_dir(self.config_dir.clone())
            .with_supervisor(Arc::new(Supervisor::new()))
            .with_prober(prober);

        self.base_builder()
            .with_services(|services| {
                services.instance(service);
            })
            .create()
    }

    pub fn configure(&self) -> ApplicationBuilder {
        let service = ProxyService::new(Arc::clone(&self.vault) as Arc<dyn SecretStore>)
            .with_config_dir(self.config_dir.clone())
            .with_supervisor(Arc::new(Supervisor::new()));

        self.base_builder().with_services(|services| {
            services.instance(service);
        })
    }

    fn base_builder(&self) -> ApplicationBuilder {
        Application::configure()
            .for_testing(self.dir.path())
            .with_envs([
                ("APP_ENV", "testing"),
                ("APP_DEBUG", "true"),
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", &self.database_url()),
                ("CACHE_STORE", "memory"),
                ("SESSION_DRIVER", "memory"),
                ("QUEUE_CONNECTION", "sync"),
            ])
            .with_providers(|providers| {
                providers.add(ProxyServiceProvider);
            })
    }
}
