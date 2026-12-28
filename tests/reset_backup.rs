//! `qgateway reset-password` and `qgateway backup`, run as a person runs
//! them: the real binary, against an install the test made.
//!
//! Both touch the Owner's database, and the harness has no program folder
//! to give them, so like `init_fresh.rs` they run the built binary. The
//! chain: init makes an install, reset-password changes the Password,
//! backup copies the database.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long any one command may take. init migrates, which needs a few
/// seconds; the rest are instant.
const LIMIT: Duration = Duration::from_secs(60);

struct Install {
    root: PathBuf,
}

impl Install {
    /// The program beside `public` and `resources`, as a real install is.
    /// `init` makes the rest.
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("qgateway-reset-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("program")).unwrap();
        copy_folder(Path::new(env!("CARGO_MANIFEST_DIR")).join("public"), &root, "public");
        copy_folder(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources"),
            &root,
            "resources",
        );
        std::fs::copy(env!("CARGO_BIN_EXE_qgate"), root.join("program").join(binary_name())).unwrap();
        Self { root }
    }

    fn program_folder(&self) -> PathBuf {
        self.root.join("program")
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(self.program_folder().join(binary_name()));
        command
            .args(arguments)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, arguments: &[&str]) -> (bool, String, String) {
        self.run_with_stdin(arguments, "")
    }

