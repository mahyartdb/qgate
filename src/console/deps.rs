use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use laravel::console::{Console, command};
use laravel::http::Method;
use laravel::http::client::Client;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::host::data_folder;

/// How long `deps install` waits for the pinned archive download.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// Where `deps install` writes the pinned mihomo binary: the path
/// `ProxyService::default_mihomo_binary_path()` reads (`<data>/proxy/bin`).
pub fn installed_mihomo_path(data: &Path) -> PathBuf {
    data.join("proxy")
        .join("bin")
        .join(if cfg!(windows) { "mihomo.exe" } else { "mihomo" })
}

/// Inspect pinned Dependencies (`status`), fetch the pinned mihomo archive
/// into the Data folder (`install`), or verify a Dependency archive's
/// SHA-256 digest (`verify-checksum`).
///
/// Explicitly refuses any URL referencing `releases/latest` (DESIGN.md 6):
/// every Dependency must come from a pinned release tag with a verified
/// SHA-256 digest.
#[command("deps")]
pub async fn deps(
    /// Action to perform: `status`, `install`, or `verify-checksum`.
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
            let binary = installed_mihomo_path(&data);

            console.line(format!("mihomo (pinned {mihomo_version}):"));
            for release in qgateway_proxy::mihomo::pinned_mihomo_releases() {
                let marker = if release.platform == current { "*" } else { " " };
                let state = if release.platform == current && binary.is_file() {
                    format!("installed at {}", binary.display())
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
        "install" => {
            let data = match data_folder(&data_dir) {
                Ok(dir) => dir,
                Err(error) => {
                    console.error(format!("qgateway deps install: {error}"));
                    return Ok(2);
                }
            };
            let platform = qgateway_proxy::mihomo::current_platform_key();
            let Some(release) = qgateway_proxy::mihomo::pinned_release_for_platform(platform) else {
                console.error(format!(
                    "qgateway deps install: no pinned mihomo archive for platform `{platform}`"
                ));
                return Ok(2);
            };
            if let Err(reason) = reject_floating_url(release.url) {
                console.error(format!("qgateway deps install: {reason}"));
                return Ok(2);
            }

            console.line(format!(
                "Downloading mihomo {} ({})...",
                release.version, release.archive
            ));
            let response = match Client::new()
                .timeout(DOWNLOAD_TIMEOUT)
                .request(Method::GET, release.url)
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    console.error(format!(
                        "qgateway deps install: download failed from {}: {error}",
                        release.url
                    ));
                    return Ok(1);
                }
            };
            let status = response.status().as_u16();
            if !(200..=299).contains(&status) {
                console.error(format!(
                    "qgateway deps install: download failed: HTTP {status} from {}",
                    release.url
                ));
                return Ok(1);
            }
            let archive_bytes = response.bytes().to_vec();

            let digest = match verify_bytes_sha256(&archive_bytes, release.sha256) {
                Ok(digest) => digest,
                Err(ChecksumError::InvalidExpected(message)) => {
                    console.error(format!("qgateway deps install: {message}"));
                    return Ok(2);
                }
                Err(ChecksumError::Mismatch(message) | ChecksumError::Io(message)) => {
                    console.error(format!(
                        "qgateway deps install: {message}; the archive was not installed"
                    ));
                    return Ok(1);
                }
            };

            let binary = match extract_mihomo_binary(release.archive, &archive_bytes) {
                Ok(binary) => binary,
                Err(message) => {
                    console.error(format!("qgateway deps install: {message}"));
                    return Ok(1);
                }
            };

            let target = installed_mihomo_path(&data);
            if let Some(parent) = target.parent()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                console.error(format!(
                    "qgateway deps install: cannot create {}: {error}",
                    parent.display()
                ));
                return Ok(1);
            }
            if let Err(error) = std::fs::write(&target, &binary) {
                console.error(format!(
                    "qgateway deps install: cannot write {}: {error}",
                    target.display()
                ));
                return Ok(1);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
            }

            console.line(format!(
                "Installed mihomo {} at {} (sha256: {digest})",
                release.version,
                target.display()
            ));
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
                "qgateway deps: unknown action `{other}`. Expected `status`, `install`, or `verify-checksum`."
            ));
            Ok(2)
        }
    }
}

