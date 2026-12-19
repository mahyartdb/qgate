use std::path::{Path, PathBuf};

use laravel::console::{Console, command};

use crate::console::init::DATABASE_FILE;
use crate::console::status::{self, Found};
use crate::host::{Probe, RunningHost, data_folder, process, program_folder};

/// How long `start` waits for the Host to answer before giving up.
const READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// How often `start` asks the Host whether it is up yet.
const READY_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Outcome returned by [`launch`] once the Host process is ready and recorded.
#[derive(Debug, Clone)]
pub struct LaunchedHost {
    pub pid: u32,
    pub address: String,
    pub log_path: PathBuf,
}

/// Launch the detached Host process for `data_dir` on `port`, wait for
/// `/__qgateway`, and record the pid file.
///
/// Shared by `qgateway start` and `qgateway restart`.
pub async fn launch(program: &Path, data: &Path, port: u16) -> Result<LaunchedHost, (u8, String)> {
    let address = format!("127.0.0.1:{port}");

    // A check so the common case gets a clear message. It does not close
    // the race: the port can be taken between this bind and the Host's.
    // The Host reports that itself, and the wait below then times out.
    if let Err(error) = std::net::TcpListener::bind(&address) {
        return Err((
            2,
            format!(
                "qgateway start: cannot bind {address}: the address is already in use ({error}).\n  \
                 Another program holds that port. Qgateway did not stop it.\n  \
                 Fix one of:\n    \
                 qgateway start --port <n>   use another port\n    \
                 stop the program holding the port, then run qgateway start again"
            ),
        ));
    }

    if let Err(error) = std::fs::create_dir_all(data) {
        return Err((2, format!("cannot create the Data folder {}: {error}", data.display())));
    }

    // The framework reads `.env` from the folder a process starts in. A
    // Host started anywhere else comes up with no key and no database,
    // and still answers the probe, so it would be called running.
    if !program.join(".env").is_file() {
        return Err((
            2,
            format!(
                "qgateway start: there is no `.env` beside the qgateway program ({}). \
                 The Host would have no key and no database, so nothing was started.\n  \
                 Set the program up first: qgateway init --data-dir data",
                program.display()
            ),
        ));
    }

    // C11: refuse to launch if the database on disk was written by a newer
    // Qgateway Version than this binary, naming the latest Backup to restore.
    let database = data.join(DATABASE_FILE);
    if database.is_file() {
        let backups = data.join("backups");
        if let Err(reason) =
            crate::console::backup::check_database_version(&database, &backups, env!("CARGO_PKG_VERSION")).await
        {
            return Err((2, format!("qgateway start: {reason}")));
        }
    }

    let log = match create_log(data) {
        Ok(log) => log,
        Err(error) => return Err((2, format!("cannot create the log file: {error}"))),
    };
    let errors = match log.try_clone() {
        Ok(errors) => errors,
        Err(error) => return Err((2, format!("cannot open the log file: {error}"))),
    };

    let mut command = std::process::Command::new(std::env::current_exe().map_err(|error| (3, error.to_string()))?);
    command
        .arg("serve")
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        // The Host answers only the host named in APP_URL (in production
        // it refuses others with a 400), and `.env` names whichever port
        // it was written for. Tell it the address it was given, so the
        // probe, `status` and `stop` are recognised when they ask.
        .env("APP_URL", format!("http://{address}"))
        .current_dir(program)
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(errors))
        .stdin(std::process::Stdio::null());
    detach(&mut command);

    let mut child = match without_our_output(|| command.spawn()) {
        Ok(child) => child,
        Err(error) => return Err((2, format!("cannot launch the Host: {error}"))),
    };

    // Read the start time while the child handle is held: a process can
    // be opened reliably then. `stop` will end a process only if what it
    // reads matches this, so it is never invented.
    let started = match process::started(child.id()) {
        Some(started) => started,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err((
                2,
                format!(
                    "cannot read when the started process began (pid {}), so it was stopped again. \
                     Nothing was recorded.",
                    child.id()
                ),
            ));
        }
    };
    let pid = child.id();
    let host = RunningHost::new(pid, &address, started);

    if !wait_until_ready(&address).await {
        // A Host that never answered is serving nothing, so there are no
        // requests to let finish. End it here rather than leave a process
        // running that no pid file names and `stop` cannot reach.
        let _ = child.kill();
        let _ = child.wait();
        return Err((
            3,
            format!(
                "qgateway start: the Host did not answer at http://{address} within {} seconds, \
                 and has been stopped.\n  \
                 Its log is at {}",
                READY_TIMEOUT.as_secs(),
                data.join("qgateway.log").display()
            ),
        ));
    }

    if let Err(error) = host.write(data) {
        return Err((
            3,
            format!(
                "Qgateway is running at http://{address} but its pid file cannot be written: {error}.\n  \
                 Stop it from the process list: it is pid {pid}."
            ),
        ));
    }

    Ok(LaunchedHost {
        pid,
        address,
        log_path: data.join("qgateway.log"),
    })
}

