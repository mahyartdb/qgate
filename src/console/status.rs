use laravel::console::{Console, command};

use crate::host::{PidFileError, Probe, RunningHost, Stopped, data_folder, process};

/// What `status` and `stop` found when they looked.
pub enum Found {
    /// A Qgateway Host answered at the address in the pid file.
    Host(RunningHost),
    /// The pid file cannot be trusted and was removed, with the reason.
    NoHost(String),
}

/// Read the pid file and ask whether a Host is there.
///
/// The address is the truth and the pid is a hint. A file whose address
/// does not answer is stale and is removed. A file whose address answers
/// but is not Qgateway is left alone: the pid may belong to a program a
/// person wants to find.
pub fn find(data_dir: &std::path::Path) -> Found {
    let host = match RunningHost::read(data_dir) {
        Ok(host) => host,
        Err(PidFileError::Missing) => {
            return Found::NoHost("Qgateway is not running.".to_owned());
        }
        Err(PidFileError::Unreadable(why)) => {
            RunningHost::remove(data_dir);
            return Found::NoHost(format!(
                "The pid file was unreadable ({why}) and has been removed.\n  \
                 Qgateway is not running."
            ));
        }
    };

    match Probe::ask(&host.address) {
        Probe::Host => Found::Host(host),
        Probe::Closed => {
            RunningHost::remove(data_dir);
            Found::NoHost(format!(
                "Qgateway is not running. The pid file was stale (pid {}, nothing answers at {}) \
                 and has been removed.",
                host.pid, host.address
            ))
        }
        Probe::Stranger => Found::NoHost(format!(
            "Qgateway is not running. Something that is not Qgateway is listening at {} \
             (pid {} in the pid file), so the file was left in place.",
            host.address, host.pid
        )),
    }
}

/// Report whether Qgateway is running, and where.
///
/// Exits 0 when a Host answered and 2 when one did not, so a script can
/// ask without parsing the words. stdout carries the result only; every
/// hint goes to stderr.
#[command("status")]
pub async fn status(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME")]
    data_dir: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let data = match data_folder(&data_dir) {
        Ok(data) => data,
        Err(error) => {
            console.error(format!("qgateway status: {error}"));
            return Ok(2);
        }
    };
    match find(&data) {
        Found::Host(host) => {
            console.line(format!("Qgateway is running: pid {}", host.pid));
            console.line(format!("  Address: http://{}", host.address));
            console.error("  Stop it with: qgateway stop");
            Ok(0)
        }
        Found::NoHost(message) => {
            console.error(format!("{message}\n  Start it with: qgateway start"));
            Ok(2)
        }
    }
}

/// Stop the Host recorded in `data_dir`, if one is running, and wait until its
/// loopback port closes (up to 10 seconds).
///
/// Shared by `qgateway stop` and `qgateway restart`.
pub async fn stop_host(data_dir: &std::path::Path, console: &mut Console) -> laravel::Result<u8> {
    let host = match find(data_dir) {
        Found::Host(host) => host,
        Found::NoHost(message) => {
            console.error(format!(
                "{message}\n  There is nothing to stop. Start it with: qgateway start"
            ));
            return Ok(2);
        }
    };

    let pid = host.pid;
    if process::NOT_BUILT_ON {
        console.error(format!(
            "Qgateway is running (pid {pid}), but qgateway stop is not built for this system yet. \
             Nothing was stopped. End the process from your process list or activity monitor \
             instead."
        ));
        return Ok(3);
    }

    match process::stop(pid, &host.started) {
        Stopped::Yes => {
            console.line(format!("Qgateway (pid {pid}) is stopping."));
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            console.error("  It finishes the requests it is serving first.");
            #[cfg(windows)]
            console.error(
                "  On Windows a Host has no console and cannot be asked to stop gently: \
                           it was ended, and a request in flight was cut off.",
            );

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                if Probe::ask(&host.address) == Probe::Closed {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Ok(0)
        }
        Stopped::AlreadyGone => {
            console.error(format!(
                "Qgateway is not running. The process with pid {pid} has already ended, \
                 and the pid file was stale.\n  \
                 Nothing was stopped. Start it with: qgateway start"
            ));
            RunningHost::remove(data_dir);
            Ok(2)
        }
        Stopped::Reused => {
            console.error(format!(
                "Qgateway is not running, and it was not stopped: pid {pid} now belongs to \
                 another program, so it was left alone.\n  \
                 The pid file was stale and has been removed."
            ));
            RunningHost::remove(data_dir);
            Ok(2)
        }
    }
}

/// Ask the running Host to stop.
///
/// How depends on the system, and the difference is not hidden:
///
/// - On Linux `stop` sends `SIGTERM`, and the Host shuts down gracefully:
///   requests in flight get the server's shutdown timeout to finish.
/// - On Windows a process with no console cannot be sent a signal, and
///   `start` gives the Host none. So `stop` ends the process. Requests in
///   flight are cut off.
/// - On macOS neither is built yet, and `stop` says so.
///
/// Either way it ends only the process that was recorded, never one that
/// has merely been given the same pid since.
///
/// The pid file is left in place. The Host may take a few seconds to
/// finish, and `status` reports it running until it has; after that
/// `status` finds the file stale and removes it.
#[command("stop")]
pub async fn stop(
    /// The name of the Data folder, beside the program.
    #[arg(long, value_name = "NAME")]
    data_dir: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let data = match data_folder(&data_dir) {
        Ok(data) => data,
        Err(error) => {
            console.error(format!("qgateway stop: {error}"));
            return Ok(2);
        }
    };
    stop_host(&data, console).await
}