/// Extract the mihomo binary from a pinned release archive: a `.zip` with a
/// `.exe` member (Windows), or a `.gz` single compressed binary (Unix).
pub fn extract_mihomo_binary(archive: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let lower = archive.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
            .map_err(|error| format!("cannot open zip archive `{archive}`: {error}"))?;
        let mut member = None;
        for index in 0..zip.len() {
            let entry = zip
                .by_index(index)
                .map_err(|error| format!("cannot read zip entry in `{archive}`: {error}"))?;
            if entry.is_dir() {
                continue;
            }
            if entry.name().to_ascii_lowercase().ends_with(".exe") {
                member = Some(index);
                break;
            }
        }
        let Some(index) = member else {
            return Err(format!("archive `{archive}` contains no `.exe` mihomo binary"));
        };
        let mut entry = zip
            .by_index(index)
            .map_err(|error| format!("cannot read zip entry in `{archive}`: {error}"))?;
        let mut out = Vec::new();
        entry
            .read_to_end(&mut out)
            .map_err(|error| format!("cannot extract `{}` from `{archive}`: {error}", entry.name()))?;
        if out.is_empty() {
            return Err(format!("archive `{archive}` contains an empty mihomo binary"));
        }
        Ok(out)
    } else if lower.ends_with(".gz") {
        let mut decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|error| format!("cannot decompress `{archive}`: {error}"))?;
        if out.is_empty() {
            return Err(format!("archive `{archive}` decompressed to no binary"));
        }
        Ok(out)
    } else {
        Err(format!("unsupported mihomo archive format `{archive}`"))
    }
}

/// Failure modes when verifying a Dependency archive's SHA-256 digest.
#[derive(Debug)]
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
            "refusing unpinned URL `{raw_url}`: `releases/latest` is forbidden (DESIGN.md 6); \
             use an explicit release tag and pinned SHA-256 digest"
        ));
    }
    Ok(())
}

fn normalized_expected(expected_hex: &str) -> Result<String, ChecksumError> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ChecksumError::InvalidExpected(
            "expected SHA-256 digest must be 64 hexadecimal characters".to_owned(),
        ));
    }
    Ok(expected)
}

/// Verify in-memory bytes against an expected hex SHA-256 digest in constant time.
pub fn verify_bytes_sha256(bytes: &[u8], expected_hex: &str) -> Result<String, ChecksumError> {
    let expected = normalized_expected(expected_hex)?;
    let actual = hex::encode(Sha256::digest(bytes));
    if actual.len() != expected.len() || !bool::from(actual.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(ChecksumError::Mismatch(format!("expected {expected}, got {actual}")));
    }
    Ok(actual)
}

/// Verify `path`'s SHA-256 digest against `expected_hex` in constant time.
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<String, ChecksumError> {
    let bytes =
        std::fs::read(path).map_err(|error| ChecksumError::Io(format!("cannot read `{}`: {error}", path.display())))?;
    verify_bytes_sha256(&bytes, expected_hex).map_err(|error| match error {
        ChecksumError::Mismatch(detail) => {
            ChecksumError::Mismatch(format!("SHA-256 mismatch for `{}`: {detail}", path.display()))
        }
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn extract_reads_a_zip_and_a_gzip_archive() {
        let mut zip_bytes = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut zip_bytes);
            let options = zip::write::SimpleFileOptions::default();
            writer
                .start_file("mihomo-windows-amd64.exe", options)
                .expect("zip entry starts");
            writer.write_all(b"fake-mihomo-exe").expect("zip entry writes");
            writer.finish().expect("zip finishes");
        }
        let extracted = extract_mihomo_binary("mihomo-windows-amd64-v1.19.25.zip", zip_bytes.get_ref())
            .expect("zip archive extracts");
        assert_eq!(extracted, b"fake-mihomo-exe");

        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(b"fake-mihomo-unix").expect("gzip writes");
        let gz_bytes = encoder.finish().expect("gzip finishes");
        let extracted =
            extract_mihomo_binary("mihomo-linux-amd64-v1.19.25.gz", &gz_bytes).expect("gzip archive extracts");
        assert_eq!(extracted, b"fake-mihomo-unix");

        assert!(extract_mihomo_binary("mihomo.zip", b"not a zip").is_err());
        assert!(extract_mihomo_binary("mihomo.tar.xz", b"whatever").is_err());
    }

    #[test]
    fn verify_bytes_sha256_matches_and_rejects() {
        let payload = b"pinned-mihomo-archive-bytes";
        let digest = hex::encode(Sha256::digest(payload));
        assert_eq!(verify_bytes_sha256(payload, &digest).unwrap(), digest);
        assert!(verify_bytes_sha256(payload, &"f".repeat(64)).is_err());
        assert!(verify_bytes_sha256(payload, "not-hex").is_err());
    }
}
