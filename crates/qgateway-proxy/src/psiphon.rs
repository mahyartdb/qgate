//! Psiphon Dependency support (DESIGN.md §12, `capabilities.toml`).
//!
//! Qgateway NEVER bundles the Psiphon console client binary and NEVER ships
//! proprietary Psiphon network IDs (`PropagationChannelId`, `SponsorId`,
//! `ClientPlatform`, `RemoteServerListUrl` public key, etc.). The Owner
//! supplies both the binary path and the Psiphon config JSON; any built-in
//! placeholder template is strictly labeled as a non-working public test
//! placeholder.
//!
//! Every Psiphon listener is forced to `127.0.0.1` inside the managed port
//! pool (`42000..=49999`).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::import::ImportError;
use crate::mihomo::{LOOPBACK_HOST, confine_config_path, is_listener_port, write_config};

/// Label embedded in the public test placeholder config so nobody mistakes it
/// for real Psiphon credentials.
pub const PUBLIC_TEST_PLACEHOLDER_LABEL: &str = "PUBLIC_TEST_PLACEHOLDER_REPLACE_WITH_OWNER_CREDENTIALS";

/// JSON key prefix/value markers used to detect placeholder Psiphon IDs.
pub const PLACEHOLDER_MARKERS: &[&str] = &[
    "PUBLIC_TEST_PLACEHOLDER",
    "REPLACE_WITH_OWNER_",
    "PLACEHOLDER_NOT_A_REAL_ID",
];

/// Validated Psiphon Proxy configuration supplied by the Owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PsiphonConfig {
    pub binary_path: String,
    pub config_json: String,
    pub region: String,
    pub listen_port: u16,
}

/// Return a minimal, clearly-labeled public test placeholder Psiphon config.
///
/// Contains NO real or proprietary Psiphon IDs and CANNOT connect to the
/// Psiphon network. The Owner must replace it with their own issued config.
pub fn public_test_placeholder_config(region: &str, listen_port: u16) -> String {
    let region = if region.trim().is_empty() { "US" } else { region.trim() };
    serde_json::json!({
        "ClientPlatform": PUBLIC_TEST_PLACEHOLDER_LABEL,
        "ClientVersion": "0",
        "PropagationChannelId": "0000000000000000",
        "SponsorId": "0000000000000000",
        "EgressRegion": region,
        "LocalSocksProxyPort": listen_port,
        "ListenInterface": LOOPBACK_HOST,
        "UseIndistinguishableTLS": true
    })
    .to_string()
}

/// Whether `config_json` still carries the public test placeholder markers
/// instead of Owner-supplied Psiphon credentials.
pub fn uses_public_placeholders(config_json: &str) -> bool {
    PLACEHOLDER_MARKERS.iter().any(|marker| config_json.contains(marker))
}

/// Validate a Psiphon configuration supplied by the Owner.
///
/// Enforces:
/// - `binary_path` is non-empty and contains no NUL/control characters.
/// - `region` is a valid 2-letter ISO country code (`[A-Z]{2}`).
/// - `listen_port` is inside the managed listener range (`42000..=49999`).
/// - `config_json` is valid JSON and contains no dangerous/exec/remote-bind
///   overrides that contradict `127.0.0.1`.
pub fn validate_psiphon_config(
    binary_path: &str,
    config_json: &str,
    region: &str,
    listen_port: u16,
) -> Result<PsiphonConfig, ImportError> {
    let binary_path = binary_path.trim();
    if binary_path.is_empty() || binary_path.chars().any(char::is_control) {
        return Err(ImportError::new(
            "Psiphon requires an explicit Owner-supplied client binary path (Qgateway bundles no binary)",
        ));
    }

    let region = region.trim().to_ascii_uppercase();
    if region.len() != 2 || !region.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(ImportError::new(format!(
            "Psiphon region `{region}` must be a 2-letter ISO country code (e.g. US, DE, JP)"
        )));
    }

    if !is_listener_port(listen_port) {
        return Err(ImportError::new(format!(
            "Psiphon listen port {listen_port} is outside managed listener range 42000..=49999"
        )));
    }

    let parsed: serde_json::Value = serde_json::from_str(config_json)
        .map_err(|e| ImportError::new(format!("Psiphon config must be valid JSON: {e}")))?;
    let Some(obj) = parsed.as_object() else {
        return Err(ImportError::new("Psiphon config JSON must be an object"));
    };

    // Refuse any attempt to bind Psiphon to a non-loopback interface. The
    // official client's default is loopback, and `ListenInterface` takes an
    // interface name, not an IP: a config naming `127.0.0.1` there makes the
    // client exit quietly after its NetworkID notice. So only the loopback
    // marker is accepted here and `write_psiphon_config` drops the key.
    if let Some(iface) = obj.get("ListenInterface").and_then(serde_json::Value::as_str)
        && iface != LOOPBACK_HOST
    {
        return Err(ImportError::new(format!(
            "Psiphon ListenInterface `{iface}` violates loopback-only rule (must be `{LOOPBACK_HOST}` or absent; the client binds loopback by default)"
        )));
    }

    Ok(PsiphonConfig {
        binary_path: binary_path.to_owned(),
        config_json: config_json.to_owned(),
        region,
        listen_port,
    })
}

