//! The host: `qgate serve`. One loopback port, JSON on every path, one
//! `serve.json` written before the first request, and one line in the call
//! log per Call, holding the Result's Kind and never its value (DESIGN §9).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use qgate_core::{Entry, Error, Family, Registry};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// The port a Module finds the host on when it has no `serve.json` to read.
pub const DEFAULT_PORT: u16 = 8765;

/// The largest request body the host reads. A call is a handful of strings.
const MAX_BODY: usize = 1 << 20;

/// How long a shutdown waits for open requests before the host leaves anyway.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

/// Where the host listens and where it keeps `serve.json` and `call.log`.
pub struct Options {
    port: u16,
    dir: PathBuf,
}

impl Options {
    /// A host on `port`, keeping its files in `dir`. Port `0` lets the system
    /// choose; the chosen port is then written to `serve.json`.
    pub fn new(port: u16, dir: &Path) -> Self {
        Self {
            port,
            dir: dir.to_owned(),
        }
    }

    /// `%APPDATA%\qgate` on the default port: where a Module looks first.
    pub fn from_environment() -> std::result::Result<Self, String> {
        let appdata = std::env::var_os("APPDATA").ok_or_else(|| {
            "qgate serve: APPDATA is not set, so there is no directory for serve.json.\n  Set APPDATA to your roaming profile directory and run qgate serve again."
                .to_owned()
        })?;
        Ok(Self::new(
            DEFAULT_PORT,
            &PathBuf::from(appdata).join("qgate"),
        ))
    }

    /// Listens on `port` instead: `--port <n>`.
    pub fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }
}

/// A running host. Dropping it stops the listener.
pub struct Host {
    port: u16,
    stop: Option<oneshot::Sender<()>>,
    finished: mpsc::Receiver<()>,
}

impl Host {
    /// Binds `127.0.0.1:<port>`, writes `serve.json`, and serves on its own
    /// thread. The error is the whole message to print, worded for the person
    /// who ran the command.
    pub fn start(registry: Registry, options: Options) -> std::result::Result<Host, String> {
        let address = SocketAddr::from(([127, 0, 0, 1], options.port));
        let listener = std::net::TcpListener::bind(address).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                port_in_use(options.port, &options.dir)
            } else {
                format!("qgate serve: cannot bind {address}: {error}")
            }
        })?;
        // Nothing is created before the bind succeeds: a start that fails
        // because the port is taken must leave the directory as it found it.
        // `port_in_use` above therefore reads `serve.json` from a directory
        // that may not exist yet, and takes the absent file as "no owner".
        std::fs::create_dir_all(&options.dir).map_err(|error| {
            format!(
                "qgate serve: cannot create {}: {error}",
                options.dir.display()
            )
        })?;
        let log = File::options()
            .create(true)
            .append(true)
            .open(options.dir.join("call.log"))
            .map_err(|error| {
                format!(
                    "qgate serve: cannot open {}: {error}",
                    options.dir.join("call.log").display()
                )
            })?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("qgate serve: cannot read the bound port: {error}"))?
            .port();

        let shared = Arc::new(Shared {
            registry: Arc::new(registry),
            port,
            pid: std::process::id(),
            started_at: iso_utc(unix_seconds()),
            started: Instant::now(),
            dir: options.dir,
            log: Mutex::new(log),
        });

        let record = json!({
            "port": port,
            "pid": shared.pid,
            "started_at": shared.started_at,
            "version": qgate_core::VERSION,
        });
        let serve_json = shared.dir.join("serve.json");
        std::fs::write(&serve_json, record.to_string()).map_err(|error| {
            format!(
                "qgate serve: cannot write {}: {error}",
                serve_json.display()
            )
        })?;

        let (stop, stop_rx) = oneshot::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(serve(listener, shared, stop_rx)),
                Err(error) => eprintln!("qgate serve: cannot start the host's runtime: {error}"),
            }
            let _ = finished_tx.send(());
        });

        Ok(Host {
            port,
            stop: Some(stop),
            finished: finished_rx,
        })
    }

    /// The port the host is listening on: the one asked for, or the one the
    /// system chose.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Stops the listener and waits, briefly, for open requests to finish.
    pub fn shutdown(self) {
        let mut host = self;
        host.signal();
        let _ = host.finished.recv_timeout(SHUTDOWN_GRACE);
    }

    fn signal(&mut self) {
        // Dropping the sender is the signal: the receiver wakes with an
        // error, the listener closes, and nothing is left listening.
        self.stop = None;
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.signal();
    }
}

