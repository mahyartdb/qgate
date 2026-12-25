use std::sync::Arc;

use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;
use laravel::{Application, inertia, model};

use crate::http::middleware::{HandleInertiaRequests, guard, log_action, require_key_if_enabled, unlocked_api};
use crate::models::User;
use crate::routes;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        // Every Capability, in Menu order. Each provider registers its own
        // migrations, services, and `/api/<capability>` (or `/v1`) routes;
        // the application owns every page, Menu entry, schema, Command,
        // and cross-crate seam (DESIGN.md §2).
        .with_providers(|providers| {
            providers.add(qgateway_identity::IdentityServiceProvider);
            providers.add(qgateway_llm::LlmServiceProvider);
            providers.add(qgateway_mail::MailServiceProvider);
            providers.add(qgateway_proxy::ProxyServiceProvider);
            providers.add(qgateway_relay::RelayServiceProvider);
        })
        // The Host boots locked (DESIGN.md §7): the vault holds no data
        // key until the Owner's Password is given in this process. Bind
        // every cross-crate seam over the one Vault singleton.
        .with_services(|services| {
            services.singleton(async |_| Ok(crate::vault::Vault::locked()));
            services.singleton_as(async |container| {
                let vault = container.resolve::<crate::vault::Vault>().await?;
                let store = Arc::new(crate::seams::VaultStore::new(vault));
                Ok(store as Arc<dyn qgateway_llm::SecretStore>)
            });
            services.singleton_as(async |_| Ok(Arc::new(crate::seams::ProxyExit) as Arc<dyn qgateway_llm::ExitDialer>));
            services.singleton_as(async |container| {
                let vault = container.resolve::<crate::vault::Vault>().await?;
                let store = Arc::new(crate::seams::VaultStore::new(vault));
                Ok(store as Arc<dyn qgateway_mail::SecretStore>)
            });
            services.singleton(async |container| {
                let store: Arc<dyn qgateway_mail::SecretStore> = container.resolve().await?;
                Ok(qgateway_mail::Mailbox::new(store))
            });
            services.singleton_as(async |container| {
                let vault = container.resolve::<crate::vault::Vault>().await?;
                let store = Arc::new(crate::seams::VaultStore::new(vault));
                Ok(store as Arc<dyn qgateway_proxy::SecretStore>)
            });
            services.singleton(async |container| {
                let store: Arc<dyn qgateway_proxy::SecretStore> = container.resolve().await?;
                let proxy_config_dir = crate::host::data_folder("data")
                    .map(|dir| dir.join("proxy"))
                    .unwrap_or_else(|_| std::path::PathBuf::from("storage/proxy"));
                Ok(qgateway_proxy::ProxyService::new(store)
                    .with_config_dir(proxy_config_dir)
                    .with_warp_registrar(Arc::new(qgateway_proxy::LiveWarpRegistrar::new())))
            });
            services.singleton_as(async |container| {
                let vault = container.resolve::<crate::vault::Vault>().await?;
                let store = Arc::new(crate::seams::VaultStore::new(vault));
                Ok(store as Arc<dyn qgateway_relay::SecretStore>)
            });
            services.singleton(async |container| {
                let store: Arc<dyn qgateway_relay::SecretStore> = container.resolve().await?;
                Ok(qgateway_relay::RelayService::new(
                    store,
                    Arc::new(qgateway_relay::HttpDeployTransport::new()),
                ))
            });
        })
        .with_ticks(|ticks, _| {
            ticks
                .every(5_i64.seconds(), crate::experiments::supervisor_tick)
                .name("experiment-supervisor")
                .when(|host| host.is_server());

            ticks
                .every(1_i64.hours(), prune_llm_traffic_tick)
                .name("llm-traffic-retention")
                .when(|host| host.is_server());
        })
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .routes(routes::host::routes)
                .channels(routes::channels::routes)
                .health("/up");
        })
        .with_middleware(|middleware, _| {
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
            // `/api/*` runs cookie decryption + session loading before the
            // vault lock check and optional local Client Key gate so Console
            // requests carry their authenticated Owner Session on the same
            // routes Clients hit, while a locked Host refuses `/api/*` (F2).
            middleware.api(|api| {
                api.append(laravel::cookie::EncryptCookies::default());
                api.append(laravel::session::StartSession);
                api.append(unlocked_api);
                api.append(require_key_if_enabled);
            });
            middleware.append(guard);
            // The Log (DESIGN.md §10): one row per accepted write, on
            // every route, so no surface can forget it.
            middleware.append(log_action);
        })
}

/// Prune `llm_requests` rows older than the configured `home.retention_days`
/// Setting (default 30 days), read fresh from SQLite on each tick.
pub async fn prune_llm_traffic_tick() -> laravel::Result<()> {
    let days: i64 = laravel::db::query!("SELECT value FROM settings WHERE key = 'home.retention_days' LIMIT 1")
        .select_one()
        .await?
        .and_then(|row| row.try_get::<String>("value").ok())
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(1, 365);

    let _ = qgateway_llm::prune_traffic(days).await?;
    Ok(())
}

pub fn create() -> Application {
    configure().create()
}
