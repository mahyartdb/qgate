//! Reading when a process started, and signalling or ending a process
//! that this one did not start.
//!
//! `std` can stop only a `Child` it spawned. `qgateway stop` runs in a
//! different process from the Host, so it needs the operating system's
//! own calls. They live here and nowhere else.

/// Whether `start` and `stop` are built for this system.
///
/// Both read when a process started. A pid is a number the operating
/// system hands out again, and without that reading `stop` could signal
/// whichever process has an old one now. Windows, Linux and macOS are
/// built; anywhere else both commands refuse.
pub const NOT_BUILT_ON: bool = cfg!(not(any(windows, target_os = "linux", target_os = "macos")));

/// When the process with this pid started, in the operating system's own
/// units. Compared for equality only; never shown to a person. `None`
/// when nothing has the pid, or the process has exited.
pub fn started(pid: u32) -> Option<String> {
    platform::started(pid)
}

/// What `stop` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// The process was asked to stop, or ended. It may still be finishing.
    Yes,
    /// Nothing has that pid any more.
    AlreadyGone,
    /// A process has the pid but did not start when the recorded one did.
    /// It was left alone.
    Reused,
}

/// Stop the process with this pid, only if it started when `started` says.
pub fn stop(pid: u32, started: &str) -> Stopped {
    match platform::started(pid) {
        None => Stopped::AlreadyGone,
        Some(live) if live.as_str() != started => Stopped::Reused,
        Some(_) => {
            platform::end(pid);
            Stopped::Yes
        }
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        TerminateProcess,
    };

    /// `GetExitCodeProcess` returns this while a process is still running.
    /// It is `STATUS_PENDING`. A process that really exits with this code
    /// cannot be told apart, and is read as still running.
    const STILL_ACTIVE: u32 = 259;

    pub fn started(pid: u32) -> Option<String> {
        // SAFETY: `process` is checked for null before use and closed on
        // every path after it. Each pointer is to a local value of the
        // type the call asks for.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut created = zeroed_time();
            let mut exit = zeroed_time();
            let mut kernel = zeroed_time();
            let mut user = zeroed_time();
            let times = GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user);
            let mut code: u32 = 0;
            let state = GetExitCodeProcess(process, &mut code);
            CloseHandle(process);
            // A handle outlives the process it was opened on while anyone
            // still holds one, and `GetProcessTimes` answers for a dead
            // process just the same. Only the exit code says it has gone.
            if times == 0 || state == 0 || code != STILL_ACTIVE {
                return None;
            }
            Some(format!("{}:{}", created.dwHighDateTime, created.dwLowDateTime))
        }
    }

    /// Windows has no signal to send a process that has no console, so
    /// this ends the process. Requests in flight are cut off.
    pub fn end(pid: u32) {
        // SAFETY: `process` is checked for null before use and closed on
        // every path after it.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return;
            }
            TerminateProcess(process, 1);
            CloseHandle(process);
        }
    }

    fn zeroed_time() -> FILETIME {
        FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    pub fn started(pid: u32) -> Option<String> {
        super::read_start_time(pid)
    }

    /// The signal the framework's `serve` shuts down on, gracefully.
    pub fn end(pid: u32) {
        // SAFETY: `kill` reads only its two integer arguments.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
}

#[cfg(target_os = "macos")]
fn read_start_time(pid: u32) -> Option<String> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a local value of the size the call asks for.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int,
        )
    };
    // Nothing has the pid when the call reads nothing. A process that has
    // exited but not been waited for still answers, as a zombie.
    if read as usize != std::mem::size_of::<libc::proc_bsdinfo>() || info.pbi_status == libc::SZOMB {
        return None;
    }
    Some(format!("{}:{}", info.pbi_start_tvsec, info.pbi_start_tvusec))
}

