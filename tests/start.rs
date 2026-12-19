use laravel::testing::prelude::*;

mod common;

use common::*;

/// `qgateway start` launches the Host and returns. The parts that need no
/// real server are tested here.
///
/// `--data-dir` is the name of a folder beside the program. In this
/// harness the program is the test binary, so each test works in a folder
/// named after itself beside it, and passes that name. The Data folder is
/// never an absolute path or a path elsewhere: the database is named
/// relative to the program's own folder.
///
/// These tests cannot see whether `start` launched a second process: a
/// test cannot watch the process table portably. What they prove is what
/// `start` says and what files it leaves. The launch itself is proven by
/// running the built binary, by hand, and is recorded in the matrix.

#[laravel::test]
async fn start_refuses_when_a_host_is_already_answering(app: Application) {
    let (_dir, _fake) = a_host_is_already_there_beside_the_program("start-already", std::process::id());

    let result = app.command_args(["start", "--data-dir", "start-already"]).await;

    result.assert_exit_code(2);
    result.assert_error_output_contains("already running");
}

#[laravel::test]
async fn status_reports_a_host_that_is_answering(app: Application) {
    let (dir, _fake) = a_host_is_already_there_beside_the_program("status-host", std::process::id());

    let result = app.command_args(["status", "--data-dir", "status-host"]).await;

    result.assert_successful();
    result.assert_output_contains("Qgateway is running");
    assert!(dir.join(app::host::PID_FILE).exists(), "a live Host's pid file is kept");
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[laravel::test]
async fn start_says_so_when_the_port_is_held_by_another_program(app: Application) {
    // A program that is not Qgateway holds the port `start` is given.
    // `start` names the port and the remedy, and does not stop anything.
    let dir = folder_beside_the_program("start-port-taken");
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();

    let result = app
        .command_args(["start", "--data-dir", "start-port-taken", "--port", &port.to_string()])
        .await;
    drop(held);

    result.assert_exit_code(2);
    result.assert_error_output_contains("already in use");
    result.assert_error_output_contains("--port");
    assert!(
        !dir.exists(),
        "leaves the Data folder as it found it: refused before anything was made"
    );
}

/// The framework reads `.env` from the folder the Host starts in, so
/// `start` runs the Host from the qgateway program's own folder. With no
/// `.env` there the Host would come up with no key and no database, still
/// answer the probe, and be called running.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[laravel::test]
async fn start_refuses_when_the_program_has_no_env_beside_it(app: Application) {
    // The test binary has no `.env` beside it.
    let dir = folder_beside_the_program("start-no-env");

    let result = app
        .command_args([
            "start",
            "--data-dir",
            "start-no-env",
            "--port",
            &a_free_port().to_string(),
        ])
        .await;

    result.assert_exit_code(2);
    result.assert_error_output_contains(".env");
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "nothing was started, so no log and no pid file were written"
    );
}

/// `--data-dir` names the Data folder. `start` creates it if it is not
/// there yet: nothing else does, and a folder that cannot hold a log
/// cannot hold a pid file either.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[laravel::test]
async fn start_creates_the_data_folder_it_is_given(app: Application) {
    let dir = folder_beside_the_program("start-new-folder").join("nested");
    assert!(!dir.exists(), "the test starts with no Data folder");

    let result = app
        .command_args([
            "start",
            "--data-dir",
            "start-new-folder/nested",
            "--port",
            &a_free_port().to_string(),
        ])
        .await;

    // Refused for the reason it must be: no `.env` beside the test binary.
    result.assert_exit_code(2);
    result.assert_error_output_contains("no `.env`");
    assert!(dir.is_dir(), "the Data folder exists after `start` was asked to use it");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "and holds nothing");
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
#[laravel::test]
async fn start_says_it_is_not_built_for_this_system(app: Application) {
    let dir = folder_beside_the_program("start-not-built");

    let result = app.command_args(["start", "--data-dir", "start-not-built"]).await;

    result.assert_exit_code(3);
    result.assert_error_output_contains("not built");
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "nothing was started, so no log and no pid file were written"
    );
}
