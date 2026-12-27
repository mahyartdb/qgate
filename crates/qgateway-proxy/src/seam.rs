//! The seam between Proxies, the vault, and the application crate
//! (DESIGN.md §2, §6, §7).
//!
//! A backend crate never depends on the application or another Capability
//! crate. The application binds a [`SecretStore`] backed by the vault's data
//! key, and wires `qgateway-llm`'s `ExitDialer` to [`resolve_exit_listener`].

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use laravel::container::Inject;
use laravel::db;

use crate::checks::{CheckProber, TcpCheckProber};
use crate::import::StoredProxyConfig;
use crate::mihomo::{MihomoConfig, generate_controller_secret, is_listener_port, write_config};
use crate::supervisor::{ChildSpec, ProcessSnapshot, ProcessState, Supervisor};
use crate::warp::{WarpRegistrar, WarpStore};

/// Vault key under which the stable mihomo `external-controller` secret is sealed.
pub const MIHOMO_CONTROLLER_SECRET_KEY: &str = "proxy.mihomo.controller_secret";

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Vault seam for sealing Proxy credentials, private keys, and WARP identities.
///
/// Matches `qgateway-mail`'s `SecretStore` contract so the application can bind
/// one vault implementation across Capabilities.
pub trait SecretStore: Send + Sync {
    /// Seal `secret` under `name`, replacing whatever was there.
    fn seal<'a>(&'a self, name: &'a str, secret: &'a str) -> BoxFuture<'a, laravel::Result<()>>;

    /// Open the sealed value under `name`, or `None` when absent.
    fn open<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<Option<String>>>;

    /// Forget the value under `name`, if present.
    fn forget<'a>(&'a self, name: &'a str) -> BoxFuture<'a, laravel::Result<()>>;

    /// Whether this store is a no-op placeholder that discards sealed values.
    fn is_noop(&self) -> bool {
        false
    }

    /// Whether sealed values can be read right now (the Host vault is open
    /// after the Owner logs in; a locked Host cannot open Proxy credentials).
    fn is_open(&self) -> bool {
        !self.is_noop()
    }
}

/// Default placeholder store before the application binds the vault.
///
/// Discards writes and returns `None` on reads; write handlers refuse to lose
/// secrets when this store is active.
#[derive(Debug, Default)]
pub struct SealsNothing;

impl SecretStore for SealsNothing {
    fn seal<'a>(&'a self, _name: &'a str, _secret: &'a str) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn open<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, laravel::Result<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn forget<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn is_noop(&self) -> bool {
        true
    }
}

/// Secret key under which a Proxy's sealed configuration or WARP identity is stored.
pub fn proxy_secret_key(proxy_name: &str) -> String {
    format!("proxy.{proxy_name}")
}

/// Proxies Capability service, resolved as `Inject<ProxyService>`.
///
/// Owns the `SecretStore` handle, confined mihomo config directory, the
/// process [`Supervisor`], and the [`CheckProber`]. Never caches DB settings
/// or Proxy credentials across requests (DESIGN.md §7).
#[derive(Clone)]
pub struct ProxyService {
    store: Arc<dyn SecretStore>,
    config_dir: PathBuf,
    supervisor: Arc<Supervisor>,
    prober: Arc<dyn CheckProber>,
    warp_registrar: Option<Arc<dyn WarpRegistrar>>,
}

impl std::fmt::Debug for ProxyService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the store: an implementation may hold the data key.
        f.debug_struct("ProxyService")
            .field("config_dir", &self.config_dir)
            .field("store_bound", &!self.store.is_noop())
            .finish()
    }
}