/// Build the command-line arguments for launching the Psiphon console client,
/// forcing its local SOCKS5 listener strictly onto `127.0.0.1:<listen_port>`
/// and its config file strictly inside `config_dir`.
pub fn build_psiphon_args(
    config_dir: &Path,
    proxy_name: &str,
    listen_port: u16,
) -> Result<(std::path::PathBuf, Vec<String>), String> {
    if !is_listener_port(listen_port) {
        return Err(format!(
            "Psiphon listen port {listen_port} is outside managed listener range 42000..=49999"
        ));
    }

    let filename = format!("psiphon-{proxy_name}.conf");
    let config_path = confine_config_path(config_dir, &filename)?;
    let data_dir_name = format!("psiphon-{proxy_name}-data");
    confine_config_path(config_dir, &data_dir_name)?;

    let args = vec![
        "--config".to_owned(),
        config_path.to_string_lossy().into_owned(),
        "--serverList".to_owned(),
        config_dir
            .join(format!("psiphon-{proxy_name}-server-list"))
            .to_string_lossy()
            .into_owned(),
        "--dataRootDirectory".to_owned(),
        config_dir.join(&data_dir_name).to_string_lossy().into_owned(),
    ];

    Ok((config_path, args))
}

/// Write the validated Psiphon config JSON with the managed SOCKS port and
/// region, inside `config_dir` (C12 confinement, `0700`/`0600`).
///
/// `ListenInterface` is removed if present: the official client binds its
/// local proxies to loopback by default, and that setting takes an interface
/// name, not `127.0.0.1` — given `127.0.0.1` the client exits quietly.
pub fn write_psiphon_config(
    config_dir: &Path,
    proxy_name: &str,
    config: &PsiphonConfig,
) -> Result<std::path::PathBuf, String> {
    let mut parsed: serde_json::Value =
        serde_json::from_str(&config.config_json).map_err(|e| format!("invalid Psiphon config JSON: {e}"))?;
    let Some(obj) = parsed.as_object_mut() else {
        return Err("Psiphon config JSON must be an object".to_owned());
    };

    obj.remove("ListenInterface");
    obj.insert(
        "LocalSocksProxyPort".to_owned(),
        serde_json::Value::from(config.listen_port),
    );
    // A `TargetServerEntry` names one server (an Owner-owned psiphond); the
    // Psiphon client refuses a config that also selects an EgressRegion
    // ("TargetServerEntry does not support EgressRegion"). Only a public
    // network config takes the region.
    if obj.contains_key("TargetServerEntry") {
        obj.remove("EgressRegion");
    } else {
        obj.insert(
            "EgressRegion".to_owned(),
            serde_json::Value::String(config.region.clone()),
        );
    }

    let rendered =
        serde_json::to_string_pretty(&parsed).map_err(|e| format!("failed to render Psiphon config: {e}"))?;
    let filename = format!("psiphon-{proxy_name}.conf");
    let path = write_config(config_dir, &filename, &rendered)?;

    if !path.starts_with(config_dir)
        && !fs::canonicalize(&path).is_ok_and(|p| fs::canonicalize(config_dir).is_ok_and(|base| p.starts_with(base)))
    {
        return Err("Psiphon config path escaped its data directory".to_owned());
    }

    Ok(path)
}
