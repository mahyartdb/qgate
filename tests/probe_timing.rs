use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use app::host::Probe;

/// A server that answers `GET /__qgateway` correctly and then holds the
/// connection open instead of closing it. A probe that reads until the
/// peer closes pays its whole read timeout on every attempt against it.
fn answers_then_holds() -> (String, std::sync::mpsc::Sender<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        while stopped.try_recv().is_err() {
            listener.set_nonblocking(true).expect("nonblocking listener");
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            let mut request = [0u8; 1024];
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.read(&mut request);
            let body = "{\"name\":\"qgateway\",\"version\":\"0.0.0\"}";
            let reply = format!(
                "HTTP/1.0 200 OK\r\nX-Qgateway-Host: 1\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
            // Hold the connection open. The peer has to be the one to leave.
            std::thread::sleep(Duration::from_secs(30));
        }
    });
    (address, stop)
}

#[test]
fn a_probe_attempt_is_bounded_when_the_peer_holds_the_connection() {
    let (address, stop) = answers_then_holds();

    let started = Instant::now();
    let probe = Probe::ask(&address);
    let elapsed = started.elapsed();

    let _ = stop.send(());
    assert_eq!(probe, Probe::Host, "an answer that arrives is recognised");
    assert!(
        elapsed < Duration::from_millis(1500),
        "one attempt took {elapsed:?}; the probe must not wait for the peer to close"
    );
}

/// A server that accepts the connection and never says a word.
fn accepts_and_stays_silent() -> (String, std::sync::mpsc::Sender<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        while stopped.try_recv().is_err() {
            listener.set_nonblocking(true).expect("nonblocking listener");
            if let Ok((stream, _)) = listener.accept() {
                std::thread::sleep(Duration::from_secs(30));
                drop(stream);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    (address, stop)
}

#[test]
fn a_probe_attempt_is_bounded_when_the_peer_never_answers() {
    let (address, stop) = accepts_and_stays_silent();

    let started = Instant::now();
    let probe = Probe::ask(&address);
    let elapsed = started.elapsed();

    let _ = stop.send(());
    // Something accepted the connection, so it is not "nothing there".
    // An earlier version of this test asserted `Closed` here. That made
    // `status` call a program holding the port "stale" and delete the pid
    // file, which is the one case the file should be kept for.
    assert_eq!(
        probe,
        Probe::Stranger,
        "a peer that accepts and says nothing is something, not nothing"
    );
    assert!(elapsed < Duration::from_millis(1500), "one attempt took {elapsed:?}");
}

/// The other side of the line. Nothing accepts at all: that is the one
/// case that is `Closed`, and it does not wait out a connect timeout.
#[test]
fn a_probe_of_a_closed_port_is_closed() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    drop(listener);

    let started = Instant::now();
    assert_eq!(Probe::ask(&address), Probe::Closed);
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "a closed port took {:?}; the probe must not sit out the connect timeout",
        started.elapsed()
    );
}

/// Send one raw HTTP/1.0 request and return how long the round trip took.
#[allow(dead_code)]
fn time_round_trip(address: &str, request: &str) -> (Duration, String) {
    let socket: SocketAddr = address.parse().unwrap();
    let mut stream = TcpStream::connect_timeout(&socket, Duration::from_millis(500)).unwrap();
    let started = Instant::now();
    stream.write_all(request.as_bytes()).unwrap();
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    (started.elapsed(), String::from_utf8_lossy(&reply).into_owned())
}
