//! The host as a Module sees it: JSON on every path, a status for every Error
//! kind, `serve.json` before the first request, and a call log that records
//! what happened and never a Sensitive value.

use qgate_core::{
    Call, Effects, Error, Operation, Parameter, ParameterType, Registry, Service, Tool,
};
use qgate_fronts::serve::{self, Options};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn main_text(name: &str) -> Parameter {
    Parameter::new(name, ParameterType::Text, "what goes in").main()
}

/// A stand-in for what `qgate-tools` will hold: one Tool and one Service,
/// covering a Result, a Parameter, a Failure, a Usage error, an Internal
/// error, a Sensitive Result, and Entropy.
fn registry() -> Registry {
    let text = Tool::new("text", "Text", None, "text things")
        .with_operation(Operation::new(
            "shout",
            "upper-cases its input",
            [main_text("input")],
            |input| Ok(input.to_uppercase()),
        ))
        .with_operation(
            Operation::new(
                "join",
                "joins its input to a word",
                [
                    main_text("input"),
                    Parameter::new("sep", ParameterType::Text, "the separator").with_default("-"),
                ],
                |_input| Ok("unused".to_owned()),
            )
            .with_values(|input, values| {
                let sep = values.get("sep").map(String::as_str).unwrap_or("");
                Ok(format!("{input}{sep}joined"))
            }),
        )
        .with_operation(
            Operation::new(
                "repeat",
                "repeats its input",
                [
                    main_text("input"),
                    Parameter::new("times", ParameterType::WholeNumber, "how many times")
                        .with_default("1"),
                    Parameter::new("upper", ParameterType::OnOff, "upper-cases the Result")
                        .with_default("off"),
                ],
                |_input| Ok("unused".to_owned()),
            )
            .with_values(|input, values| {
                let times: usize = values
                    .get("times")
                    .and_then(|times| times.parse().ok())
                    .unwrap_or(0);
                let repeated = input.repeat(times);
                Ok(match values.get("upper").map(String::as_str) {
                    Some("on") => repeated.to_uppercase(),
                    _ => repeated,
                })
            }),
        )
        .with_operation(Operation::new(
            "boom",
            "panics",
            [main_text("input")],
            |_| -> Result<String, Error> { panic!("the operation is broken") },
        ))
        .with_operation(
            Operation::new(
                "pick",
                "picks a byte of Entropy",
                [main_text("input")],
                |_input| Ok("unused".to_owned()),
            )
            .with_entropy(|_input, entropy: &[u8]| Ok(entropy[0].to_string())),
        );
    let probe = Service::new("probe", "Probe", None, "stands in for a Service")
        .with_call(Call::new(
            "echo",
            "answers its input",
            [main_text("input")],
            [Effects::Clock],
            |input| Ok(input.to_owned()),
        ))
        .with_call(Call::new(
            "reject",
            "rejects its input",
            [main_text("input")],
            [Effects::Clock],
            |_| Err(Error::Failure("not on a Tuesday".to_owned())),
        ))
        .with_call(
            Call::new(
                "leak",
                "returns a secret",
                [main_text("input")],
                [Effects::Clock],
                |input| Ok(input.to_owned()),
            )
            .sensitive(),
        );
    match Registry::new([text], [probe]) {
        Ok(registry) => registry,
        Err(error) => panic!("the test registry is refused: {error}"),
    }
}

