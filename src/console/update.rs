use std::io::Write as _;
use std::path::{Path, PathBuf};

use laravel::console::{Console, command};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::console::status::{self, Found};
use crate::host::program_folder;

/// Compute the lowercase 64-character SHA-256 hex digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

/// Find the expected SHA-256 hex digest for `artifact_path` inside a
/// `SHA256SUMS`-formatted file.
///
/// Accepts lines of the form `<64-hex>  <filename>` or `<64-hex> *<filename>`
/// (or a bare 64-hex digest when the file contains a single entry). Matches
/// either the exact basename or the normalized relative path suffix.
pub fn expected_checksum_for(checksums_text: &str, artifact_path: &Path) -> Option<String> {
    let file_name = artifact_path.file_name()?.to_str()?;
    let normalized_path = artifact_path.to_string_lossy().replace('\\', "/");
    let mut bare_candidate: Option<String> = None;
    let mut line_count = 0usize;

    for raw_line in checksums_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        line_count += 1;

        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            if is_sha256_hex(digest) {
                bare_candidate = Some(digest.to_ascii_lowercase());
            }
            continue;
        };

        if !is_sha256_hex(digest) {
            continue;
        }

        let entry = name.trim_start_matches('*').replace('\\', "/");
        let entry_name = Path::new(&entry).file_name().and_then(|n| n.to_str()).unwrap_or(&entry);

        if entry == normalized_path || entry_name == file_name {
            return Some(digest.to_ascii_lowercase());
        }
    }

    if line_count == 1 {
        return bare_candidate;
    }

    None
}

/// Verify `artifact_path` against `checksums_path` BEFORE touching any target
/// binary (C12). Returns the verified lowercase SHA-256 hex digest on match.
pub fn verify_artifact_checksum(artifact_path: &Path, checksums_path: &Path) -> Result<String, String> {
    let checksums_text = std::fs::read_to_string(checksums_path)
        .map_err(|error| format!("cannot read checksums file {}: {error}", checksums_path.display()))?;

    let expected = expected_checksum_for(&checksums_text, artifact_path).ok_or_else(|| {
        format!(
            "no SHA-256 checksum entry for `{}` found in {}",
            artifact_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("<artifact>"),
            checksums_path.display()
        )
    })?;

    let bytes = std::fs::read(artifact_path)
        .map_err(|error| format!("cannot read artifact {}: {error}", artifact_path.display()))?;
    let actual = sha256_hex(&bytes);

    if actual.len() != expected.len() || !bool::from(actual.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(format!(
            "SHA-256 checksum mismatch for `{}`: expected {expected}, got {actual}; target left untouched",
            artifact_path.display()
        ));
    }

    Ok(actual)
}

/// Verify `artifact_path` against `checksums_path`, then replace `target_path`
/// atomically via a temporary file in the target's directory + rename (C12).
///
/// On any verification or I/O error before rename, `target_path` is never
/// modified.
pub fn verify_and_replace(artifact_path: &Path, checksums_path: &Path, target_path: &Path) -> Result<String, String> {
    let verified_digest = verify_artifact_checksum(artifact_path, checksums_path)?;

    let artifact_bytes = std::fs::read(artifact_path)
        .map_err(|error| format!("cannot read artifact {}: {error}", artifact_path.display()))?;

    let parent = target_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!("target parent directory `{}` does not exist", parent.display()));
    }

    let mut nonce = [0_u8; 8];
    getrandom::fill(&mut nonce).map_err(|error| format!("OS randomness unavailable: {error}"))?;
    let file_name = target_path.file_name().and_then(|n| n.to_str()).unwrap_or("qgate");
    let staged = parent.join(format!(".{file_name}.update-{}.tmp", hex::encode(nonce)));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().create_new(true).write(true).open(&staged)?;
        file.write_all(&artifact_bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(error) = write_res {
        let _ = std::fs::remove_file(&staged);
        return Err(format!("cannot stage updated binary at {}: {error}", staged.display()));
    }

    #[cfg(unix)]
    if let Ok(meta) = std::fs::metadata(artifact_path) {
        let _ = std::fs::set_permissions(&staged, meta.permissions());
    }

    if let Err(error) = atomic_replace(&staged, target_path) {
        let _ = std::fs::remove_file(&staged);
        return Err(format!(
            "cannot atomically replace {} with {}: {error}",
            target_path.display(),
            artifact_path.display()
        ));
    }

    Ok(verified_digest)
}

#[cfg(not(windows))]
fn atomic_replace(staged: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::rename(staged, target)
}

#[cfg(windows)]
fn atomic_replace(staged: &Path, target: &Path) -> std::io::Result<()> {
    if !target.exists() {
        return std::fs::rename(staged, target);
    }

    // On Windows, `MoveFileExW` cannot always replace an existing `.exe` in one
    // step, so rename the existing target aside, rename staged into place, and
    // roll back if the second rename fails.
    let mut nonce = [0_u8; 4];
    getrandom::fill(&mut nonce).map_err(std::io::Error::other)?;
    let backup = target.with_extension(format!("old-{}", hex::encode(nonce)));
    std::fs::rename(target, &backup)?;
    match std::fs::rename(staged, target) {
        Ok(()) => {
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::rename(&backup, target);
            Err(error)
        }
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Verify a release artifact's SHA-256 checksum BEFORE touching the target
/// binary, then replace the target atomically (C12).
///
/// Refuses on checksum mismatch or missing checksum entry, leaving the target
/// binary untouched.
#[command("update")]
pub async fn update(
    /// Path to the downloaded release artifact to verify and install.
    #[arg(long, value_name = "PATH")]
    artifact: String,
    /// Path to the `SHA256SUMS` checksum file for the release.
    #[arg(long, value_name = "PATH")]
    checksums: String,
    /// Path to the target binary to replace (defaults to the running binary).
    #[arg(long, value_name = "PATH")]
    target: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let current = std::env::current_exe()?;
    let target_path = target.as_deref().map(PathBuf::from).unwrap_or_else(|| current.clone());

    // Refuse to overwrite a live Host binary while its Host is running.
    let default_install = target.is_none()
        || program_folder()
            .map(|dir| dir.join(if cfg!(windows) { "qgate.exe" } else { "qgate" }) == target_path)
            .unwrap_or(false);
    if default_install
        && let Ok(program) = program_folder()
        && let Ok(data) = crate::host::data_folder("data")
        && data.join(crate::host::PID_FILE).is_file()
        && let Found::Host(running) = status::find(&data)
    {
        console.error(format!(
            "qgateway update: Qgateway is running (pid {}). Stop it first:\n  \
             qgateway stop\n  \
             (program folder: {})",
            running.pid,
            program.display()
        ));
        return Ok(2);
    }

    match verify_and_replace(Path::new(&artifact), Path::new(&checksums), &target_path) {
        Ok(digest) => {
            console.line(format!("Updated {} (sha256: {digest})", target_path.display()));
            Ok(0)
        }
        Err(error) => {
            console.error(format!("qgateway update: {error}"));
            Ok(1)
        }
    }
}
