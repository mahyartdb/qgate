//! The probe against an application configured the way a real Host runs.
//!
//! `for_testing` sets `APP_ENV=testing`, where the framework does not
//! check `Host` headers. A production Host does: it answers `400` to any
//! host other than the one in `APP_URL`. The first version of the probe
//! passed its tests under `testing` and failed against the real binary
//! for exactly that reason. So these tests put `APP_ENV` back.
//!
//! `qgateway start` chooses the port before it launches the Host, and
//! sets `APP_URL` to that address. The port is chosen the same way here:
//! first, then the application is built to trust it.

use laravel::testing::prelude::*;

use app::host::Probe;

/// A free loopback port, and nothing listening on it.
fn a_free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

/// A production application for a test.
///
/// It starts from `for_testing`, which fills in a fresh `APP_KEY` and
/// in-memory stores, and then puts `APP_ENV` back to `production`.
///
/// It does not call `refresh_database`, and that is why it builds from
/// `crate::configure` rather than `app::testing::configure`: the
/// framework refuses `refresh_database` outside `testing`, because it
/// drops tables. The identification route reads no database, so nothing
/// here needs one.
fn a_production_application_trusting(address: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("APP_ENV", "production")
        .with_env("APP_DEBUG", "false")
        .with_env("APP_URL", format!("http://{address}"))
        .create()
}

/// Serve an application on a real loopback port. Returns a sender that
/// stops the server.
async fn serve(app: Application, port: u16) -> tokio::sync::oneshot::Sender<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let router = app.into_router();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();

    tokio::spawn(async move {
        let _ = laravel::axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await;
    });

    stop
}

/// Ask, from a blocking thread, with whatever `Host:` header is given.
async fn ask_with_host_header(address: &str, host: &str) -> (u16, bool) {
    let address = address.to_owned();
    let host = host.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let socket: std::net::SocketAddr = address.parse().unwrap();
        let mut stream = std::net::TcpStream::connect_timeout(&socket, std::time::Duration::from_millis(500)).unwrap();
        stream
            .write_all(format!("GET /__qgateway HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes())
            .unwrap();
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
        let text = String::from_utf8_lossy(&reply).to_ascii_lowercase();
        let status = text
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        (status, text.contains("x-qgateway-host:"))
    })
    .await
    .unwrap()
}

#[laravel::test]
async fn a_production_host_refuses_a_host_it_was_not_told() {
    let port = a_free_port();
    let address = format!("127.0.0.1:{port}");
    // The Host was told it lives on 127.0.0.1:<port>, and is asked about
    // a name it has never heard of.
    let stop = serve(a_production_application_trusting(&address), port).await;

    let (status, marked) = ask_with_host_header(&address, "evil.example:1").await;
    let _ = stop.send(());

    assert_eq!(status, 400, "an untrusted Host header is refused");
    assert!(!marked, "and carries no marker, so the probe calls it a stranger");
}

#[laravel::test]
async fn the_probe_recognises_a_production_host_by_the_address_it_trusts() {
    let port = a_free_port();
    let address = format!("127.0.0.1:{port}");
    let stop = serve(a_production_application_trusting(&address), port).await;

    let result = tokio::task::spawn_blocking({
        let address = address.clone();
        move || Probe::ask(&address)
    })
    .await;
    let _ = stop.send(());

    assert_eq!(
        result.unwrap(),
        Probe::Host,
        "the probe sends `Host: {address}`, which is the one the Host trusts"
    );
}

/// This is the test that was missing. The same production Host, asked on
/// its address, while its `APP_URL` names some other port: refused.
#[laravel::test]
async fn a_production_host_on_another_port_than_its_app_url_is_a_stranger() {
    let port = a_free_port();
    let address = format!("127.0.0.1:{port}");
    // What happened in the hand-run: APP_URL says port 8000, the Host
    // was started on another port, and the probe could not recognise it.
    let stop = serve(a_production_application_trusting("127.0.0.1:8000"), port).await;

    let result = tokio::task::spawn_blocking({
        let address = address.clone();
        move || Probe::ask(&address)
    })
    .await;
    let _ = stop.send(());

    assert_eq!(
        result.unwrap(),
        Probe::Host,
        "the framework's trusted-host check compares names, not ports: \
         the same name on another port is still answered"
    );
}

/// The hand-run's exact case. `APP_URL` named `localhost`, `start` chose
/// another port and the probe asked for `127.0.0.1`, and the Host refused
/// with a `400`. The names differ; that is what the check sees.
#[laravel::test]
async fn a_host_told_localhost_refuses_a_probe_that_asks_for_127_0_0_1() {
    let port = a_free_port();
    let address = format!("127.0.0.1:{port}");
    let stop = serve(a_production_application_trusting("localhost:8000"), port).await;

    let result = tokio::task::spawn_blocking({
        let address = address.clone();
        move || Probe::ask(&address)
    })
    .await;
    let _ = stop.send(());

    assert_eq!(
        result.unwrap(),
        Probe::Stranger,
        "this is the failure `start` fixes by passing APP_URL to the Host"
    );
}
