//! `qgateway start`, run as a program would run it: the real binary, from a
//! folder that is not the program's, with its output captured.
//!
//! Three things can only be seen from outside the launcher:
//!
//! - Its output must end when `start` returns. Windows gives a new process
//!   every inheritable handle of its parent, and the pipe a script reads
//!   through is one of them. A Host that kept it would hang every script
//!   and CI step until the Host stopped.
//! - It must read the port from the `.env` beside the program. The
//!   framework reads `.env` from the current directory, so a `start` run
//!   from anywhere else would use the default port and no key.
//! - The Data folder must be the same one `init` made, wherever the
//!   command is run from: `--data-dir` is a folder name beside the
//!   program, so the person can stand anywhere.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long the output of `start` is given to reach its end while the
/// Host is running. The launcher needs well under a second. A Host that
/// held the pipes would never let them end.
const OUTPUT_LIMIT: Duration = Duration::from_secs(3);

/// How long `stop` is given to end the Host. A failing run must still
/// finish, and must still leave no Host behind.
const STOP_LIMIT: Duration = Duration::from_secs(20);

/// A free loopback port so a test never collides with another program on this
/// machine (the framework's own default is 8000).
fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

#[test]
fn start_output_ends_while_the_host_runs_and_the_port_comes_from_the_env_beside_the_program() {
    let install = Install::new("absolute");
    let port = install.port();
    let data = "data";

    let mut launcher = install
        .command(&["start", "--data-dir", data], &install.root)
        .spawn()
        .unwrap();
    let mut stdout = read_on_its_own_thread(launcher.stdout.take().unwrap());
    let mut stderr = read_on_its_own_thread(launcher.stderr.take().unwrap());

    let status = launcher.wait().unwrap();
    // The Host is running now. Its output must end while it runs, so this
    // wait is bounded and the Host is not stopped until it is over.
    let out = stdout.ended_within(OUTPUT_LIMIT);
    let err = stderr.ended_within(OUTPUT_LIMIT);
    let host_running = install.running(data);

    let stopped = install.stop(data);
    let _ = std::fs::remove_dir_all(&install.root);

    let out = out.unwrap_or_default();
    let err = err.unwrap_or_default();
    assert!(
        status.success(),
        "`start` did not exit cleanly: {status}\nstderr:\n{err}"
    );
    assert!(
        host_running,
        "the Host was not running after `start`, so the rest proves nothing.\nstderr:\n{err}"
    );
    assert!(
        !out.is_empty(),
        "`start`'s stdout did not reach its end within {OUTPUT_LIMIT:?} while the Host was \
         running. A script that runs `qgateway start` hangs until the Host stops."
    );
    assert!(
        out.contains(&format!("Qgateway is running at http://127.0.0.1:{port}")),
        "`start` did not use the port in the program's `.env`:\n{out}"
    );
    assert!(stopped, "`stop` did not end the Host this test started:\n{err}");
}

/// The Data folder is beside the program no matter where the person
/// stands, so `start`, `status` and `stop` all find the same one.
#[test]
fn the_data_folder_is_beside_the_program_from_any_folder_the_person_stands_in() {
    let install = Install::new("anywhere");
    let stood_in = install.root.join("stood-in");
    std::fs::create_dir_all(&stood_in).unwrap();

    let started = install
        .command(&["start", "--data-dir", "qgdata"], &stood_in)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&started.stdout).into_owned();

    let seen = install
        .command(&["status", "--data-dir", "qgdata"], &stood_in)
        .output()
        .unwrap();
    let stopped = install
        .command(&["stop", "--data-dir", "qgdata"], &stood_in)
        .output()
        .unwrap();

    // Look before the scratch folder is removed.
    let beside_the_program = install.root.join("program").join("qgdata").is_dir();
    let where_they_stood = stood_in.join("qgdata").exists();

    // Stop the Host wherever `start` put it. If it put it in the wrong
    // place, `stop` above looked in the right one and found nothing, and
    // a failing test would leave a Host running.
    let gone = install.stop_whatever_is_running("qgdata");
    let _ = std::fs::remove_dir_all(&install.root);

    assert!(started.status.success(), "`start` did not exit cleanly:\n{out}");
    // Said directly, so the test's name is what it checks.
    assert!(
        beside_the_program,
        "the Data folder is not beside the program. `start` said:\n{out}"
    );
    assert!(
        !where_they_stood,
        "the Data folder was put where the person stood instead"
    );
    assert!(
        seen.status.success(),
        "`status` with the same `--data-dir`, from the same folder, does not find the Host:\n{}",
        String::from_utf8_lossy(&seen.stderr)
    );
    assert!(
        stopped.status.success(),
        "`stop` with the same `--data-dir` did not stop it"
    );
    assert!(gone, "the Host is still running after `stop`");
}