impl ProxyService {
    /// Construct a `ProxyService` over the application's bound `SecretStore`.
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            config_dir: PathBuf::from("storage/proxy"),
            supervisor: Arc::new(Supervisor::new()),
            prober: Arc::new(TcpCheckProber::default()),
            warp_registrar: None,
        }
    }

    /// Default unbound service registered by [`crate::ProxyServiceProvider`]
    /// before the application overrides it in `with_services`.
    pub fn default_unbound() -> Self {
        Self::new(Arc::new(SealsNothing))
    }

    /// Override the confined Proxy config directory (C12).
    pub fn with_config_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config_dir = dir.into();
        self
    }

    /// Override the [`Supervisor`] instance (e.g. custom backoff policy in tests).
    pub fn with_supervisor(mut self, supervisor: Arc<Supervisor>) -> Self {
        self.supervisor = supervisor;
        self
    }

    /// Override the [`CheckProber`] (e.g. offline fake prober in tests).
    pub fn with_prober(mut self, prober: Arc<dyn CheckProber>) -> Self {
        self.prober = prober;
        self
    }

    /// Bind an explicit [`WarpRegistrar`] (e.g. [`crate::OfflineWarpRegistrar`] in tests).
    ///
    /// Unbound by default so production refuses to silently generate fake
    /// random WARP keys when `warp_identity` is omitted.
    pub fn with_warp_registrar(mut self, registrar: Arc<dyn WarpRegistrar>) -> Self {
        self.warp_registrar = Some(registrar);
        self
    }

    pub fn store(&self) -> &Arc<dyn SecretStore> {
        &self.store
    }

    pub fn store_arc(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.store)
    }

    pub fn config_dir(&self) -> &PathBuf {
        &self.config_dir
    }

    pub fn supervisor(&self) -> &Arc<Supervisor> {
        &self.supervisor
    }

    pub fn prober(&self) -> &Arc<dyn CheckProber> {
        &self.prober
    }

    /// The mihomo binary `qgateway deps install` writes into the Data folder.
    pub fn default_mihomo_binary_path(&self) -> PathBuf {
        self.config_dir
            .join("bin")
            .join(if cfg!(windows) { "mihomo.exe" } else { "mihomo" })
    }

    /// Load the stable mihomo `external-controller` secret, generating and
    /// sealing it under `store` the first time.
    ///
    /// A per-request secret would lock Qgateway out of its own controller
    /// after the first reload, so the value is read fresh from the vault on
    /// every call and never cached in memory.
    pub async fn controller_secret(&self) -> Result<String, String> {
        if self.store.is_noop() {
            return Err(
                "cannot load or seal mihomo controller secret: no SecretStore vault is bound (refusing to use an unsealed secret)"
                    .to_owned(),
            );
        }

        if let Some(existing) = self
            .store
            .open(MIHOMO_CONTROLLER_SECRET_KEY)
            .await
            .map_err(|e| e.to_string())?
        {
            if existing.trim().len() < 16 {
                return Err("sealed mihomo controller secret is invalid or too short".to_owned());
            }
            return Ok(existing);
        }

        let generated = generate_controller_secret()?;
        self.store
            .seal(MIHOMO_CONTROLLER_SECRET_KEY, &generated)
            .await
            .map_err(|e| format!("failed to seal the mihomo controller secret: {e}"))?;
        Ok(generated)
    }

    /// Build a [`WarpStore`] backed by this service's vault and optional
    /// explicitly bound [`WarpRegistrar`].
    pub fn warp_store(&self) -> WarpStore {
        match &self.warp_registrar {
            Some(registrar) => WarpStore::new(self.store_arc(), Arc::clone(registrar)),
            None => WarpStore::over_secret_store(self.store_arc()),
        }
    }

    /// Build the current loopback-only [`MihomoConfig`] from every enabled
    /// mihomo-backed Proxy row in SQLite using an explicit controller secret.
    pub async fn build_mihomo_config_with_secret(&self, secret: &str) -> laravel::Result<MihomoConfig> {
        let enabled = true;
        let rows = db::query!(
            "SELECT name, kind, config_sealed, listen_port FROM proxies WHERE enabled = {enabled} ORDER BY listen_port ASC"
        )
        .select()
        .await?;

        let mut config = MihomoConfig::new(secret).map_err(laravel::Error::msg)?;

        for row in rows {
            let name: String = row.try_get("name")?;
            let kind: String = row.try_get("kind")?;
            let sealed_ref: String = row.try_get("config_sealed")?;
            let port_i64: i64 = row.try_get("listen_port")?;

            if kind == "psiphon" {
                continue;
            }

            let port = u16::try_from(port_i64)
                .map_err(|_| laravel::Error::msg(format!("Proxy `{name}` has invalid listen port {port_i64}")))?;

            let outbound = if kind == "warp" {
                // Reload the persisted WARP identity from SecretStore on every build;
                // never re-register on start.
                let warp_store = WarpStore::over_secret_store(self.store_arc());
                let identity = warp_store
                    .load(&name)
                    .await
                    .map_err(|e| laravel::Error::msg(e.to_string()))?
                    .ok_or_else(|| {
                        laravel::Error::msg(format!("WARP identity for `{name}` is missing from SecretStore"))
                    })?;
                identity
                    .to_outbound(&name, None)
                    .map_err(|e| laravel::Error::msg(e.to_string()))?
            } else {
                let raw = self.store.open(&sealed_ref).await?.ok_or_else(|| {
                    laravel::Error::msg(format!(
                        "Proxy `{name}` credentials could not be opened from SecretStore (vault locked or rotated)"
                    ))
                })?;
                let stored =
                    StoredProxyConfig::from_sealed_json(&raw).map_err(|e| laravel::Error::msg(e.to_string()))?;

                match stored {
                    StoredProxyConfig::Mihomo { outbound, .. } => *outbound,
                    _ => continue,
                }
            };

            config.upsert_outbound(outbound).map_err(laravel::Error::msg)?;
            config
                .add_listener(name.clone(), port, name)
                .map_err(laravel::Error::msg)?;
        }

        config.validate().map_err(laravel::Error::msg)?;
        Ok(config)
    }

    /// Build the current loopback-only [`MihomoConfig`] using the stable
    /// controller secret persisted in `self.store`.
    pub async fn build_mihomo_config(&self) -> laravel::Result<MihomoConfig> {
        let secret = self.controller_secret().await.map_err(laravel::Error::msg)?;
        self.build_mihomo_config_with_secret(&secret).await
    }

    /// Write the current loopback-only mihomo config strictly inside `config_dir`
    /// (C12) with `0700`/`0600` permissions on Unix.
    pub fn write_mihomo_config(&self, config: &MihomoConfig) -> Result<PathBuf, String> {
        let yaml = config.to_yaml()?;
        write_config(&self.config_dir, "mihomo.yaml", &yaml)
    }

    /// Reconcile the supervised `"mihomo"` child process against enabled
    /// mihomo-backed Proxy rows in SQLite.
    ///
    /// - When 0 enabled mihomo proxies exist, stops any supervised `"mihomo"`
    ///   process cleanly and returns `Ok(None)`.
    /// - When `binary_path` does not exist yet, logs an informational message
    ///   pointing at `deps` (download on click) and returns `Ok(None)`.
    /// - Otherwise writes the confined loopback-only `mihomo.yaml` with the
    ///   stable controller secret, starts `"mihomo"` if not already running
    ///   with the same binary, or restarts it with the updated config.
    pub async fn reconcile_mihomo(&self, binary_path: &Path) -> Result<Option<ProcessSnapshot>, String> {
        let enabled = true;
        let rows =
            db::query!("SELECT kind, config_sealed FROM proxies WHERE enabled = {enabled} ORDER BY listen_port ASC")
                .select()
                .await
                .map_err(|e| format!("failed to query enabled Proxies for mihomo reconcile: {e}"))?;

        let mut enabled_mihomo_count: usize = 0;
        for row in rows {
            let kind: String = row
                .try_get("kind")
                .map_err(|e| format!("failed to read Proxy kind: {e}"))?;
            if kind == "psiphon" {
                continue;
            }
            if kind == "warp" {
                enabled_mihomo_count += 1;
                continue;
            }
            let sealed_ref: String = row
                .try_get("config_sealed")
                .map_err(|e| format!("failed to read Proxy config_sealed: {e}"))?;
            let Some(raw) = self
                .store
                .open(&sealed_ref)
                .await
                .map_err(|e| format!("failed to open Proxy `{sealed_ref}` from SecretStore: {e}"))?
            else {
                return Err(format!(
                    "Proxy `{sealed_ref}` credentials could not be opened from SecretStore (vault locked or rotated)"
                ));
            };
            let stored = StoredProxyConfig::from_sealed_json(&raw)
                .map_err(|e| format!("corrupted Proxy `{sealed_ref}`: {e}"))?;
            if matches!(stored, StoredProxyConfig::Mihomo { .. }) {
                enabled_mihomo_count += 1;
            }
        }

        if enabled_mihomo_count == 0 {
            self.supervisor.stop("mihomo").await?;
            return Ok(None);
        }

        if !binary_path.is_file() {
            tracing::info!(
                path = %binary_path.display(),
                "mihomo binary is not installed yet; download it on click via `deps`"
            );
            return Ok(None);
        }

        let config = self.build_mihomo_config().await.map_err(|e| e.to_string())?;
        let config_path = self.write_mihomo_config(&config)?;
        let spec = ChildSpec::new(
            "mihomo",
            binary_path.to_path_buf(),
            vec!["-f".into(), config_path.to_string_lossy().into_owned()],
        )?;

        if self.supervisor.status("mihomo").is_some() {
            let _ = self.supervisor.stop("mihomo").await;
        }

        let snapshot = self.supervisor.start(spec)?;
        Ok(Some(snapshot))
    }

    /// Bring every supervised Dependency in line with the Proxy table:
    /// mihomo for the mihomo-backed rows, and one Psiphon child per enabled
    /// `psiphon` row. Called after any Proxy mutation and from the tick.
    pub async fn reconcile_dependencies(&self, binary_path: &Path) -> Result<Option<ProcessSnapshot>, String> {
        let mihomo = self.reconcile_mihomo(binary_path).await;
        let psiphon = self.reconcile_psiphon().await;
        match (mihomo, psiphon) {
            (Ok(snapshot), Ok(())) => Ok(snapshot),
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    }

    /// Reconcile the supervised Psiphon children against the enabled
    /// `psiphon` rows: one child per enabled row, keyed by the Proxy's name,
    /// each with its own confined config and data folder.
    ///
    /// - Rows that are disabled or gone have their child stopped.
    /// - A row whose Owner-supplied binary is missing is left alone and
    ///   named in the log; Qgateway downloads no Psiphon client.
    /// - A row already running under the same binary is not restarted.
    pub async fn reconcile_psiphon(&self) -> Result<(), String> {
        let enabled = true;
        let kind_psiphon = "psiphon";
        let rows = db::query!(
            "SELECT name, config_sealed, listen_port FROM proxies WHERE kind = {kind_psiphon} AND enabled = {enabled} ORDER BY name ASC"
        )
        .select()
        .await
        .map_err(|e| format!("failed to query enabled Psiphon Proxies for reconcile: {e}"))?;

        if !self.store.is_open() {
            return Ok(());
        }

        let mut wanted: Vec<String> = Vec::new();
        for row in rows {
            let name: String = row
                .try_get("name")
                .map_err(|e| format!("failed to read Proxy name: {e}"))?;
            let sealed_ref: String = row
                .try_get("config_sealed")
                .map_err(|e| format!("failed to read Proxy config_sealed: {e}"))?;
            let port_i64: i64 = row
                .try_get("listen_port")
                .map_err(|e| format!("failed to read Proxy listen_port: {e}"))?;

            let Some(raw) = self
                .store
                .open(&sealed_ref)
                .await
                .map_err(|e| format!("failed to open Psiphon Proxy `{name}` from SecretStore: {e}"))?
            else {
                return Err(format!(
                    "Psiphon Proxy `{name}` credentials could not be opened from SecretStore (vault locked or rotated)"
                ));
            };
            let stored = StoredProxyConfig::from_sealed_json(&raw)
                .map_err(|e| format!("corrupted Psiphon Proxy `{name}`: {e}"))?;
            let StoredProxyConfig::Psiphon {
                binary_path,
                config_json,
                region,
                ..
            } = stored
            else {
                continue;
            };

            let port = u16::try_from(port_i64)
                .ok()
                .filter(|port| is_listener_port(*port))
                .ok_or_else(|| format!("Psiphon Proxy `{name}` has an out-of-range listen port {port_i64}"))?;

            let binary = PathBuf::from(&binary_path);
            if !binary.is_file() {
                if self.supervisor.status(&name).is_some() {
                    let _ = self.supervisor.stop(&name).await;
                }
                tracing::info!(
                    proxy = %name,
                    path = %binary.display(),
                    "Psiphon client binary is not present; the Owner supplies it (Qgateway ships none)"
                );
                continue;
            }

            let validated = crate::psiphon::validate_psiphon_config(&binary_path, &config_json, &region, port)
                .map_err(|e| format!("Psiphon Proxy `{name}` is no longer valid: {e}"))?;
            let (_config_path, args) = crate::psiphon::build_psiphon_args(&self.config_dir, &name, port)?;
            let data_dir = self.config_dir.join(format!("psiphon-{name}-data"));
            let _ = std::fs::create_dir_all(&data_dir);
            crate::psiphon::write_psiphon_config(&self.config_dir, &name, &validated)?;

            let spec = ChildSpec::new(name.clone(), binary, args)?;
            let needs_start = match self.supervisor.status(&name) {
                Some(snapshot) => snapshot.state != ProcessState::Running,
                None => true,
            };
            if needs_start {
                self.supervisor.start(spec)?;
            }
            wanted.push(name);
        }

        for snapshot in self.supervisor.list() {
            if snapshot.name != "mihomo" && !wanted.contains(&snapshot.name) {
                let _ = self.supervisor.stop(&snapshot.name).await;
            }
        }
        Ok(())
    }
}