    /// Run a command with `stdin` as its input, for a command that asks.
    fn run_with_stdin(&self, arguments: &[&str], stdin: &str) -> (bool, String, String) {
        let mut command = self.command(arguments);
        command.stdin(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        use std::io::Write as _;
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let deadline = std::time::Instant::now() + LIMIT;
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                panic!("`qgateway {}` did not finish within {LIMIT:?}", arguments.join(" "));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = child.wait_with_output().unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// The Setup password `init` or `reset-password` printed.
    fn password_shown(stdout: &str) -> String {
        stdout
            .lines()
            .find_map(|line| line.strip_prefix("Setup password: "))
            .map(str::trim)
            .unwrap_or_default()
            .to_owned()
    }

    /// The password hash in the Owner's database, read as bytes: this
    /// test does not open the database, it looks at it.
    fn database_bytes(&self) -> Vec<u8> {
        std::fs::read(self.program_folder().join("data").join("qgateway.sqlite")).unwrap()
    }

    /// The Owner's bcrypt hash as it lies in the database file. Opening the
    /// file would change it, so the hash is read out of the raw bytes. Only
    /// the hash is compared, never the whole file: SQLite may move its write
    /// ahead log back into the file when a reader closes, which rewrites
    /// pages and the header without changing any row.
    fn password_hash(&self) -> Vec<u8> {
        let bytes = self.database_bytes();
        let start = bytes
            .windows(4)
            .position(|window| window == b"$2y$")
            .expect("the database holds the Owner's bcrypt hash");
        bytes[start..]
            .iter()
            .copied()
            .take_while(|byte| byte.is_ascii_graphic())
            .collect()
    }
}

fn binary_name() -> String {
    if cfg!(windows) { "qgate.exe" } else { "qgate" }.to_owned()
}

fn copy_folder(from: PathBuf, root: &Path, name: &str) {
    let to = root.join("program").join(name);
    std::fs::create_dir_all(&to).unwrap();
    for entry in std::fs::read_dir(&from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            copy_folder(
                entry.path(),
                root,
                &format!("{name}/{}", entry.file_name().to_string_lossy()),
            );
        } else {
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

#[test]
fn reset_password_and_backup_on_a_real_install() {
    let install = Install::new("both");

    let (ok, out, err) = install.run(&["init", "--data-dir", "data"]);
    assert!(ok, "init failed:\n{out}\n{err}");
    let first = Install::password_shown(&out);
    assert!(!first.is_empty(), "init printed a Setup password:\n{out}");
    let hash_before = install.password_hash();

    // reset-password replaces the hash and the sealed data key, so the
    // old password is gone, the new one is not stored as shown, and the
    // key it seals opens with the new password.
    let (ok, out, err) = install.run(&["reset-password", "--forget-credentials", "--data-dir", "data"]);
    assert!(ok, "reset-password failed:\n{out}\n{err}");
    let second = Install::password_shown(&out);
    assert!(!second.is_empty(), "reset-password printed a Setup password:\n{out}");
    assert_ne!(first, second, "a new password was issued");
    let hash_after = install.database_bytes();
    assert_ne!(
        hash_before,
        install.password_hash(),
        "the Password hash changed in the database"
    );
    assert!(
        !contains_bytes(&hash_after, second.as_bytes()),
        "the database must not hold the new Setup password as it was shown"
    );
    assert!(
        contains_bytes(&hash_after, b"$2y$"),
        "the new Password is stored as a bcrypt hash"
    );

    // The new Setup password opens the data key `reset-password` sealed.
    // Read the install's own database for it, as `init_fresh` does, and
    // open the key with the password that was printed.
    let (sealed, salt) = tokio::runtime::Runtime::new().unwrap().block_on(async {
        let manager = laravel::db::DatabaseManager::new(
            &laravel::config::database::Database::default(),
            install.program_folder().clone(),
        );
        let connection = manager
            .connect(laravel::config::database::ConnectionConfig::sqlite(
                laravel::config::database::SqliteOptions::new()
                    .filename(install.program_folder().join("data").join("qgateway.sqlite"))
                    .read_only(true),
            ))
            .expect("open the install's database to read the vault back");
        let kind = "data_key";
        let row = connection
            .query("SELECT sealed, salt FROM secrets WHERE kind = ?")
            .bind(kind)
            .select_one()
            .await
            .unwrap()
            .expect("reset-password stored a wrapped data key");
        (
            row.try_get::<String>("sealed").unwrap(),
            row.try_get::<Vec<u8>>("salt").unwrap(),
        )
    });
    assert!(
        !contains_bytes(sealed.as_bytes(), second.as_bytes()),
        "the stored seal does not hold the new Setup password"
    );
    // Deriving and opening is pure CPU, so no runtime is needed here.
    let opened_with = app::vault::WrappedKey::from_stored(sealed, salt, (&app::vault::cost()).into())
        .map(|wrapped| app::vault::open(&wrapped, second.as_bytes()).is_some())
        .expect("the stored cost is one Argon2 accepts");
    assert!(
        opened_with,
        "the new Setup password opens the data key reset-password sealed"
    );

    // A Backup is a file in the Data folder, named with the Version.
    let (ok, out, err) = install.run(&["backup", "--data-dir", "data"]);
    assert!(ok, "backup failed:\n{out}\n{err}");
    let backups = install.program_folder().join("data").join("backups");
    let made: Vec<_> = std::fs::read_dir(&backups)
        .unwrap()
        .map(|entry| entry.unwrap())
        .collect();
    assert_eq!(made.len(), 1, "one Backup was written");
    let backup = &made[0];
    assert!(
        backup
            .file_name()
            .to_string_lossy()
            .starts_with(env!("CARGO_PKG_VERSION")),
        "the Backup is named with the Version: {}",
        backup.file_name().to_string_lossy()
    );
    let bytes = std::fs::read(backup.path()).unwrap();
    assert!(!bytes.is_empty(), "the Backup is not empty");
    assert!(
        contains_bytes(&bytes, b"SQLite format 3"),
        "the Backup is a SQLite database"
    );

    // A second Backup is a second file: one is never written over. The
    // name has seconds in it, so a moment apart.
    std::thread::sleep(Duration::from_secs(1));
    let (ok, out, err) = install.run(&["backup", "--data-dir", "data"]);
    assert!(ok, "the second backup failed:\n{out}\n{err}");
    let made: Vec<_> = std::fs::read_dir(&backups)
        .unwrap()
        .map(|entry| entry.unwrap())
        .collect();
    assert_eq!(made.len(), 2, "a second Backup is a second file");

    let _ = std::fs::remove_dir_all(&install.root);
}

/// The ask: without the flag, `reset-password` says what it will do and
/// takes an answer. A "no" changes nothing at all — not the Password, not
/// the sealed key — and reports that nothing was changed.
#[test]
fn reset_password_asks_and_a_no_changes_nothing() {
    let install = Install::new("asking");

    let (ok, out, err) = install.run(&["init", "--data-dir", "data"]);
    assert!(ok, "init failed:\n{out}\n{err}");
    let hash_before = install.password_hash();

    // The command is given "n" on its stdin. Its stdout and stderr are
    // captured to files by the runner, so a prompt cannot hang this test.
    let (ok, out, err) = install.run_with_stdin(&["reset-password", "--data-dir", "data"], "n\n");
    assert!(ok, "a declined reset is not an error:\n{out}\n{err}");
    assert!(
        err.contains("Nothing was changed") || out.contains("Nothing was changed"),
        "it says so:\n{out}\n{err}"
    );
    assert_eq!(
        install.password_hash(),
        hash_before,
        "a no changes nothing: the Owner's Password hash is the same"
    );

    let _ = std::fs::remove_dir_all(&install.root);
}

/// Both commands refuse while a Host is running: the Host is the only
/// writer of the database.
#[test]
fn reset_password_and_backup_refuse_while_the_host_is_running() {
    let install = Install::new("refusing");

    let (ok, out, err) = install.run(&["init", "--data-dir", "data"]);
    assert!(ok, "init failed:\n{out}\n{err}");

    // A fake Host answers at the address the pid file names.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        listener.set_nonblocking(true).unwrap();
        loop {
            match finished.try_recv() {
                Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut buffer = [0u8; 1024];
                    let _ = stream.read(&mut buffer);
                    let reply = "HTTP/1.0 200 OK\r\nX-Qgateway-Host: 1\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(reply.as_bytes());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
    let pid_file = install.program_folder().join("data").join("qgateway.pid");
    std::fs::write(&pid_file, format!("{}\n{address}\n0:0\n", std::process::id())).unwrap();

    let (ok, _, err) = install.run(&["reset-password", "--data-dir", "data"]);
    assert!(!ok, "reset-password must refuse while a Host runs");
    assert!(err.contains("Stop it first"), "{err}");

    let (ok, _, err) = install.run(&["backup", "--data-dir", "data"]);
    assert!(!ok, "backup must refuse while a Host runs");
    assert!(err.contains("Stop it first"), "{err}");

    let _ = done.send(());
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&install.root);
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}
