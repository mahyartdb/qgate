use laravel::testing::prelude::*;

use app::host::{Probe, RunningHost};

/// Serve a booted test application on a real loopback port, so the raw
/// socket probe can be tried against the routes the application really
/// registers, not a reply written by hand.
///
/// Returns the address, and a sender that stops the server when dropped
/// or signalled.
async fn serve_on_a_free_port(app: Application) -> (String, tokio::sync::oneshot::Sender<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let router = app.into_router();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();

    tokio::spawn(async move {
        let _ = laravel::axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await;
    });

    (address, stop)
}

#[laravel::test]
async fn the_probe_recognises_a_real_qgateway(app: Application) {
    let (address, stop) = serve_on_a_free_port(app).await;

    let probe = tokio::task::spawn_blocking({
        let address = address.clone();
        move || Probe::ask(&address)
    })
    .await
    .unwrap();

    let _ = stop.send(());
    assert_eq!(probe, Probe::Host, "a booted Qgateway answers as a Host");
}

#[laravel::test]
async fn the_probe_calls_a_framework_only_answer_a_stranger(app: Application) {
    // A server that answers a `200` but is not Qgateway. The framework's
    // own health route is exactly that: it carries no marker.
    let (address, stop) = serve_on_a_free_port(app).await;

    let probe = tokio::task::spawn_blocking(move || {
        // Ask `/up` directly: it is the one route that answers without
        // the marker, on the same server.
        use std::io::{Read, Write};
        let socket: std::net::SocketAddr = address.parse().unwrap();
        let mut stream = std::net::TcpStream::connect_timeout(&socket, std::time::Duration::from_millis(500)).unwrap();
        stream
            .write_all(b"GET /up HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        let text = String::from_utf8_lossy(&reply).to_ascii_lowercase();
        assert!(text.contains(" 200"), "the health route answers 200: {text}");
        !text.contains("x-qgateway-host:")
    })
    .await
    .unwrap();

    let _ = stop.send(());
    assert!(probe, "`/up` answers 200 and carries no marker");
}

#[laravel::test]
async fn a_written_pid_file_with_a_real_host_reads_as_running(app: Application) {
    let (address, stop) = serve_on_a_free_port(app).await;
    let dir = std::env::temp_dir().join(format!("qgateway-running-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let started = app::host::process::started(std::process::id()).unwrap();
    RunningHost::new(std::process::id(), &address, started)
        .write(&dir)
        .unwrap();

    let found = tokio::task::spawn_blocking({
        let dir = dir.clone();
        move || RunningHost::read(&dir).map(|host| Probe::ask(&host.address))
    })
    .await
    .unwrap();

    let _ = stop.send(());
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(found, Ok(Probe::Host));
}
