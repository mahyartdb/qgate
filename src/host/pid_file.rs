//! What a Host leaves behind so other commands can find it: one small file
//! in the Data folder, holding its pid, its address and when its process
//! started.

use std::path::{Path, PathBuf};

/// The file a running Host is recorded in and `status`, `stop` and a
/// second `start` read.
pub const PID_FILE: &str = "qgateway.pid";

/// What is recorded about a running Host.
///
/// The address is what `status` trusts to say a Host is there. The start
/// time is what `stop` trusts to end the right process: a pid alone is a
/// number the operating system hands out again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningHost {
    pub pid: u32,
    pub address: String,
    /// When the process started, in the operating system's own units.
    /// Compared for equality only; never shown to a person.
    pub started: String,
}

/// Why the pid file could not be trusted.
#[derive(Debug, PartialEq, Eq)]
pub enum PidFileError {
    /// No file: no Host has started from this Data folder.
    Missing,
    /// The file is there but does not hold a pid, an address and a
    /// start time.
    Unreadable(String),
}

impl std::fmt::Display for PidFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PidFileError::Missing => write!(f, "no pid file"),
            PidFileError::Unreadable(why) => write!(f, "pid file is unreadable: {why}"),
        }
    }
}

impl RunningHost {
    pub fn new(pid: u32, address: impl Into<String>, started: impl Into<String>) -> Self {
        Self {
            pid,
            address: address.into(),
            started: started.into(),
        }
    }

    /// The pid file inside a Data folder.
    pub fn path_in(data_dir: &Path) -> PathBuf {
        data_dir.join(PID_FILE)
    }

    /// Write the file. Called once, by `start`, once the Host answers.
    pub fn write(&self, data_dir: &Path) -> std::io::Result<PathBuf> {
        let path = Self::path_in(data_dir);
        std::fs::write(&path, format!("{}\n{}\n{}\n", self.pid, self.address, self.started))?;
        Ok(path)
    }

    /// Read the file. A blank line, a missing line, or a pid that is not a
    /// number all count as unreadable: the file is either whole or useless.
    /// A file from before the start time was recorded is unreadable too,
    /// because `stop` cannot guard a pid it cannot identify.
    pub fn read(data_dir: &Path) -> Result<Self, PidFileError> {
        let text = std::fs::read_to_string(Self::path_in(data_dir)).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => PidFileError::Missing,
            _ => PidFileError::Unreadable(error.to_string()),
        })?;

        let mut lines = text.lines();
        let pid = lines
            .next()
            .and_then(|line| line.trim().parse::<u32>().ok())
            .ok_or_else(|| PidFileError::Unreadable("first line is not a pid".to_owned()))?;
        let address = lines
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .ok_or_else(|| PidFileError::Unreadable("second line is not an address".to_owned()))?;
        let started = lines
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .ok_or_else(|| PidFileError::Unreadable("third line is not a start time".to_owned()))?;

        Ok(Self::new(pid, address, started))
    }

    /// Remove the file. A missing file is not an error.
    pub fn remove(data_dir: &Path) {
        let _ = std::fs::remove_file(Self::path_in(data_dir));
    }
}

/// Whether something answers at `address` on this machine, and whether
/// that something is a Qgateway Host.
///
/// Three answers, because "nothing there" and "something else is there"
/// ask a person to do different things. The line between them is the
/// connection: before it is accepted there is nothing, and after it is
/// accepted there is something, whatever it goes on to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// A Qgateway Host answered.
    Host,
    /// Something accepted the connection, and it did not say it was
    /// Qgateway: it answered as something else, answered nothing, or
    /// hung up.
    Stranger,
    /// Nothing accepted the connection.
    Closed,
}

