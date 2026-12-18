use std::path::Path;

use laravel::console::{Console, command};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::host::data_folder;

/// Inspect pinned Dependencies (`status`) or verify a Dependency archive's
/// SHA-256 digest (`verify-checksum`).
///
/// Explicitly refuses any URL referencing `releases/latest` (DESIGN.md §6):
/// every Dependency must come from a pinned release tag with a verified
/// SHA-256 digest.
#[command("deps")]
pub async fn deps(
    /// Action to perform: `status` or `verify-checksum`.
    action: String,
    /// Path to a downloaded archive to verify (required for `verify-checksum`).
    #[arg(long, value_name = "PATH")]
    file: Option<String>,
    /// Expected 64-character hex SHA-256 digest (required for `verify-checksum`).
    #[arg(long, value_name = "SHA256")]
    expected: Option<String>,
    /// Optional download URL to validate (explicitly refuses `releases/latest`).
    #[arg(long, value_name = "URL")]
    url: Option<String>,
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME", default_value = "data")]
    data_dir: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    if let Some(ref raw_url) = url
        && let Err(reason) = reject_floating_url(raw_url)
    {
        console.error(format!("qgateway deps: {reason}"));
        return Ok(2);
    }

    match action.as_str() {
        "status" => {
            let data = match data_folder(&data_dir) {
                Ok(dir) => dir,
                Err(error) => {
                    console.error(format!("qgateway deps: {error}"));
                    return Ok(2);
                }
            };

            let current = qgateway_proxy::mihomo::current_platform_key();
            let mihomo_version = qgateway_proxy::mihomo::MIHOMO_VERSION;
            let dep_dir = data.join("deps").join("mihomo").join(mihomo_version);

            console.line(format!("mihomo (pinned {mihomo_version}):"));
            for release in qgateway_proxy::mihomo::pinned_mihomo_releases() {
                let marker = if release.platform == current { "*" } else { " " };
                let state = if release.platform == current && dep_dir.is_dir() {
                    format!("installed at {}", dep_dir.display())
                } else {
                    "not installed".to_owned()
                };
                console.line(format!(
                    " {marker} {:<16} {:<42} sha256={} [{state}]",
                    release.platform, release.archive, release.sha256
                ));
                console.line(format!("     url: {}", release.url));
            }
            Ok(0)
        }
        "verify-checksum" => {
            let Some(file_path) = file else {
                console.error("qgateway deps verify-checksum: `--file <PATH>` is required.");
                return Ok(2);
            };
            let Some(expected_hex) = expected else {
                console.error("qgateway deps verify-checksum: `--expected <SHA256>` is required.");
                return Ok(2);
            };

            match verify_file_sha256(Path::new(&file_path), &expected_hex) {
                Ok(actual) => {
                    console.line(format!("{file_path}: OK (sha256: {actual})"));
                    Ok(0)
                }
                Err(ChecksumError::InvalidExpected(msg)) => {
                    console.error(format!("qgateway deps verify-checksum: {msg}"));
                    Ok(2)
                }
                Err(ChecksumError::Mismatch(msg) | ChecksumError::Io(msg)) => {
                    console.error(format!("qgateway deps verify-checksum: {msg}"));
                    Ok(1)
                }
            }
        }
        other => {
            console.error(format!(
                "qgateway deps: unknown action `{other}`. Expected `status` or `verify-checksum`."
            ));
            Ok(2)
        }
    }
}

/// Failure modes when verifying a Dependency archive's SHA-256 digest.
pub enum ChecksumError {
    InvalidExpected(String),
    Io(String),
    Mismatch(String),
}

/// Refuse any URL pointing at a floating `releases/latest` target.
pub fn reject_floating_url(raw_url: &str) -> Result<(), String> {
    let lower = raw_url.trim().to_ascii_lowercase();
    if lower.contains("releases/latest") || lower.contains("/latest/") || lower.ends_with("/latest") {
        return Err(format!(
            "refusing unpinned URL `{raw_url}`: `releases/latest` is forbidden (DESIGN.md §6); \
             use an explicit release tag and pinned SHA-256 digest"
        ));
    }
    Ok(())
}

/// Verify `path`'s SHA-256 digest against `expected_hex` in constant time.
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<String, ChecksumError> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ChecksumError::InvalidExpected(
            "expected SHA-256 digest must be 64 hexadecimal characters".to_owned(),
        ));
    }

    let bytes =
        std::fs::read(path).map_err(|error| ChecksumError::Io(format!("cannot read `{}`: {error}", path.display())))?;
    let actual = hex::encode(Sha256::digest(&bytes));

    if actual.len() != expected.len() || !bool::from(actual.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(ChecksumError::Mismatch(format!(
            "SHA-256 mismatch for `{}`: expected {expected}, got {actual}",
            path.display()
        )));
    }

    Ok(actual)
}
