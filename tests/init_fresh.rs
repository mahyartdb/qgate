//! `qgateway init`, run as a person runs it: the real binary, in a folder
//! that holds nothing but the program.
//!
//! A fresh install has no `.env`, no database and no tables. `init` is the
//! first command a person runs, so it must work there: it cannot depend on
//! any setting having been read. Everything it needs it works out itself.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The test runs the binary from a folder of its own, since tests run side
/// by side.
struct Install {
    root: PathBuf,
}

impl Install {
    /// A folder holding only the program: no `.env`, no storage, no data.
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("qgateway-init-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_qgate"), root.join(binary_name())).unwrap();
        Self { root }
    }

    fn command(&self, arguments: &[&str], from: &Path) -> Command {
        let mut command = Command::new(self.root.join(binary_name()));
        command
            .args(arguments)
            .current_dir(from)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

fn binary_name() -> String {
    if cfg!(windows) { "qgate.exe" } else { "qgate" }.to_owned()
}

#[test]
fn init_setups_up_a_fresh_install_where_there_is_no_env_at_all() {
    let install = Install::new("fresh");
    let ran_in = install.root.join("ran-here");
    std::fs::create_dir_all(&ran_in).unwrap();

    let run = install
        .command(&["init", "--data-dir", "data"], &ran_in)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&run.stderr).into_owned();

    let setup_password = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Setup password: "))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();

    assert!(
        run.status.success(),
        "init failed on a fresh install.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !setup_password.is_empty(),
        "init prints a Setup password. stdout:\n{stdout}"
    );

    // The `.env` beside the program, and the Data folder beside it. The
    // person stands wherever they like; `init` puts both beside the
    // program.
    let env = install.root.join(".env");
    assert!(
        env.is_file(),
        "init wrote the `.env` beside the program. stderr:\n{stderr}"
    );
    assert!(
        install.root.join("data").is_dir(),
        "init created the Data folder beside the program"
    );
    let written = std::fs::read_to_string(&env).unwrap();
    assert!(written.contains("APP_ENV=production"), "{written}");
    assert!(written.contains("APP_DEBUG=false"), "{written}");

    // The database the written `.env` names holds the Owner, and the
    // password in it is not the password that was shown, but a bcrypt
    // hash of it.
    let database = database_from(&written, &install.root);
    assert!(database.is_file(), "init created the database it wrote into the `.env`");
    let contents = std::fs::read(&database).unwrap();
    assert!(
        !contains_bytes(&contents, setup_password.as_bytes()),
        "the database must not hold the Setup password as it was shown"
    );
    assert!(
        contains_bytes(&contents, b"$2y$"),
        "the Setup password is stored as a bcrypt hash"
    );

    // A second `init` for the same install is refused: the `.env` is there
    // now, and the Owner exists. Nothing changes.
    let second = install
        .command(&["init", "--data-dir", "data"], &ran_in)
        .output()
        .unwrap();
    assert!(
        !second.status.success(),
        "a second init is refused. stdout:\n{}",
        String::from_utf8_lossy(&second.stdout)
    );

    // The refusal `init` makes before anything else: a `.env` that exists
    // is never overwritten, because it holds `APP_KEY`.
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("APP_KEY"),
        "the refusal names APP_KEY:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let _ = std::fs::remove_dir_all(&install.root);
}

/// The file the `.env`'s `DATABASE_URL` names, resolved the way the
/// framework does: from the folder the `.env` sits in.
fn database_from(env: &str, base: &Path) -> PathBuf {
    let url = env
        .lines()
        .find_map(|line| line.strip_prefix("DATABASE_URL=sqlite://"))
        .expect("the boot .env names a sqlite database");
    let filename = url.split('?').next().unwrap();
    let database = base.join(filename);
    // The parent folders the URL may name.
    if let Some(parent) = database.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    database
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}
