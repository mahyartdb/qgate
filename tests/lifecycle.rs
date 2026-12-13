use laravel::testing::prelude::*;

mod common;

use common::*;

/// The Lifecycle commands that do not need a Host: `status` reports one,
/// `stop` ends one. Both must behave sensibly when no Host is running,
/// because that is the state a person is in when they reach for them.
///
/// A Host is running if something answers at the address in its pid file.
/// The pid is there for a person to read; the address is what `status`
/// and `stop` trust. `stop` additionally ends a process only if its start
/// time matches the file, so a pid the operating system has handed to
/// another program is never signalled.

#[laravel::test]
async fn status_says_no_host_is_running(app: Application) {
    let dir = data_dir("status-none");

    let result = app.command_args(["status", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("not running");
}

#[laravel::test]
async fn stop_says_no_host_is_running_and_writes_nothing(app: Application) {
    let dir = data_dir("stop-none");

    let result = app.command_args(["stop", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("not running");
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "stop with no Host leaves the data directory as it found it"
    );
}

#[laravel::test]
async fn a_pid_file_whose_address_does_not_answer_is_stale(app: Application) {
    let dir = data_dir("stale-address");
    let file = write_pid_file(&dir, std::process::id(), &a_closed_address(), "0:0");

    let result = app.command_args(["status", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("stale");
    assert!(
        !file.exists(),
        "a stale pid file is removed, so the next status does not repeat the lie"
    );
}

#[laravel::test]
async fn stop_on_a_stale_pid_file_stops_nothing_and_says_so(app: Application) {
    let dir = data_dir("stop-stale");
    // A pid nothing has: the process that wrote this test has long gone.
    let file = write_pid_file(&dir, u32::MAX, &a_closed_address(), "0:0");

    let result = app.command_args(["stop", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("stale");
    assert!(!file.exists(), "the stale pid file is removed");
    // A pid nothing has, so nothing could have been ended.
}

/// The guard `stop` exists for. The pid file names a live process with a
/// start time that does not match it: the pid has been given to another
/// program since the Host ended. `stop` must leave that program alone.
#[cfg(any(windows, target_os = "linux"))]
#[laravel::test]
async fn stop_leaves_alone_a_process_that_merely_has_the_old_pid(app: Application) {
    // A real, live process: this one. Recorded with a start time that is
    // not its own, as if the pid had been reused.
    let (dir, _fake) = a_host_is_already_there("reused-pid", std::process::id());

    let result = app.command_args(["stop", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("left alone");
    assert!(
        !dir.join(app::host::PID_FILE).exists(),
        "the stale record is removed so it cannot be trusted again"
    );
    // This test is still running, so this process was not ended.
}

/// On a system `stop` is not built for, it must say so rather than fail
/// quietly or pretend to have stopped something.
#[cfg(not(any(windows, target_os = "linux")))]
#[laravel::test]
async fn stop_says_it_is_not_built_for_this_system(app: Application) {
    let (dir, _fake) = a_host_is_already_there("stop-not-built", std::process::id());

    let result = app.command_args(["stop", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(3);
    result.assert_error_output_contains("not built");
    assert!(
        dir.join(app::host::PID_FILE).exists(),
        "the Host is still running, so its pid file is kept"
    );
}

#[laravel::test]
async fn a_malformed_pid_file_is_reported_not_panicked(app: Application) {
    let dir = data_dir("bad-pid");
    let file = dir.join(app::host::PID_FILE);
    std::fs::write(&file, "not-a-pid\n").unwrap();

    let result = app.command_args(["status", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("unreadable");
    assert!(!file.exists(), "an unreadable pid file is removed");
}

#[laravel::test]
async fn a_pid_file_without_an_address_is_unreadable(app: Application) {
    let dir = data_dir("no-address");
    let file = write_pid_file(&dir, std::process::id(), "", "0:0");

    let result = app.command_args(["status", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    assert!(
        !file.exists(),
        "a pid file with no address cannot be trusted and is removed"
    );
}

/// A pid file from before the start time was recorded. `stop` cannot
/// guard a pid it cannot identify, so the file is refused.
#[laravel::test]
async fn a_two_line_pid_file_from_an_earlier_version_is_unreadable(app: Application) {
    let dir = data_dir("old-format");
    let file = dir.join(app::host::PID_FILE);
    std::fs::write(&file, format!("{}\n127.0.0.1:8000\n", std::process::id())).unwrap();

    let result = app.command_args(["status", "--data-dir", dir.to_str().unwrap()]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("unreadable");
    assert!(!file.exists(), "the old-format file is removed");
}

/// Something that is not Qgateway may hold the port. `status` must say so
/// rather than call it a Host, or it will send a person to `stop` a
/// stranger's program.
#[laravel::test]
async fn an_address_that_answers_but_is_not_qgateway_is_not_a_host(app: Application) {
    let dir = data_dir("stranger");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let file = write_pid_file(&dir, std::process::id(), &address, "0:0");

    let stranger = std::thread::spawn(move || {
        // Accept one connection and close it without speaking HTTP.
        let (_stream, _) = listener.accept().unwrap();
    });

    let result = app.command_args(["status", "--data-dir", dir.to_str().unwrap()]).await;

    stranger.join().unwrap();
    result.assert_exit_code(2);
    result.assert_error_output_contains("not Qgateway");
    assert!(
        file.exists(),
        "the file is left alone: the pid may belong to a program a person wants to find"
    );
}