/// A scratch directory that removes itself when the test passes. One that
/// fails keeps its files, because they are what shows why.
fn scratch(name: &str) -> Scratch {
    let path = std::env::temp_dir()
        .join("opencode")
        .join(format!("qgate-host-{name}-{}", std::process::id()));
    match std::fs::create_dir_all(&path) {
        Ok(()) => Scratch { dir: path },
        Err(error) => panic!("cannot create {}: {error}", path.display()),
    }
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

fn succeeded<T, E: std::fmt::Display>(outcome: Result<T, E>) -> T {
    match outcome {
        Ok(value) => value,
        Err(error) => panic!("{error}"),
    }
}

#[derive(Debug)]
struct Reply {
    status: u16,
    content_type: String,
    body: String,
}
impl Reply {
    fn json(&self) -> Value {
        match serde_json::from_str(&self.body) {
            Ok(value) => value,
            Err(error) => panic!("the body is not JSON ({error}): {:?}", self.body),
        }
    }
}

/// One HTTP request, written by hand: the host has to answer a Module in any
/// language, so the test speaks the protocol and not a client library.
fn request(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut stream = succeeded(TcpStream::connect(("127.0.0.1", port)));
    succeeded(stream.set_read_timeout(Some(Duration::from_secs(10))));
    let extra: String = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let text = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    succeeded(stream.write_all(text.as_bytes()));
    let mut raw = Vec::new();
    succeeded(stream.read_to_end(&mut raw));
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = match raw.split_once("\r\n\r\n") {
        Some(parts) => parts,
        None => panic!("not an HTTP reply: {raw:?}"),
    };
    let status_line = head.lines().next().unwrap_or_default();
    let status = match status_line
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
    {
        Some(status) => status,
        None => panic!("no status in {status_line:?}"),
    };
    let content_type = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    Reply {
        status,
        content_type,
        body: body.to_owned(),
    }
}

fn get(port: u16, path: &str) -> Reply {
    request(port, "GET", path, &[], "")
}

fn post(port: u16, path: &str, body: &str) -> Reply {
    request(port, "POST", path, &[], body)
}

fn field<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    let mut current = value;
    for key in path {
        // A number indexes a list; anything else names a field.
        current = match (current, key.parse::<usize>()) {
            (Value::Array(items), Ok(index)) => &items[index],
            _ => &current[key],
        };
    }
    current
}

fn text_field<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    match field(value, path).as_str() {
        Some(text) => text,
        None => panic!("`{}` is not a string in {value}", path.join(".")),
    }
}

#[test]
fn serve_json_is_written_before_the_first_request() {
    let dir = scratch("serve-json");
    let host = succeeded(serve::Host::start(registry(), Options::new(0, dir.path())));

    let written = std::fs::read_to_string(dir.path().join("serve.json"));
    let written = succeeded(written);
    let written: Value = succeeded(serde_json::from_str(&written));
    assert_eq!(
        field(&written, &["port"]).as_u64(),
        Some(u64::from(host.port()))
    );
    assert_eq!(
        field(&written, &["pid"]).as_u64(),
        Some(u64::from(std::process::id()))
    );
    assert_eq!(
        text_field(&written, &["version"]),
        qgate_core::VERSION,
        "the file names the build that is listening"
    );
    assert!(
        !text_field(&written, &["started_at"]).is_empty(),
        "the file says when"
    );
    assert_ne!(host.port(), 0, "a system-chosen port is written, not 0");

    let reply = get(host.port(), "/");
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(text_field(&reply.json(), &["name"]), "qgate");

    host.shutdown();
}