/// Start Qgateway in the background and return.
///
/// Launches the server as a separate process that outlives the terminal,
/// waits until it answers, writes the pid file, and prints the address
/// and how to stop. Prints no secret.
///
/// Refuses when a Host is already running, and says so when the port is
/// held by something else. It ends only a process it started itself.
#[command("start")]
pub async fn start(
    /// The Data folder for the pid file and the log.
    #[arg(long, value_name = "PATH")]
    data_dir: String,
    /// The port to listen on, instead of the one in `.env`.
    #[arg(long, value_name = "PORT")]
    port: Option<u16>,
    console: &mut Console,
) -> laravel::Result<u8> {
    if process::NOT_BUILT_ON {
        console.error(
            "qgateway start is not built for this system yet. Run `qgateway serve` in its own \
             terminal instead; it is the same Host, in the foreground.",
        );
        return Ok(3);
    }

    let data = match data_folder(&data_dir) {
        Ok(data) => data,
        Err(error) => return failed(console, &error.to_string()),
    };

    if let Found::Host(running) = status::find(&data) {
        console.error(format!(
            "Qgateway is already running: pid {} at http://{}.\n  \
             Stop it first with: qgateway stop",
            running.pid, running.address
        ));

        return Ok(2);
    }

    let port = port.unwrap_or(laravel::config().server.port);
    let program = program_folder()?;

    match launch(&program, &data, port).await {
        Ok(launched) => {
            console.line(format!("Qgateway is running at http://{}", launched.address));
            console.line(format!("  pid:    {}", launched.pid));
            console.line(format!("  log:    {}", launched.log_path.display()));
            console.error("  stop:   qgateway stop\n  status: qgateway status");
            Ok(0)
        }
        Err((code, message)) => {
            console.error(message);
            Ok(code)
        }
    }
}

/// The Host's log file, inside the Data folder.
fn create_log(data: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create(data.join("qgateway.log"))
}

/// Say why `start` could not go on, and give the failed result.
fn failed(console: &mut Console, why: &str) -> laravel::Result<u8> {
    console.error(format!("qgateway start: {why}"));
    Ok(2)
}

/// Let the child outlive this process and its terminal.
fn detach(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS: the Host has no console. CREATE_NEW_PROCESS_GROUP:
        // Ctrl+C in the terminal that ran `start` is not delivered to it.
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::process::CommandExt;
        // A new process group: Ctrl+C in the terminal that ran `start`
        // goes to the terminal's foreground group, not to the Host.
        command.process_group(0);
    }
}

/// Spawn the Host so that it holds none of this process's own output.
///
/// Windows gives a new process every inheritable handle of its parent. A
/// program that runs `qgateway start` reads its output through a pipe, and
/// that pipe is inheritable here because this process inherited it. The
/// Host would keep it open for as long as it ran, and the program would
/// wait forever for output that had ended. So the three standard handles
/// are marked not to be inherited while the Host is spawned, and put back
/// after. The Host's own output is the log file, which `Command` makes
/// inheritable for it.
#[cfg(windows)]
fn without_our_output<T>(spawn: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};

    /// What one standard handle's inherit flag was, so it can be put back.
    struct Was {
        handle: windows_sys::Win32::Foundation::HANDLE,
        inheritable: bool,
    }

    // SAFETY: each handle comes from `GetStdHandle` and is checked for
    // null and for `INVALID_HANDLE_VALUE` before use. The one pointer
    // passed is to a local `u32`, which is what `GetHandleInformation`
    // writes.
    let were: Vec<Was> = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .into_iter()
        .filter_map(|which| unsafe {
            let handle = GetStdHandle(which);
            if handle.is_null() || handle as isize == -1 {
                return None;
            }
            let mut flags: u32 = 0;
            (GetHandleInformation(handle, &mut flags) != 0).then_some(Was {
                handle,
                inheritable: flags & HANDLE_FLAG_INHERIT != 0,
            })
        })
        .collect();

    for was in &were {
        if was.inheritable {
            // SAFETY: `was.handle` was returned by `GetStdHandle` above.
            unsafe { SetHandleInformation(was.handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
    let spawned = spawn();
    for was in &were {
        if was.inheritable {
            // SAFETY: as above.
            unsafe { SetHandleInformation(was.handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        }
    }
    spawned
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn without_our_output<T>(spawn: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    // A process on Unix inherits only the three standard descriptors,
    // and `Command` sets those from `Stdio`.
    spawn()
}

/// Ask the address until it answers as Qgateway or the timeout passes.
async fn wait_until_ready(address: &str) -> bool {
    let deadline = std::time::Instant::now() + READY_TIMEOUT;
    while std::time::Instant::now() < deadline {
        let asked = address.to_owned();
        let answer = tokio::task::spawn_blocking(move || Probe::ask(&asked)).await;
        if let Ok(Probe::Host) = answer {
            return true;
        }
        tokio::time::sleep(READY_POLL).await;
    }
    false
}
