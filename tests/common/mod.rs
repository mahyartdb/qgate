//! Shared by the integration tests: the Lifecycle command suites, and
//! the login suites through `owner`.
//!
//! Each integration test file is its own crate, so anything several
//! need lives here. `mod common;` in each file brings it in.

#![allow(dead_code)]

pub mod owner;

use std::path::{Path, PathBuf};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// A fresh Data folder for one test, under `storage/app`, which git
/// ignores, so a test never touches a real Host's files.
pub fn data_dir(name: &str) -> PathBuf {
    let dir = Path::new(ROOT)
        .join("storage")
        .join("app")
        .join("lifecycle-tests")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A loopback port nothing is listening on.
pub fn a_free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// An address on this machine that nothing is listening on.
pub fn a_closed_address() -> String {
    format!("127.0.0.1:{}", a_free_port())
}

/// Write a well-formed pid file: a pid, an address, and when the process
/// with that pid started. `status` trusts the address and `stop` trusts
/// the start time, so a file without all three is refused. Creates the
/// folder: `folder_beside_the_program` removes it, and a test may write
/// into a folder that nothing has made yet.
pub fn write_pid_file(dir: &Path, pid: u32, address: &str, started: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join(app::host::PID_FILE);
    std::fs::write(&file, format!("{pid}\n{address}\n{started}\n")).unwrap();
    file
}

/// Serve `GET /__qgateway` with the marker on a free port, so `start`,
/// `status` and `stop` believe a Host is there. The server runs until
/// this value is dropped.
pub struct FakeQgateway {
    address: String,
    done: Option<std::sync::mpsc::Sender<()>>,
}

impl FakeQgateway {
    pub fn address(&self) -> &str {
        &self.address
    }
}

impl Drop for FakeQgateway {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
    }
}

pub fn fake_qgateway_on_a_free_port() -> FakeQgateway {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (done, finished) = std::sync::mpsc::channel::<()>();

    std::thread::spawn(move || {
        use std::io::{Read, Write};
        loop {
            match finished.try_recv() {
                Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut buffer = [0u8; 1024];
                    let _ = stream.read(&mut buffer);
                    let body = "{\"name\":\"qgateway\",\"version\":\"0.0.0\"}";
                    let reply = format!(
                        "HTTP/1.0 200 OK\r\nX-Qgateway-Host: 1\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
    });

    FakeQgateway {
        address,
        done: Some(done),
    }
}

/// A Data folder beside the program folder. In the harness the program is
/// the test binary, so this is a folder named after the test, beside it.
pub fn folder_beside_the_program(name: &str) -> PathBuf {
    let beside = std::env::current_exe().unwrap().parent().unwrap().join(name);
    let _ = std::fs::remove_dir_all(&beside);
    beside
}

/// One fake Host, answering on one port, with the pid file pointing at
/// exactly that port, held for the whole test. The start time in the file
/// is not any process's: `find` never reads it.
pub fn a_host_is_already_there_beside_the_program(name: &str, pid: u32) -> (PathBuf, FakeQgateway) {
    let dir = folder_beside_the_program(name);
    let fake = fake_qgateway_on_a_free_port();
    write_pid_file(&dir, pid, fake.address(), "0:0");
    (dir, fake)
}
