//! The binary a Module actually launches: `qgate serve --port 0`, found again
//! through `serve.json`, answering a Call from the build's own list, and
//! writing the call log. Every other test drives the host through its
//! library; this one starts the process.
//!
//! The Call is named on purpose. A test that took whatever Service came first
//! would call a real one, over the network, the day the list grew.

// The bans below keep Operations pure. This file is a client of the host: it
// opens a socket, reads the clock for a deadline, and reads the host's files.
#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "a test that launches the host and calls it is a Module, not an Operation"
)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const CALL: &str = "ping.now";

fn succeeded<T, E: std::fmt::Display>(outcome: Result<T, E>) -> T {
    match outcome {
        Ok(value) => value,
        Err(error) => panic!("{error}"),
    }
}

/// The build's own `qgate`, started with `words` after `serve`.
///
/// The ban on `Command::new` exists so nothing in Qgate runs a program named
/// by configuration; this one is the binary the test was built beside.
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs the build's own binary, not a program named by configuration"
)]
fn serve(words: &[&str], appdata: &Path) -> Child {
    succeeded(
        Command::new(env!("CARGO_BIN_EXE_qgate"))
            .args(["serve"])
            .args(words)
            .env("APPDATA", appdata)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn(),
    )
}

/// A scratch directory that removes itself when the test passes. One that
/// fails keeps its files, because they are what shows why.
fn scratch(name: &str) -> Scratch {
    let path = std::env::temp_dir()
        .join("opencode")
        .join(format!("qgate-process-{name}-{}", std::process::id()));
    succeeded(std::fs::create_dir_all(&path));
    Scratch { dir: path }
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// The launched host. It is killed when the guard drops, so a failure
/// part-way through the test does not leave `qgate serve` listening.
struct Running(Child);

impl Running {
    /// Ends the host and returns what it wrote to stdout and stderr. The
    /// host is killed first: it never exits on its own, so reading its pipes
    /// before that would wait forever.
    fn stop(&mut self) -> (String, String) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let mut stdout = String::new();
        let mut stderr = String::new();
        if let Some(pipe) = self.0.stdout.as_mut() {
            let _ = pipe.read_to_string(&mut stdout);
        }
        if let Some(pipe) = self.0.stderr.as_mut() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        (stdout, stderr)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Waits for `serve.json` and returns the port it names. A host that exits
/// first is reported with what it printed, not as a timeout.
fn port_of(child: &mut Running, appdata: &Path) -> u16 {
    let serve_json = appdata.join("qgate").join("serve.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let recorded = std::fs::read_to_string(&serve_json)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value["port"].as_u64());
        if let Some(port) = recorded {
            return succeeded(u16::try_from(port));
        }
        assert!(
            Instant::now() < deadline,
            "qgate serve wrote no serve.json within 20 seconds"
        );
        if let Some(status) = succeeded(child.0.try_wait()) {
            let (stdout, stderr) = child.stop();
            panic!(
                "qgate serve exited with {status} before writing serve.json\nstdout: {stdout}\nstderr: {stderr}"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One request over the socket, read back whole: status code and body.
fn exchange(port: u16, request: &str) -> (u16, String) {
    let mut stream = succeeded(TcpStream::connect(("127.0.0.1", port)));
    succeeded(stream.set_read_timeout(Some(Duration::from_secs(10))));
    succeeded(stream.write_all(request.as_bytes()));
    let mut raw = String::new();
    succeeded(stream.read_to_string(&mut raw));
    let (head, body) = match raw.split_once("\r\n\r\n") {
        Some(parts) => parts,
        None => panic!("not an HTTP reply: {raw:?}"),
    };
    let status = head
        .lines()
        .next()
        .unwrap_or_default()
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok());
    let status = match status {
        Some(status) => status,
        None => panic!("no status in {raw:?}"),
    };
    (status, body.to_owned())
}

fn post(port: u16, path: &str, body: &str, module: &str) -> (u16, String) {
    exchange(
        port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Qgate-Module: {module}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
}

#[test]
fn the_binary_serves_a_call_from_the_builds_own_list() {
    let appdata = scratch("call");
    let mut child = Running(serve(&["--port", "0"], appdata.path()));
    let port = port_of(&mut child, appdata.path());

    let (status, body) = post(
        port,
        &format!("/call/{}", CALL.replace('.', "/")),
        "{}",
        "the-test",
    );
    let (stdout, stderr) = child.stop();

    assert_eq!(status, 200, "{body}\nstderr: {stderr}");
    let result: Value = succeeded(serde_json::from_str(&body));
    assert_eq!(result["kind"], "text", "{body}");
    assert!(
        result["value"]
            .as_str()
            .is_some_and(|value| !value.is_empty()),
        "the Call answered with a Result: {body}"
    );
    assert_eq!(
        stdout,
        format!("qgate serve listening on http://127.0.0.1:{port}\n"),
        "stdout carries the one listening line and nothing else"
    );
    assert!(stderr.is_empty(), "stderr: {stderr}");

    let log = succeeded(std::fs::read_to_string(
        appdata.path().join("qgate").join("call.log"),
    ));
    assert!(
        log.contains("the-test") && log.contains(CALL),
        "the call log names the Module and the Call: {log}"
    );
}
