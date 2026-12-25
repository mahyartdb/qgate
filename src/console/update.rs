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
/// A release archive (`.zip`, `.tar.gz`, `.tgz` or `.gz`) is verified whole and
/// then its Qgateway binary is extracted; a plain binary is verified and used
/// as is. On any verification or I/O error before rename, `target_path` is
/// never modified.
pub fn verify_and_replace(artifact_path: &Path, checksums_path: &Path, target_path: &Path) -> Result<String, String> {
    let verified_digest = verify_artifact_checksum(artifact_path, checksums_path)?;

    let artifact_bytes = std::fs::read(artifact_path)
        .map_err(|error| format!("cannot read artifact {}: {error}", artifact_path.display()))?;
    let replacement = match extract_release_binary(artifact_path, &artifact_bytes)? {
        Some(extracted) => extracted,
        None => artifact_bytes,
    };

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
        file.write_all(&replacement)?;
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

/// Extract the Qgateway binary from a release archive, or `None` when the
/// artifact is already a plain binary.
fn extract_release_binary(artifact_path: &Path, bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let name = artifact_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|error| format!("cannot open zip archive {}: {error}", artifact_path.display()))?;
        let mut member = None;
        for index in 0..zip.len() {
            let entry = zip
                .by_index(index)
                .map_err(|error| format!("cannot read zip entry in {}: {error}", artifact_path.display()))?;
            if entry.is_dir() {
                continue;
            }
            let base = entry.name().rsplit(['/', '\\']).next().unwrap_or(entry.name());
            if base.eq_ignore_ascii_case("qgateway.exe") || base.eq_ignore_ascii_case("qgateway") {
                member = Some(index);
                break;
            }
        }
        let Some(index) = member else {
            return Err(format!(
                "archive {} contains no qgateway binary",
                artifact_path.display()
            ));
        };
        let mut entry = zip
            .by_index(index)
            .map_err(|error| format!("cannot read zip entry in {}: {error}", artifact_path.display()))?;
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut out)
            .map_err(|error| format!("cannot extract {}: {error}", entry.name()))?;
        if out.is_empty() {
            return Err(format!(
                "archive {} contains an empty qgateway binary",
                artifact_path.display()
            ));
        }
        Ok(Some(out))
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let mut decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        let mut tar = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut tar)
            .map_err(|error| format!("cannot decompress {}: {error}", artifact_path.display()))?;
        extract_from_tar(&tar)
            .map(Some)
            .ok_or_else(|| format!("archive {} contains no qgateway binary", artifact_path.display()))
    } else if name.ends_with(".gz") {
        let mut decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut out)
            .map_err(|error| format!("cannot decompress {}: {error}", artifact_path.display()))?;
        if out.is_empty() {
            return Err(format!("archive {} decompressed to no binary", artifact_path.display()));
        }
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

/// Find the `qgateway`/`qgateway.exe` member in an uncompressed tar image.
fn extract_from_tar(tar: &[u8]) -> Option<Vec<u8>> {
    let mut offset = 0_usize;
    while offset + 512 <= tar.len() {
        let header = &tar[offset..offset + 512];
        if header.iter().all(|&byte| byte == 0) {
            break;
        }
        let name_end = header[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&header[..name_end]);
        let base = name.rsplit('/').next().unwrap_or(&name);
        let size_text = String::from_utf8_lossy(&header[124..136]);
        let size_text = size_text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        let size = usize::from_str_radix(size_text, 8).ok()?;
        let typeflag = header[156];
        let data_start = offset + 512;
        let data_end = data_start.checked_add(size)?;
        if data_end > tar.len() {
            return None;
        }
        if (typeflag == b'0' || typeflag == 0) && (base == "qgateway" || base.eq_ignore_ascii_case("qgateway.exe")) {
            let data = tar[data_start..data_end].to_vec();
            return (!data.is_empty()).then_some(data);
        }
        let blocks = size.div_ceil(512);
        offset = data_start.checked_add(blocks * 512)?;
    }
    None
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
    let target_in_program = program_folder().ok().is_some_and(|dir| {
        target_path
            .file_name()
            .is_some_and(|name| dir.join(name) == target_path)
    });
    let default_install = target.is_none() || target_in_program;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut header = vec![0_u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000755\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        for byte in &mut header[148..156] {
            *byte = b' ';
        }
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        let mut out = header;
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.extend(std::iter::repeat_n(0_u8, pad));
        out
    }

    #[test]
    fn update_extracts_the_binary_from_release_archives_and_plain_files() {
        // Zip: qgateway.exe inside.
        let mut zip_bytes = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut zip_bytes);
            writer
                .start_file("qgateway.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"zip-qgateway-binary").unwrap();
            writer.finish().unwrap();
        }
        let zip_artifact = Path::new("qgateway-x86_64-pc-windows-msvc.zip");
        assert_eq!(
            extract_release_binary(zip_artifact, zip_bytes.get_ref()).unwrap(),
            Some(b"zip-qgateway-binary".to_vec())
        );

        // tar.gz: qgateway inside.
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(&tar_entry("qgateway", b"tar-qgateway-binary"))
            .unwrap();
        encoder.write_all(&[0_u8; 1024]).unwrap();
        let tar_gz = encoder.finish().unwrap();
        let tar_artifact = Path::new("qgateway-x86_64-unknown-linux-gnu.tar.gz");
        assert_eq!(
            extract_release_binary(tar_artifact, &tar_gz).unwrap(),
            Some(b"tar-qgateway-binary".to_vec())
        );

        // Plain binary: no extraction.
        assert_eq!(extract_release_binary(Path::new("qgateway"), b"plain").unwrap(), None);
    }

    #[test]
    fn verify_and_replace_extracts_a_verified_archive_before_replacing() {
        let dir = tempfile::tempdir().unwrap();
        let mut zip_bytes = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut zip_bytes);
            writer
                .start_file("qgateway.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"new-binary-from-archive").unwrap();
            writer.finish().unwrap();
        }
        let artifact = dir.path().join("qgateway-x86_64-pc-windows-msvc.zip");
        std::fs::write(&artifact, zip_bytes.get_ref()).unwrap();
        let checksums = dir.path().join("SHA256SUMS.txt");
        let digest = sha256_hex(zip_bytes.get_ref());
        std::fs::write(&checksums, format!("{digest}  qgateway-x86_64-pc-windows-msvc.zip\n")).unwrap();
        let target = dir.path().join("qgateway.exe");
        std::fs::write(&target, b"old-binary").unwrap();

        let verified = verify_and_replace(&artifact, &checksums, &target).unwrap();
        assert_eq!(verified, digest);
        assert_eq!(std::fs::read(&target).unwrap(), b"new-binary-from-archive");
    }
}
