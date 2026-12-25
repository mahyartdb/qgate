use std::sync::Arc;

use laravel::Application;
use laravel::foundation::ApplicationBuilder;

/// Create a fresh application for tests, reading `.env.testing` or `.env` with the overrides below.
pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    crate::configure()
        // Offline tests never deploy to a hosting platform: the real Host
        // binds HttpDeployTransport, tests bind the honest refusal.
        .with_services(|services| {
            services.singleton(async |container| {
                let vault = container.resolve::<crate::vault::Vault>().await?;
                let store: Arc<dyn qgateway_relay::SecretStore> = Arc::new(crate::seams::VaultStore::new(vault));
                Ok(qgateway_relay::RelayService::new(
                    store,
                    Arc::new(qgateway_relay::DeploysNowhere),
                ))
            });
        })
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_DEBUG", "true"),
            ("BCRYPT_ROUNDS", "4"),
            ("BROADCAST_CONNECTION", "discard"),
            ("CACHE_STORE", "memory"),
            ("FEATURE_STORE", "memory"),
            ("INERTIA_SSR", "false"),
            ("MAIL_MAILER", "log"),
            ("OTEL_SDK_DISABLED", "true"),
            ("QUEUE_CONNECTION", "sync"),
            ("SEARCH_ENGINE", "database"),
            ("SESSION_DRIVER", "memory"),
            ("SMS_SENDER", "log"),
            ("WORKFLOW_STORE", "memory"),
        ])
        .refresh_database()
}

/// Put the vault back the way a restart leaves it: locked, with every
/// Session untouched.
///
/// A test cannot end its own process, so this stands in for one. It
/// drops the unwrapped data key and changes nothing else, which is all a
/// restart does to the vault: the Session rows in the database outlive
/// the process that unwrapped the key.
pub async fn restart_the_host() {
    let vault: laravel::container::Inject<crate::vault::Vault> =
        laravel::resolve().await.expect("the Vault service is registered");
    vault.lock();
}
