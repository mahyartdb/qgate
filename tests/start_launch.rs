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
//! - A relative `--data-dir` must mean the folder the person stood in,
//!   even though `start` moves to the program folder to read its settings.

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

#[test]
fn start_output_ends_while_the_host_runs_and_the_port_comes_from_the_env_beside_the_program() {
    // A port the framework would never choose on its own: its default is 8000.
    let install = Install::new("absolute", 8797);
    let data = install.root.join("data");
    let data = data.to_string_lossy().into_owned();

    let mut launcher = install
        .command(&["start", "--data-dir", &data], &install.root)
        .spawn()
        .unwrap();
    let mut stdout = read_on_its_own_thread(launcher.stdout.take().unwrap());
    let mut stderr = read_on_its_own_thread(launcher.stderr.take().unwrap());

    let status = launcher.wait().unwrap();
    // The Host is running now. Its output must end while it runs, so this
    // wait is bounded and the Host is not stopped until it is over.
    let out = stdout.ended_within(OUTPUT_LIMIT);
    let err = stderr.ended_within(OUTPUT_LIMIT);
    let host_running = install.running(&data);

    let stopped = install.stop(&data);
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
        out.contains("Qgateway is running at http://127.0.0.1:8797"),
        "`start` did not use the port in the program's `.env`:\n{out}"
    );
    assert!(stopped, "`stop` did not end the Host this test started:\n{err}");
}

#[test]
fn a_relative_data_folder_is_where_the_person_stood_not_beside_the_program() {
    let install = Install::new("relative", 8799);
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
    let where_they_stood = stood_in.join("qgdata").is_dir();
    let beside_the_program = install.root.join("program").join("qgdata").exists();

    // Stop the Host wherever `start` put it. If it put it in the wrong
    // place, `stop` above looked in the right one and found nothing, and
    // a failing test would leave a Host running.
    let gone = install.stop_whatever_is_running("qgdata");
    let _ = std::fs::remove_dir_all(&install.root);

    assert!(started.status.success(), "`start` did not exit cleanly:\n{out}");
    // Said directly, so the test's name is what it checks.
    assert!(
        where_they_stood,
        "the Data folder is not in the folder the person stood in. `start` said:\n{out}"
    );
    assert!(
        !beside_the_program,
        "the Data folder was put beside the program instead"
    );
    assert!(
        seen.status.success(),
        "`status` with the same relative path, from the same folder, does not find the Host:\n{}",
        String::from_utf8_lossy(&seen.stderr)
    );
    assert!(
        stopped.status.success(),
        "`stop` with the same relative path did not stop it"
    );
    assert!(gone, "the Host is still running after `stop`");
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
}

impl Install {
    /// A fresh install under a folder of this test's own, since tests run
    /// side by side, on a port of its own.
    fn new(name: &str, port: u16) -> Self {
        let root = std::env::temp_dir().join(format!("qgateway-launch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("program").join("storage").join("app")).unwrap();
        copy_folder(Path::new(env!("CARGO_MANIFEST_DIR")).join("public"), &root, "public");
        copy_folder(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources"),
            &root,
            "resources",
        );
        std::fs::copy(env!("CARGO_BIN_EXE_qgate"), root.join("program").join(binary_name())).unwrap();
        // The settings `qgateway init` writes. The key is a fresh one:
        // nothing here copies the real `.env`.
        std::fs::write(root.join("program").join(".env"), boot_env(port)).unwrap();
        Self { root }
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
    /// folder with an absolute path.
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
    /// relative `--data-dir` may have put its pid file: where the person
    /// stood, or beside the program. Says whether any is still running.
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
         DATABASE_URL=sqlite://storage/app/database.sqlite?mode=rwc&journal_mode=wal&synchronous=normal\n\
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
