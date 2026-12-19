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
///
/// `--data-dir` is the name of a folder beside the program. In this
/// harness the program is the test binary, so each test works in a folder
/// named after itself beside it.

#[laravel::test]
async fn status_says_no_host_is_running(app: Application) {
    let dir = folder_beside_the_program("status-none");

    let result = app.command_args(["status", "--data-dir", "status-none"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("not running");
    assert!(!dir.exists(), "status with no Host creates nothing");
}

#[laravel::test]
async fn stop_says_no_host_is_running_and_writes_nothing(app: Application) {
    let dir = folder_beside_the_program("stop-none");

    let result = app.command_args(["stop", "--data-dir", "stop-none"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("not running");
    assert!(!dir.exists(), "stop with no Host leaves the Data folder as it found it");
}

#[laravel::test]
async fn a_pid_file_whose_address_does_not_answer_is_stale(app: Application) {
    let dir = folder_beside_the_program("stale-address");
    let file = write_pid_file(&dir, std::process::id(), &a_closed_address(), "0:0");

    let result = app.command_args(["status", "--data-dir", "stale-address"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("stale");
    assert!(
        !file.exists(),
        "a stale pid file is removed, so the next status does not repeat the lie"
    );
}

#[laravel::test]
async fn stop_on_a_stale_pid_file_stops_nothing_and_says_so(app: Application) {
    let dir = folder_beside_the_program("stop-stale");
    // A pid nothing has: the process that wrote this test has long gone.
    let file = write_pid_file(&dir, u32::MAX, &a_closed_address(), "0:0");

    let result = app.command_args(["stop", "--data-dir", "stop-stale"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("stale");
    assert!(!file.exists(), "the stale pid file is removed");
    // A pid nothing has, so nothing could have been ended.
}

/// The guard `stop` exists for. The pid file names a live process with a
/// start time that does not match it: the pid has been given to another
/// program since the Host ended. `stop` must leave that program alone.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[laravel::test]
async fn stop_leaves_alone_a_process_that_merely_has_the_old_pid(app: Application) {
    // A real, live process: this one. Recorded with a start time that is
    // not its own, as if the pid had been reused.
    let (dir, _fake) = a_host_is_already_there_beside_the_program("reused-pid", std::process::id());

    let result = app.command_args(["stop", "--data-dir", "reused-pid"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("left alone");
    assert!(
        !dir.join(app::host::PID_FILE).exists(),
        "the stale record is removed so it cannot be trusted again"
    );
    // This test is still running, so this process was not ended.
}

#[laravel::test]
async fn a_malformed_pid_file_is_reported_not_panicked(app: Application) {
    let dir = folder_beside_the_program("bad-pid");
    let file = dir.join(app::host::PID_FILE);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&file, "not-a-pid\n").unwrap();

    let result = app.command_args(["status", "--data-dir", "bad-pid"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("unreadable");
    assert!(!file.exists(), "an unreadable pid file is removed");
}

#[laravel::test]
async fn a_pid_file_without_an_address_is_unreadable(app: Application) {
    let dir = folder_beside_the_program("no-address");
    std::fs::create_dir_all(&dir).unwrap();
    let file = write_pid_file(&dir, std::process::id(), "", "0:0");

    let result = app.command_args(["status", "--data-dir", "no-address"]).await;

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
    let dir = folder_beside_the_program("old-format");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(app::host::PID_FILE);
    std::fs::write(&file, format!("{}\n127.0.0.1:8000\n", std::process::id())).unwrap();

    let result = app.command_args(["status", "--data-dir", "old-format"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("unreadable");
    assert!(!file.exists(), "the old-format file is removed");
}