/// Resolve the active `socks5h://127.0.0.1:<port>` listener address for an
/// enabled Exit Proxy by name.
///
/// Exported so the application crate can wire `qgateway-llm`'s `ExitDialer` to
/// `qgateway-proxy` without either backend crate depending on the other
/// (DESIGN.md §2).
pub async fn resolve_exit_listener(exit_name: &str) -> Result<Option<String>, String> {
    let name = exit_name.trim();
    if name.is_empty() {
        return Ok(None);
    }

    let enabled = true;
    let row = db::query!("SELECT listen_port FROM proxies WHERE name = {name} AND enabled = {enabled} LIMIT 1")
        .select_one()
        .await
        .map_err(|e| format!("failed to resolve Exit `{name}`: {e}"))?;

    let Some(row) = row else {
        return Ok(None);
    };

    let port_i64: i64 = row
        .try_get("listen_port")
        .map_err(|e| format!("Proxy `{name}` has unreadable listen_port: {e}"))?;
    let port =
        u16::try_from(port_i64).map_err(|_| format!("Proxy `{name}` has out-of-range listen_port {port_i64}"))?;
    if !is_listener_port(port) {
        return Err(format!(
            "Proxy `{name}` listen_port {port} is outside managed range 42000..=49999"
        ));
    }

    Ok(Some(format!("socks5h://127.0.0.1:{port}")))
}

/// Resolve the `ProxyService` registered by [`crate::ProxyServiceProvider`].
///
/// # Panics
///
/// Panics outside an application context where `ProxyServiceProvider` is registered.
pub async fn proxy_service() -> Inject<ProxyService> {
    laravel::resolve::<ProxyService>()
        .await
        .expect("the ProxyService is registered by ProxyServiceProvider")
}