/// `--data-dir` with a path in it is refused: the database is named
/// relative to the program folder, so the Data folder cannot be anywhere
/// else.
#[test]
fn a_data_folder_that_is_not_a_name_beside_the_program_is_refused() {
    let install = Install::new("elsewhere");
    let ran_in = install.root.join("stood-in");
    std::fs::create_dir_all(&ran_in).unwrap();

    let absolute = install.root.join("elsewhere");
    for named in [absolute.to_string_lossy().as_ref(), "../elsewhere"] {
        let run = install
            .command(&["start", "--data-dir", named], &ran_in)
            .output()
            .unwrap();
        assert!(
            !run.status.success(),
            "`start --data-dir {named}` was not refused:\n{}",
            String::from_utf8_lossy(&run.stdout)
        );
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("beside the qgateway program"),
            "the refusal says where the Data folder belongs:\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&install.root);
}

/// Something that is not Qgateway may hold the port. `status` must say so
/// rather than call it a Host, or it would send a person to `stop` a
/// stranger's program — and it must leave the pid file alone, because the
/// pid in it may be the only way to find that program.
#[test]
fn an_address_that_answers_but_is_not_qgateway_is_not_a_host() {
    let install = Install::new("stranger");
    let data = "data";
    let data_folder = install.program_folder().join(data);
    std::fs::create_dir_all(&data_folder).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let file = data_folder.join(app::host::PID_FILE);
    std::fs::write(&file, format!("{}\n{address}\n0:0\n", std::process::id())).unwrap();

    let stranger = std::thread::spawn(move || {
        // Accept one connection and close it without speaking HTTP.
        let (_stream, _) = listener.accept().unwrap();
    });

    let seen = install
        .command(&["status", "--data-dir", data], &install.root)
        .output()
        .unwrap();
    stranger.join().unwrap();
    let left_alone = file.exists();
    let _ = std::fs::remove_dir_all(&install.root);

    assert!(
        !seen.status.success(),
        "status does not call a stranger a Host:\n{}",
        String::from_utf8_lossy(&seen.stderr)
    );
    assert!(
        String::from_utf8_lossy(&seen.stderr).contains("not Qgateway"),
        "status names the stranger:\n{}",
        String::from_utf8_lossy(&seen.stderr)
    );
    assert!(
        left_alone,
        "the pid file is left alone: the pid may be the only way to find the stranger"
    );
}

/// Reads one stream on its own thread, so two streams cannot stall each
/// other and so waiting on it can be given a limit.
struct Reader {
    thread: Option<std::thread::JoinHandle<Vec<u8>>>,
}

impl Reader {
    /// The whole stream if it ended within `limit`, else `None`.
    fn ended_within(&mut self, limit: Duration) -> Option<String> {
        let started = Instant::now();
        while !self.thread.as_ref().is_some_and(|thread| thread.is_finished()) {
            if started.elapsed() >= limit {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let bytes = self.thread.take().unwrap().join().unwrap();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn read_on_its_own_thread(mut stream: impl Read + Send + 'static) -> Reader {
    Reader {
        thread: Some(std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })),
    }
}

/// A program folder as a real install has it: the binary beside `.env`,
/// `public` and `resources`. Built under the temp folder, removed by the
/// test that made it.
struct Install {
    root: PathBuf,
    port: u16,
}

impl Install {
    /// A fresh install under a folder of this test's own, since tests run
    /// side by side, on a free port of its own.
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("qgateway-launch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("program")).unwrap();
        copy_folder(Path::new(env!("CARGO_MANIFEST_DIR")).join("public"), &root, "public");
        copy_folder(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources"),
            &root,
            "resources",
        );
        std::fs::copy(env!("CARGO_BIN_EXE_qgate"), root.join("program").join(binary_name())).unwrap();
        // The settings `qgateway init` writes. The key is a fresh one:
        // nothing here copies the real `.env`.
        let port = free_loopback_port();
        std::fs::write(root.join("program").join(".env"), boot_env(port)).unwrap();
        Self { root, port }
    }

    fn port(&self) -> u16 {
        self.port
    }

    /// The folder the program file sits in: where `--data-dir` resolves.
    fn program_folder(&self) -> PathBuf {
        self.root.join("program")
    }

    /// A command of the installed program, run from `from`.
    fn command(&self, arguments: &[&str], from: &Path) -> Command {
        let mut command = Command::new(self.root.join("program").join(binary_name()));
        command
            .args(arguments)
            .current_dir(from)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Whether `qgateway status` reports a Host, asked from the program's
    /// folder with the Data folder's name.
    fn running(&self, data: &str) -> bool {
        self.command(&["status", "--data-dir", data], &self.root)
            .output()
            .unwrap()
            .status
            .success()
    }

    /// Stop the Host at this Data folder if one answers there, then wait,
    /// no longer than `STOP_LIMIT`, for none to. Says whether any is left.
    ///
    /// The exit code of `stop` is not the answer. After it has accepted a
    /// stop the Host takes a moment to go, and a second `stop` in that
    /// moment finds nothing answering and exits 2, which is not a failure.
    fn stop(&self, data: &str) -> bool {
        let _ = self
            .command(&["stop", "--data-dir", data], &self.root)
            .output()
            .unwrap();
        self.wait_until_not_running(data)
    }

    /// Wait, no longer than `STOP_LIMIT`, for `status` to stop reporting
    /// a Host at this Data folder.
    fn wait_until_not_running(&self, data: &str) -> bool {
        let deadline = Instant::now() + STOP_LIMIT;
        while self.running(data) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    /// Make sure no Host this install started is left running, wherever a
    /// Data folder may have been put. Says whether any is still running.
    fn stop_whatever_is_running(&self, name: &str) -> bool {
        let mut none_left = true;
        for folder in [
            self.root.join("stood-in").join(name),
            self.root.join("program").join(name),
        ] {
            let data = folder.to_string_lossy().into_owned();
            if folder.join("qgateway.pid").is_file() && self.running(&data) {
                none_left &= self.stop(&data);
            }
        }
        none_left
    }
}

/// The boot settings `qgateway init` writes (`src/console/init.rs`), on
/// `port`, with paths the Host can create.
fn boot_env(port: u16) -> String {
    let key = laravel::crypt::Encrypter::generate_key(laravel::crypt::Cipher::Aes256Gcm);
    format!(
        "APP_NAME=Qgateway\n\
         APP_ENV=production\n\
         APP_KEY={key}\n\
         APP_CIPHER=AES-256-GCM\n\
         APP_DEBUG=false\n\
         APP_URL=http://127.0.0.1:{port}\n\
         SERVER_HOST=127.0.0.1\n\
         SERVER_PORT={port}\n\
         LOG_CHANNEL=stderr\n\
         LOG_LEVEL=info\n\
         DB_CONNECTION=sqlite\n\
         DATABASE_URL=sqlite://data/qgateway.sqlite?mode=rwc&journal_mode=wal&synchronous=normal\n\
         SESSION_DRIVER=database\n\
         SESSION_TABLE=sessions\n\
         CACHE_STORE=database\n\
         QUEUE_CONNECTION=database\n"
    )
}

fn binary_name() -> String {
    if cfg!(windows) { "qgate.exe" } else { "qgate" }.to_owned()
}

/// Copy a folder of the repository into the scratch program folder.
fn copy_folder(from: PathBuf, root: &Path, name: &str) {
    let to = root.join("program").join(name);
    std::fs::create_dir_all(&to).unwrap();
    for entry in std::fs::read_dir(&from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            copy_folder(
                entry.path(),
                root,
                &format!("{}/{}", name, entry.file_name().to_string_lossy()),
            );
        } else {
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}