impl Probe {
    /// Connect, ask `GET /__qgateway`, and look for Qgateway's own marker.
    ///
    /// Qgateway answers that path itself with a header the framework's
    /// `/up` route cannot carry, because `/up` runs before any middleware.
    /// So a plain health check is not enough to tell Qgateway from any
    /// other program that answers a `200`.
    ///
    /// Uses `std::net` on purpose: this runs in Lifecycle commands, which
    /// must work with no application booted, and it must not depend on the
    /// framework's HTTP client being configured.
    pub fn ask(address: &str) -> Self {
        use std::io::{Read, Write};
        use std::net::{SocketAddr, TcpStream};
        use std::time::Duration;

        let Ok(socket) = address.parse::<SocketAddr>() else {
            return Probe::Closed;
        };
        let Ok(mut stream) = TcpStream::connect_timeout(&socket, Duration::from_millis(500)) else {
            return Probe::Closed;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1000)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(1000)));

        // Something accepted. From here on it is a Host or a stranger;
        // it cannot be nothing.
        let request = format!("GET /__qgateway HTTP/1.0\r\nHost: {address}\r\nConnection: close\r\n\r\n");
        if stream.write_all(request.as_bytes()).is_err() {
            return Probe::Stranger;
        }

        let mut reply = Vec::new();
        // A read that times out or is reset may still have brought the
        // reply. What arrived is all that matters.
        let _ = stream.read_to_end(&mut reply);
        let text = String::from_utf8_lossy(&reply);

        if is_qgateway_reply(&text) {
            Probe::Host
        } else {
            Probe::Stranger
        }
    }
}

/// A Qgateway Host marks its health reply with its own header. Any other
/// program that answers `/up` with a `200` does not.
fn is_qgateway_reply(reply: &str) -> bool {
    let mut lines = reply.lines();
    let status_ok = lines
        .next()
        .is_some_and(|status| status.starts_with("HTTP/1.") && status.contains(" 200"));
    let marked = lines.any(|line| line.to_ascii_lowercase().starts_with("x-qgateway-host:"));
    status_ok && marked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_file_reads_back_the_same() {
        let dir = std::env::temp_dir().join(format!("qgateway-pidfile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let written = RunningHost::new(4242, "127.0.0.1:8000", "132:456");
        written.write(&dir).unwrap();
        let read = RunningHost::read(&dir).unwrap();

        assert_eq!(read, written);
        assert_eq!(read.pid, 4242);
        RunningHost::remove(&dir);
        assert_eq!(RunningHost::read(&dir), Err(PidFileError::Missing));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pid file from before the start time was recorded. `stop` cannot
    /// guard a pid it cannot identify, so the file is refused rather than
    /// trusted.
    #[test]
    fn a_two_line_file_from_an_earlier_version_is_unreadable() {
        let dir = std::env::temp_dir().join(format!("qgateway-pidfile-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(RunningHost::path_in(&dir), "123\n127.0.0.1:8000\n").unwrap();

        assert!(matches!(RunningHost::read(&dir), Err(PidFileError::Unreadable(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_without_an_address_is_unreadable() {
        let dir = std::env::temp_dir().join(format!("qgateway-pidfile-noaddr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(RunningHost::path_in(&dir), "123\n\n").unwrap();

        assert!(matches!(RunningHost::read(&dir), Err(PidFileError::Unreadable(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_with_a_non_numeric_pid_is_unreadable() {
        let dir = std::env::temp_dir().join(format!("qgateway-pidfile-badpid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(RunningHost::path_in(&dir), "abc\n127.0.0.1:1\n").unwrap();

        assert!(matches!(RunningHost::read(&dir), Err(PidFileError::Unreadable(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_marked_200_counts_as_a_host() {
        assert!(is_qgateway_reply("HTTP/1.1 200 OK\r\nX-Qgateway-Host: 1\r\n\r\n"));
        assert!(!is_qgateway_reply("HTTP/1.1 200 OK\r\nServer: nginx\r\n\r\n"));
        assert!(!is_qgateway_reply(
            "HTTP/1.1 404 Not Found\r\nX-Qgateway-Host: 1\r\n\r\n"
        ));
        assert!(!is_qgateway_reply(""));
    }

    #[test]
    fn nothing_answers_a_closed_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        drop(listener);

        assert_eq!(Probe::ask(&address), Probe::Closed);
    }

    /// A program that accepts and says nothing, or hangs up, is a
    /// stranger: something is there, and it is not Qgateway. The probe
    /// must return, bounded, whatever the peer does.
    #[test]
    fn a_peer_that_accepts_and_says_nothing_is_a_stranger() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let stranger = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
        });

        let probe = Probe::ask(&address);

        stranger.join().unwrap();
        assert_eq!(probe, Probe::Stranger);
    }
}