/// Runs the host until Ctrl-C: `qgate serve`. Writes the one listening line
/// to stdout and nothing else; every problem goes to stderr.
pub fn run(registry: Registry, options: Options) -> ExitCode {
    let host = match Host::start(registry, options) {
        Ok(host) => host,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    println!("qgate serve listening on http://127.0.0.1:{}", host.port);

    let interrupted = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map(|runtime| runtime.block_on(tokio::signal::ctrl_c()));
    match interrupted {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("qgate serve: cannot wait for Ctrl-C: {error}"),
        Err(error) => eprintln!("qgate serve: cannot start the host's runtime: {error}"),
    }
    host.shutdown();
    ExitCode::SUCCESS
}

async fn serve(listener: std::net::TcpListener, shared: Arc<Shared>, stop: oneshot::Receiver<()>) {
    if listener.set_nonblocking(true).is_err() {
        eprintln!("qgate serve: cannot listen: the port cannot be made non-blocking");
        return;
    }
    let listener = match TcpListener::from_std(listener) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("qgate serve: cannot listen: {error}");
            return;
        }
    };
    let router = Router::new()
        .route("/", get(root))
        .route("/tools", get(tools))
        .route("/services", get(services))
        .route("/call/{owner}/{member}", post(call))
        .route("/log", get(log))
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .layer(axum::middleware::from_fn(refuse_web_pages))
        .with_state(shared);
    let served = axum::serve(listener, router).with_graceful_shutdown(async {
        let _ = stop.await;
    });
    if let Err(error) = served.await {
        eprintln!("qgate serve: stopped: {error}");
    }
}