#[test]
fn a_web_page_cannot_call_the_host() {
    let dir = scratch("web-page");
    let host = succeeded(serve::Host::start(registry(), Options::new(0, dir.path())));
    let port = host.port();
    let origin = [("Origin", "https://some-site.example")];

    // The shape a browser sends for a cross-origin POST, body and all.
    let page = request(
        port,
        "POST",
        "/call/probe/echo",
        &origin,
        r#"{"input":"sent by a web page"}"#,
    );
    assert_eq!(page.status, 403, "{}", page.body);
    assert!(
        page.content_type.starts_with("application/json"),
        "{page:?}"
    );
    assert_eq!(text_field(&page.json(), &["error", "kind"]), "usage");

    // Reading is refused the same way, so a page cannot probe for the host.
    let probe = request(port, "GET", "/", &origin, "");
    assert_eq!(probe.status, 403, "{}", probe.body);

    // A preflight is refused like any other request from a page.
    let preflight = request(
        port,
        "OPTIONS",
        "/call/probe/echo",
        &[
            ("Origin", "https://some-site.example"),
            ("Access-Control-Request-Method", "POST"),
        ],
        "",
    );
    assert_eq!(preflight.status, 403, "{}", preflight.body);

    // Nothing the page asked for ran.
    let log = get(port, "/log");
    assert_eq!(
        field(&log.json(), &["calls"]).to_string(),
        "[]",
        "a refused request is not recorded as a Call: {}",
        log.body
    );

    // A program, which sends no Origin, is unaffected.
    let program = post(port, "/call/probe/echo", r#"{"input":"from a program"}"#);
    assert_eq!(program.status, 200, "{}", program.body);
    assert_eq!(text_field(&program.json(), &["value"]), "from a program");

    host.shutdown();
}

#[test]
fn every_path_answers_json() {
    let dir = scratch("json");
    let host = succeeded(serve::Host::start(registry(), Options::new(0, dir.path())));
    let port = host.port();

    let root = get(port, "/");
    assert_eq!(root.status, 200, "{}", root.body);
    assert!(
        root.content_type.starts_with("application/json"),
        "{root:?}"
    );
    assert_eq!(text_field(&root.json(), &["name"]), "qgate");
    assert_eq!(
        field(&root.json(), &["port"]).as_u64(),
        Some(u64::from(port))
    );

    let unknown = get(port, "/no/such/path");
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert!(
        unknown.content_type.starts_with("application/json"),
        "a framework's default page is a defect: {:?}",
        unknown.content_type
    );
    assert_eq!(text_field(&unknown.json(), &["error", "kind"]), "usage");
    assert!(
        text_field(&unknown.json(), &["error", "message"]).contains("/call/"),
        "the 404 names the right base: {}",
        unknown.body
    );

    let wrong_method = get(port, "/call/text/shout");
    assert_eq!(wrong_method.status, 405, "{}", wrong_method.body);
    assert!(
        wrong_method.content_type.starts_with("application/json"),
        "an empty 405 is not JSON: {:?}",
        wrong_method.content_type
    );

    let services = get(port, "/services");
    assert_eq!(services.status, 200, "{}", services.body);
    let calls = field(&services.json(), &["services"])
        .as_array()
        .map(Vec::as_slice)
        .map(|entries| {
            entries
                .iter()
                .map(|entry| text_field(entry, &["id"]).to_owned())
                .collect::<Vec<_>>()
        });
    assert_eq!(
        calls.as_deref(),
        Some(
            [
                "probe.echo".to_owned(),
                "probe.reject".to_owned(),
                "probe.leak".to_owned()
            ]
            .as_slice()
        )
    );
    assert_eq!(
        text_field(&services.json(), &["services", "0", "effects", "0"]),
        "clock"
    );

    let tools = get(port, "/tools");
    assert_eq!(tools.status, 200, "{}", tools.body);
    assert_eq!(
        text_field(&tools.json(), &["tools", "1", "parameters", "1", "default"]),
        "-"
    );

    let log = get(port, "/log");
    assert_eq!(log.status, 200, "{}", log.body);
    assert!(
        field(&log.json(), &["calls"]).is_array(),
        "the log is a list: {}",
        log.body
    );

    host.shutdown();
}

#[test]
fn a_calls_status_matches_its_outcome() {
    let dir = scratch("status");
    let host = succeeded(serve::Host::start(registry(), Options::new(0, dir.path())));
    let port = host.port();

    let echo = post(port, "/call/probe/echo", r#"{"input":"hi"}"#);
    assert_eq!(echo.status, 200, "{}", echo.body);
    assert_eq!(text_field(&echo.json(), &["value"]), "hi");
    assert_eq!(text_field(&echo.json(), &["kind"]), "text");
    assert_eq!(field(&echo.json(), &["sensitive"]).as_bool(), Some(false));

    let shout = post(port, "/call/text/shout", r#"{"input":"hi"}"#);
    assert_eq!(shout.status, 200, "{}", shout.body);
    assert_eq!(text_field(&shout.json(), &["value"]), "HI");

    let with_parameter = post(
        port,
        "/call/text/join",
        r#"{"input":"a","values":{"sep":"+"}}"#,
    );
    assert_eq!(with_parameter.status, 200, "{}", with_parameter.body);
    assert_eq!(text_field(&with_parameter.json(), &["value"]), "a+joined");

    let defaulted = post(port, "/call/text/join", r#"{"input":"a"}"#);
    assert_eq!(defaulted.status, 200, "{}", defaulted.body);
    assert_eq!(text_field(&defaulted.json(), &["value"]), "a-joined");

    let unknown_parameter = post(
        port,
        "/call/text/join",
        r#"{"input":"a","values":{"nope":"x"}}"#,
    );
    assert_eq!(unknown_parameter.status, 400, "{}", unknown_parameter.body);
    assert_eq!(
        text_field(&unknown_parameter.json(), &["error", "kind"]),
        "usage"
    );
    assert!(
        text_field(&unknown_parameter.json(), &["error", "message"]).contains("nope"),
        "the message names the Parameter: {}",
        unknown_parameter.body
    );

    let reject = post(port, "/call/probe/reject", r#"{"input":"hi"}"#);
    assert_eq!(reject.status, 422, "{}", reject.body);
    assert_eq!(text_field(&reject.json(), &["error", "kind"]), "failure");
    assert_eq!(
        text_field(&reject.json(), &["error", "message"]),
        "not on a Tuesday"
    );

    let missing = post(port, "/call/probe/missing", r#"{"input":"hi"}"#);
    assert_eq!(missing.status, 400, "{}", missing.body);
    assert_eq!(text_field(&missing.json(), &["error", "kind"]), "usage");
    assert!(
        text_field(&missing.json(), &["error", "message"]).contains("probe.missing"),
        "the message names the unknown id: {}",
        missing.body
    );

    let not_json = post(port, "/call/text/shout", "this is not JSON");
    assert_eq!(not_json.status, 400, "{}", not_json.body);
    assert_eq!(text_field(&not_json.json(), &["error", "kind"]), "usage");

    let boom = post(port, "/call/text/boom", r#"{"input":"hi"}"#);
    assert_eq!(boom.status, 500, "{}", boom.body);
    assert_eq!(text_field(&boom.json(), &["error", "kind"]), "internal");
    assert!(
        text_field(&boom.json(), &["error", "message"]).contains("text.boom panicked"),
        "an Internal error names the full id: {}",
        boom.body
    );

    let again = post(port, "/call/probe/echo", r#"{"input":"still here"}"#);
    assert_eq!(
        again.status, 200,
        "one panic costs one call: {}",
        again.body
    );

    let coerced = post(
        port,
        "/call/text/repeat",
        r#"{"input":"hi","values":{"times":2,"upper":true}}"#,
    );
    assert_eq!(coerced.status, 200, "{}", coerced.body);
    assert_eq!(
        text_field(&coerced.json(), &["value"]),
        "HIHI",
        "a JSON number and a JSON boolean reach a WholeNumber and an OnOff Parameter"
    );

    let mistyped = post(
        port,
        "/call/text/repeat",
        r#"{"input":"hi","values":{"times":{"x":1}}}"#,
    );
    assert_eq!(mistyped.status, 400, "{}", mistyped.body);

    let unknown_field = post(port, "/call/text/shout", r#"{"input":"hi","nope":1}"#);
    assert_eq!(unknown_field.status, 400, "{}", unknown_field.body);
    assert!(
        text_field(&unknown_field.json(), &["error", "message"]).contains("`nope`"),
        "the message names the field: {}",
        unknown_field.body
    );

    host.shutdown();
}

#[test]
fn entropy_comes_from_the_body_or_is_drawn_by_the_host() {
    let dir = scratch("entropy");
    let host = succeeded(serve::Host::start(registry(), Options::new(0, dir.path())));
    let port = host.port();

    let given = post(port, "/call/text/pick", r#"{"entropy":"07"}"#);
    assert_eq!(given.status, 200, "{}", given.body);
    assert_eq!(text_field(&given.json(), &["value"]), "7");

    let drawn = post(port, "/call/text/pick", "{}");
    assert_eq!(drawn.status, 200, "{}", drawn.body);
    assert!(
        text_field(&drawn.json(), &["value"]).parse::<u8>().is_ok(),
        "the host drew a byte: {}",
        drawn.body
    );

    let not_hex = post(port, "/call/text/pick", r#"{"entropy":"zz"}"#);
    assert_eq!(not_hex.status, 400, "{}", not_hex.body);

    let unwanted = post(port, "/call/text/shout", r#"{"input":"hi","entropy":"07"}"#);
    assert_eq!(unwanted.status, 400, "{}", unwanted.body);

    host.shutdown();
}

#[test]
fn the_call_log_names_the_module_and_never_a_value() {
    let dir = scratch("log");
    let host = succeeded(serve::Host::start(registry(), Options::new(0, dir.path())));
    let port = host.port();

    let secret = request(
        port,
        "POST",
        "/call/probe/leak",
        &[("X-Qgate-Module", "signup-bot")],
        r#"{"input":"SENSITIVE-7f3a9c"}"#,
    );
    assert_eq!(secret.status, 200, "{}", secret.body);
    assert_eq!(
        field(&secret.json(), &["sensitive"]).as_bool(),
        Some(true),
        "the Module is told the Result is Sensitive"
    );
    let plain = post(port, "/call/probe/echo", r#"{"input":"plain-value-42"}"#);
    assert_eq!(plain.status, 200, "{}", plain.body);
    let rejected = request(
        port,
        "POST",
        "/call/probe/reject",
        &[("X-Qgate-Module", "odd \"name\" (v2)")],
        r#"{"input":"rejected-value-42"}"#,
    );
    assert_eq!(rejected.status, 422, "{}", rejected.body);
    let operation = post(
        port,
        "/call/text/shout",
        r#"{"input":"operation-value-42"}"#,
    );
    assert_eq!(operation.status, 200, "{}", operation.body);

    let log = get(port, "/log");
    let calls = field(&log.json(), &["calls"]).to_string();
    assert!(calls.contains("signup-bot"), "{calls}");
    assert!(calls.contains("probe.leak"), "{calls}");
    assert!(calls.contains("probe.echo"), "{calls}");
    assert!(
        calls.contains("probe.reject"),
        "a Failure is logged too: {calls}"
    );
    assert!(
        calls.contains("failure"),
        "the log says the Call failed: {calls}"
    );
    assert!(
        !calls.contains("operation-value-42") && !calls.contains("text.shout"),
        "an Operation touches nothing, so it is not recorded: {calls}"
    );
    for value in ["SENSITIVE-7f3a9c", "plain-value-42", "rejected-value-42"] {
        assert!(
            !calls.contains(value),
            "the log holds no value, found {value}: {calls}"
        );
    }

    let lines = std::fs::read_to_string(dir.path().join("call.log"));
    let lines: Vec<String> = succeeded(lines).lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 3, "one line per Call: {lines:?}");
    for line in &lines {
        let parsed: Value = succeeded(serde_json::from_str(line));
        for key in ["at", "module", "id", "outcome", "kind"] {
            assert!(parsed.get(key).is_some(), "no `{key}` in {line}");
        }
    }

    host.shutdown();
}

/// What holds a port, as far as the host can tell by asking.
enum Holder {
    /// Answers `GET /` as a qgate host with this pid and start time.
    Qgate(u64, &'static str),
    /// Answers, but not as a qgate host.
    Other,
    /// Accepts the connection and says nothing.
    Silent,
}

/// Holds a port for the test. Returns the listener, which must outlive the
/// use: dropping it frees the port.
fn occupy(holder: Holder) -> (TcpListener, u16) {
    let listener = succeeded(TcpListener::bind(("127.0.0.1", 0)));
    let port = succeeded(listener.local_addr()).port();
    let copy = succeeded(listener.try_clone());
    std::thread::spawn(move || {
        for stream in copy.incoming() {
            let mut stream = match stream {
                Ok(stream) => stream,
                Err(_) => return,
            };
            // Read to the blank line: a request can arrive in pieces.
            let mut seen = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        seen.extend_from_slice(&chunk[..count]);
                        if seen.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            let body = match &holder {
                Holder::Qgate(pid, started_at) => {
                    format!(r#"{{"name":"qgate","pid":{pid},"started_at":"{started_at}"}}"#)
                }
                Holder::Other => r#"{"name":"something-else"}"#.to_owned(),
                // Hold the connection open and say nothing, as a hung peer
                // does: the stream is parked, not dropped, so it is not closed.
                Holder::Silent => {
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(5));
                        drop(stream);
                    });
                    continue;
                }
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (listener, port)
}

fn refused(dir: &Path, port: u16) -> String {
    match serve::Host::start(registry(), Options::new(port, dir)) {
        Ok(host) => {
            host.shutdown();
            panic!("a taken port was bound");
        }
        Err(message) => message,
    }
}

/// Both ways out must be named, whatever the host could learn.
fn assert_remedies(message: &str) {
    assert!(message.contains("qgate serve --port 0"), "{message}");
    assert!(message.contains("serve.json"), "{message}");
    assert!(
        message.contains("stop the program holding the port"),
        "{message}"
    );
}

#[test]
fn a_taken_port_names_the_port_what_it_learned_and_the_remedies() {
    let dir = scratch("taken");

    // 1. The port answers as a qgate host: name it.
    let (_live, port) = occupy(Holder::Qgate(4242, "2026-12-08T00:00:00Z"));
    let message = refused(dir.path(), port);
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
    assert!(message.contains("already in use"), "{message}");
    assert!(
        message.contains("pid 4242") && message.contains("2026-12-08T00:00:00Z"),
        "the message names the host that answered: {message}"
    );
    assert_remedies(&message);

    // 2. The port answers, but not as a qgate host.
    let (_other, port) = occupy(Holder::Other);
    let message = refused(dir.path(), port);
    assert!(
        message.contains("not a qgate host"),
        "the message says what answered: {message}"
    );
    assert_remedies(&message);

    // 3. The port is held and says nothing: the message admits it.
    let (_silent, port) = occupy(Holder::Silent);
    let message = refused(dir.path(), port);
    assert!(
        message.contains("did not answer"),
        "the message must not claim an owner it could not identify: {message}"
    );
    assert_remedies(&message);
}

#[test]
fn a_failed_start_changes_nothing_on_disk() {
    let dir = scratch("untouched");
    let recorded = r#"{"port":1,"pid":4242,"started_at":"2026-12-08T00:00:00Z","version":"0.1.0"}"#;
    succeeded(std::fs::write(dir.path().join("serve.json"), recorded));
    let (_held, port) = occupy(Holder::Other);

    let message = refused(dir.path(), port);
    assert!(!message.is_empty());
    assert_eq!(
        succeeded(std::fs::read_to_string(dir.path().join("serve.json"))),
        recorded,
        "a failed start leaves serve.json exactly as it was"
    );
    assert_eq!(
        succeeded(std::fs::read_dir(dir.path())).count(),
        1,
        "a failed start creates no file of its own, call.log included"
    );
}