#[cfg(target_os = "linux")]
fn read_start_time(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field (2), the executable's name, sits in parentheses and may hold
    // spaces and parentheses of its own, so every field after it is
    // counted from the last ')'.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let state = fields.next()?;
    // A process that has exited but not been waited for keeps its entry.
    if matches!(state, "Z" | "X" | "x") {
        return None;
    }
    // (3) state is the first field after the name, so (22) starttime is
    // the nineteenth after it.
    fields.nth(18).map(str::to_owned)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    pub fn started(pid: u32) -> Option<String> {
        let _ = pid;
        None
    }

    pub fn end(pid: u32) {
        let _ = pid;
    }
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn a_running_process_has_a_start_time_that_does_not_change() {
        let first = started(std::process::id()).expect("this process is running");
        let second = started(std::process::id()).expect("and still is");

        assert_eq!(first, second, "a process's start time is stable");

        // Growing the address space must not look like a different process:
        // /proc/<pid>/stat lists vsize right after starttime.
        let mut grown = vec![0_u8; 64 * 1024 * 1024];
        grown[0] = 1;
        let last = grown.len() - 1;
        grown[last] = 2;
        std::hint::black_box(&grown);
        let third = started(std::process::id()).expect("this process is still running");
        assert_eq!(first, third, "a process's start time is unchanged as its memory grows");
    }

    #[cfg(windows)]
    #[test]
    fn a_pid_nothing_has_is_not_a_process() {
        // The idle process on Windows holds pid 0 and cannot be opened.
        assert_eq!(started(0), None);
    }

    /// A child that sits there until something ends it.
    #[cfg(windows)]
    fn a_sleeping_child() -> std::process::Child {
        // `pause` returns at once when its input is at EOF, so its input
        // is a pipe, held open by the `Child` this returns.
        Command::new("cmd")
            .args(["/C", "pause"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn a_sleeping_child() -> std::process::Child {
        Command::new("sleep").arg("30").spawn().unwrap()
    }

    /// Poll until nothing has the pid, or the deadline passes.
    fn gone_by(pid: u32, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if started(pid).is_none() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn stop_ends_a_process_that_is_the_one_recorded() {
        let mut child = a_sleeping_child();
        let recorded = started(child.id()).expect("the child is running");

        let result = stop(child.id(), &recorded);
        let ended = gone_by(child.id(), Duration::from_secs(5));
        // Reap it, whether or not `stop` ended it.
        let _ = child.kill();
        let _ = child.wait();

        assert_eq!(result, Stopped::Yes);
        assert!(ended, "the recorded process was ended");
    }

    /// The guard `stop` exists for. A pid is only a number, and the
    /// operating system hands numbers out again. `stop` must never signal
    /// a process that merely has the same number as the Host it read about.
    #[test]
    fn a_reused_pid_is_left_alone() {
        // This process is live, but it did not start at "0:0".
        assert_eq!(
            stop(std::process::id(), "0:0"),
            Stopped::Reused,
            "a live process with the pid and another start time is not touched"
        );
        // This test is still running, so it was not ended.
    }

    #[test]
    fn stop_on_a_process_that_is_already_gone_says_so() {
        let mut child = a_sleeping_child();
        let recorded = started(child.id()).expect("the child is running");
        child.kill().unwrap();
        child.wait().unwrap();

        assert_eq!(stop(child.id(), &recorded), Stopped::AlreadyGone);
    }

    /// A process that has exited but not been waited for still has its
    /// pid. It is not the recorded Host any more, so it reads as gone.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_process_that_has_exited_but_is_not_reaped_reads_as_gone() {
        let mut child = a_sleeping_child();
        assert!(started(child.id()).is_some(), "the child is running");
        child.kill().unwrap();
        // Not `wait`ed: the pid stays held, as a zombie, until the end.
        let dead = gone_by(child.id(), Duration::from_secs(5));
        let _ = child.wait();

        assert!(dead, "a killed but unreaped process reads as gone");
    }
}

/// Where `start` and `stop` are not built, they must say so and do nothing.
#[cfg(all(test, not(any(windows, target_os = "linux", target_os = "macos"))))]
mod not_built {
    #[test]
    fn nothing_reads_as_started_so_nothing_is_stopped() {
        assert!(super::NOT_BUILT_ON);
        assert_eq!(super::started(std::process::id()), None);
        assert_eq!(super::stop(std::process::id(), "0:0"), super::Stopped::AlreadyGone);
    }
}