/// What every handler reads: the registry, and what the host knows about
/// itself.
struct Shared {
    registry: Arc<Registry>,
    port: u16,
    pid: u32,
    started_at: String,
    started: Instant,
    dir: PathBuf,
    log: Mutex<File>,
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn error(status: StatusCode, kind: &str, message: impl std::fmt::Display) -> Response {
    reply(
        status,
        json!({ "error": { "kind": kind, "message": message.to_string() } }),
    )
}

/// Refuses every request a browser makes: the host answers programs only
/// (DESIGN §9 "No web pages"). A page can POST a Call that changes state
/// even when it may not read the answer, so the request is turned away
/// before it reaches a handler.
async fn refuse_web_pages(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if request.headers().contains_key("origin") {
        return error(
            StatusCode::FORBIDDEN,
            "usage",
            "the host answers programs, not web pages: a request that carries an Origin header is refused. Call it from a program, or give the page a server of its own that calls the host.",
        );
    }
    next.run(request).await
}

async fn root(State(shared): State<Arc<Shared>>) -> Response {
    reply(
        StatusCode::OK,
        json!({
            "name": "qgate",
            "version": qgate_core::VERSION,
            "port": shared.port,
            "pid": shared.pid,
            "started_at": shared.started_at,
            "uptime_seconds": shared.started.elapsed().as_secs(),
        }),
    )
}

async fn tools(State(shared): State<Arc<Shared>>) -> Response {
    reply(StatusCode::OK, listing(&shared.registry, Family::Tool))
}

async fn services(State(shared): State<Arc<Shared>>) -> Response {
    reply(StatusCode::OK, listing(&shared.registry, Family::Service))
}

fn listing(registry: &Registry, family: Family) -> Value {
    let entries: Vec<Value> = registry
        .entries()
        .filter(|entry| entry.family() == family)
        .map(entry_json)
        .collect();
    json!({
        match family {
            Family::Tool => "tools",
            Family::Service => "services",
        }: entries
    })
}

fn entry_json(entry: Entry<'_>) -> Value {
    let operation = entry.operation();
    json!({
        "id": entry.id(),
        "owner": entry.owner_id(),
        "name": operation.id(),
        "description": operation.description(),
        "accepts": operation.accepts(),
        "produces": operation.produces(),
        "needs_entropy": operation.needs_entropy(),
        "sensitive": operation.is_sensitive(),
        "effects": operation.effects(),
        "parameters": operation.parameters(),
    })
}

async fn log(State(shared): State<Arc<Shared>>) -> Response {
    let path = shared.dir.join("call.log");
    let calls: Vec<Value> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    reply(StatusCode::OK, json!({ "calls": calls }))
}

fn record(shared: &Shared, module: &str, id: &str, outcome: &str, kind: &str) {
    let line = json!({
        "at": iso_utc(unix_seconds()),
        "module": module,
        "id": id,
        "outcome": outcome,
        "kind": kind,
    });
    let written = shared
        .log
        .lock()
        .map(|mut file| writeln!(file, "{line}").map_err(|error| error.to_string()));
    if !matches!(written, Ok(Ok(()))) {
        eprintln!("qgate serve: cannot write the call log");
    }
}

async fn not_found(uri: Uri) -> Response {
    error(
        StatusCode::NOT_FOUND,
        "usage",
        format!(
            "no path `{uri}` on this host; the paths are: GET /, GET /tools, GET /services, POST /call/<tool>/<operation>, POST /call/<service>/<call>, GET /log"
        ),
    )
}

async fn method_not_allowed(method: Method, uri: Uri) -> Response {
    error(
        StatusCode::METHOD_NOT_ALLOWED,
        "usage",
        format!("`{method} {uri}` is the wrong method; a call is a POST"),
    )
}

/// The request body, read once: `{"input": "...", "values": {...},
/// "entropy": "<hex>"}`.
struct Request {
    input: String,
    values: BTreeMap<String, String>,
    entropy: Option<Vec<u8>>,
}

async fn call(
    State(shared): State<Arc<Shared>>,
    UrlPath((owner, member)): UrlPath<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let id = format!("{owner}.{member}");
    let entry = shared.registry.entry(&id);
    let needs_entropy = entry
        .as_ref()
        .is_some_and(|entry| entry.operation().needs_entropy());
    let is_call = entry.is_some_and(|entry| entry.family() == Family::Service);

    let request = match read_request(body, needs_entropy).await {
        Ok(request) => request,
        Err(message) => return error(StatusCode::BAD_REQUEST, "usage", message),
    };

    let registry = Arc::clone(&shared.registry);
    let called = id.clone();
    let joined = tokio::task::spawn_blocking(move || {
        registry.call(
            &called,
            &request.input,
            &request.values,
            request.entropy.as_deref(),
        )
    })
    .await;
    let outcome = match joined {
        Ok(outcome) => outcome,
        Err(failure) => Err(Error::Internal(format!(
            "{id} could not be collected: {failure}"
        ))),
    };

    let module = module_name(&headers);
    match outcome {
        Ok(result) => {
            if is_call {
                record(&shared, &module, &id, "result", &kind_name(result.kind()));
            }
            reply(
                StatusCode::OK,
                json!({
                    "value": result.value(),
                    "kind": result.kind(),
                    "sensitive": result.is_sensitive(),
                }),
            )
        }
        Err(failure) => {
            let status = match failure {
                Error::Usage(_) => StatusCode::BAD_REQUEST,
                Error::Failure(_) => StatusCode::UNPROCESSABLE_ENTITY,
                Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            if is_call {
                record(&shared, &module, &id, "error", failure.kind());
            }
            let message = failure_text(&failure);
            error(status, failure.kind(), message)
        }
    }
}

/// The message on its own: the kind is already a field beside it.
fn failure_text(failure: &Error) -> String {
    match failure {
        Error::Usage(message) | Error::Failure(message) | Error::Internal(message) => {
            message.clone()
        }
    }
}

fn kind_name(kind: qgate_core::Kind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

fn module_name(headers: &HeaderMap) -> String {
    let name = headers
        .get("x-qgate-module")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let name: String = name
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || "-_.".contains(*character))
        .take(64)
        .collect();
    if name.is_empty() {
        "-".to_owned()
    } else {
        name
    }
}

async fn read_request(body: Body, needs_entropy: bool) -> std::result::Result<Request, String> {
    let bytes = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|error| {
            format!(
                "the request body could not be read, or is larger than {MAX_BODY} bytes: {error}"
            )
        })?;
    let parsed: Value = serde_json::from_slice(&bytes)
        .map_err(|why| format!("the request body is not JSON: {why}"))?;
    let object = match parsed.as_object() {
        Some(object) => object,
        None => return Err("the request body must be a JSON object".to_owned()),
    };

    let mut request = Request {
        input: String::new(),
        values: BTreeMap::new(),
        entropy: None,
    };
    for (key, value) in object {
        match key.as_str() {
            "input" => {
                request.input = value
                    .as_str()
                    .ok_or_else(|| "`input` must be a string".to_owned())?
                    .to_owned();
            }
            "values" => {
                let entries = match value.as_object() {
                    Some(entries) => entries,
                    None => {
                        return Err(
                            "`values` must be an object of Parameter name to value".to_owned()
                        );
                    }
                };
                for (name, value) in entries {
                    let text = match value {
                        Value::String(text) => text.clone(),
                        Value::Number(number) => number.to_string(),
                        Value::Bool(flag) => if *flag { "on" } else { "off" }.to_owned(),
                        other => {
                            return Err(format!(
                                "value for `{name}` must be a string, a number, or true or false, not {other}"
                            ));
                        }
                    };
                    request.values.insert(name.clone(), text);
                }
            }
            "entropy" => {
                let hex = value
                    .as_str()
                    .ok_or_else(|| "`entropy` must be a string of hex digits".to_owned())?;
                request.entropy = Some(hex_bytes(hex)?);
            }
            other => {
                return Err(format!(
                    "the request has no field named `{other}`; the fields are: input, values, entropy"
                ));
            }
        }
    }

    if request.entropy.is_none() && needs_entropy {
        let mut drawn = [0u8; 32];
        if getrandom::fill(&mut drawn).is_err() {
            return Err("the host could not draw Entropy from the operating system".to_owned());
        }
        request.entropy = Some(drawn.to_vec());
    }
    Ok(request)
}

fn hex_bytes(text: &str) -> std::result::Result<Vec<u8>, String> {
    let digits = text.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return Err("`entropy` must have an even number of hex digits".to_owned());
    }
    digits
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).map_err(|_| "`entropy` is not hex".to_owned())?;
            u8::from_str_radix(pair, 16).map_err(|_| format!("`entropy` is not hex at `{pair}`"))
        })
        .collect()
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Seconds since 1970 as `1970-01-01T00:00:00Z`: the one shape every Module
/// can parse.
fn iso_utc(seconds: u64) -> String {
    let (year, month, day) = civil_from_days(i64::try_from(seconds / 86_400).unwrap_or(i64::MAX));
    let rest = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// The calendar date `days` after 1970-01-01, proleptic Gregorian.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_step = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_step + 2) / 5 + 1;
    let month = if month_step < 10 {
        month_step + 3
    } else {
        month_step - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// What holds a taken port, as far as asking it can tell.
enum Occupant {
    /// Answered `GET /` as a qgate host: its pid and start time.
    Qgate(u64, String),
    /// Answered, but not with a qgate host's reply.
    Other,
    /// Gave no complete reply in time.
    Unanswered,
}

fn port_in_use(port: u16, dir: &Path) -> String {
    let serve_json = dir.join("serve.json");
    let mut message =
        format!("qgate serve: cannot bind 127.0.0.1:{port} — the address is already in use.");
    let owner = match occupant(port) {
        Occupant::Qgate(pid, started_at) => {
            format!("Another qgate is running here: pid {pid}, started {started_at}.")
        }
        Occupant::Other => "The program answering on the port is not a qgate host.".to_owned(),
        Occupant::Unanswered => "The port is held by something that did not answer.".to_owned(),
    };
    let _ = write!(message, "\n  {owner}");
    let _ = write!(
        message,
        "\n  Fix one of:\n    qgate serve --port <n>      use another fixed port\n    qgate serve --port 0        let the system choose, then read the port from\n                                {}\n    stop the program holding the port, then run qgate serve again",
        serve_json.display()
    );
    message
}

/// Asks whatever holds `port` whether it is a qgate host.
fn occupant(port: u16) -> Occupant {
    let asked = (|| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .ok()?;
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .ok()?;
        let mut raw = Vec::new();
        stream.take(1 << 20).read_to_end(&mut raw).ok()?;
        let split = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
        Some(raw[split + 4..].to_vec())
    })();
    let body = match asked {
        Some(body) => body,
        None => return Occupant::Unanswered,
    };
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return Occupant::Other,
    };
    match (
        value["name"].as_str(),
        value["pid"].as_u64(),
        value["started_at"].as_str(),
    ) {
        (Some("qgate"), Some(pid), Some(started_at)) => Occupant::Qgate(pid, started_at.to_owned()),
        _ => Occupant::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_utc_names_known_instants() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(86_400), "1970-01-02T00:00:00Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_000_000_000), "2001-09-09T01:46:40Z");
    }

    #[test]
    fn hex_bytes_reads_pairs_and_rejects_the_rest() {
        assert_eq!(hex_bytes("07ff"), Ok(vec![7, 255]));
        assert_eq!(hex_bytes(""), Ok(Vec::new()));
        assert!(hex_bytes("7").is_err());
        assert!(hex_bytes("zz").is_err());
    }
}
