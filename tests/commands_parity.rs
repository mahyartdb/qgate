//! Real-binary C2 parity and C4 canary tests for the Capability Commands
//! against a running Host: `mail:messages`, `mail:extract`, `proxy:import`,
//! `proxy:check`, `relay:terms`, `relay:deploy` (with the C4 canary), and
//! the seven list Commands (`identity:generate`, `llm:endpoints`, `llm:keys`,
//! `llm:requests`, `mail:domains`, `proxy:list`, `relay:list`).

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const CANARY_RELAY_CRED: &str = "sk-parity-cred-123456";
const CANARY_WG_PRIVATE_KEY: &str = "cGFyaXR5LXdnLXByaXZhdGUta2V5LTAwMTEyMjMzNDQ=";
const CANARY_WG_PUBLIC_KEY: &str = "cHVibGlja2V5MTIzNDU2Nzg5MDEyMzQ1Njc4OTAxMjM0NQ==";

const LIMIT: Duration = Duration::from_secs(120);
const STOP_LIMIT: Duration = Duration::from_secs(20);

/// Two tests in this binary start real Hosts; hold this while choosing a
/// port and starting the Host so they cannot pick the same free port.
static START_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn binary_name() -> &'static str {
    if cfg!(windows) { "qgate.exe" } else { "qgate" }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

fn sorted_top_level_keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .unwrap_or_else(|| panic!("expected JSON object, got: {value}"))
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn password_shown(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("Setup password: "))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn pid_shown(stdout: &str) -> Option<u32> {
    stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid:"))
        .and_then(|rest| rest.trim().parse::<u32>().ok())
}

/// Plain loopback HTTP/1.1 response (avoids redirect-following and TLS setup).
struct HttpResponse {
    status: u16,
    headers: Vec<String>,
    body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        let needle = format!("{}:", name.to_ascii_lowercase());
        self.headers
            .iter()
            .find_map(|line| line.strip_prefix(&needle).map(str::trim))
    }
}

fn decode_chunked(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = raw.windows(2).position(|w| w == b"\r\n") {
        let size_str = String::from_utf8_lossy(&raw[..pos]);
        let size_hex = size_str.split(';').next().unwrap_or_default().trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        raw = &raw[pos + 2..];
        if size == 0 || raw.len() < size {
            break;
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size..];
        if raw.starts_with(b"\r\n") {
            raw = &raw[2..];
        }
    }
    out
}

/// Send one loopback HTTP/1.1 request directly to `127.0.0.1:<port>` with
/// `Connection: close` so no proxy, redirect, or TLS provider interferes.
fn send_loopback_http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to loopback Host");
    // A login verifies bcrypt in the debug-built Host; a slow CI runner can
    // take many seconds, so the read timeout is generous.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(payload) = body {
        req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).expect("write HTTP request head");
    if let Some(payload) = body {
        stream.write_all(payload.as_bytes()).expect("write HTTP request body");
    }
    let _ = stream.flush();

    let mut raw = Vec::new();
    let read_error = stream.read_to_end(&mut raw).err();

    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or_else(|| {
        panic!(
            "malformed HTTP response to {method} {path} on 127.0.0.1:{port} (read error: {read_error:?}):\n{}",
            String::from_utf8_lossy(&raw)
        )
    });
    let head = String::from_utf8_lossy(&raw[..split]);
    let raw_body = &raw[split + 4..];

    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("invalid HTTP status line: `{status_line}`"));

    let mut is_chunked = false;
    let mut header_lines = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
            header_lines.push(format!("{}: {}", k.trim().to_ascii_lowercase(), v.trim()));
        }
    }

    let decoded_body = if is_chunked {
        String::from_utf8_lossy(&decode_chunked(raw_body)).into_owned()
    } else {
        String::from_utf8_lossy(raw_body).into_owned()
    };

    HttpResponse {
        status,
        headers: header_lines,
        body: decoded_body,
    }
}

struct Install {
    root: tempfile::TempDir,
    program: PathBuf,
    port: std::cell::Cell<u16>,
    host_pid: std::cell::Cell<Option<u32>>,
}

impl Install {
    fn new(name: &str) -> Self {
        let root = tempfile::Builder::new()
            .prefix(&format!("qgateway-c2-{name}-"))
            .tempdir()
            .unwrap();
        let program = root.path().join("program");
        std::fs::create_dir_all(&program).unwrap();
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        copy_folder(&manifest.join("public"), &program.join("public"));
        copy_folder(&manifest.join("resources"), &program.join("resources"));
        std::fs::copy(env!("CARGO_BIN_EXE_qgate"), program.join(binary_name())).unwrap();

        Self {
            root,
            program,
            port: std::cell::Cell::new(8000),
            host_pid: std::cell::Cell::new(None),
        }
    }

    fn port(&self) -> u16 {
        self.port.get()
    }

    /// Move the temp install's `.env` to a free loopback port so each test
    /// gets its own listener and `console_origin()` inside the Host always
    /// matches the port it serves.
    fn select_start_port(&self) -> u16 {
        let env_path = self.program.join(".env");
        let env_text = std::fs::read_to_string(&env_path).expect("init wrote .env");
        let fallback = free_loopback_port();
        let updated = env_text
            .lines()
            .map(|line| {
                if line.starts_with("SERVER_PORT=") {
                    format!("SERVER_PORT={fallback}")
                } else if line.starts_with("APP_URL=") {
                    format!("APP_URL=http://127.0.0.1:{fallback}")
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&env_path, format!("{updated}\n")).expect("update temp .env port");
        self.port.set(fallback);
        fallback
    }

    fn data_dir(&self) -> PathBuf {
        self.program.join("data")
    }

    fn run(&self, arguments: &[&str]) -> (i32, String, String) {
        let mut child = Command::new(self.program.join(binary_name()))
            .args(arguments)
            .current_dir(self.root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        // Drain stdout/stderr on dedicated threads so full pipe buffers cannot
        // stall the child before it exits.
        let stdout_pipe = child.stdout.take().unwrap();
        let stderr_pipe = child.stderr.take().unwrap();
        let out_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut pipe = stdout_pipe;
            let _ = pipe.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });
        let err_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut pipe = stderr_pipe;
            let _ = pipe.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });

        let deadline = Instant::now() + LIMIT;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("`qgate {}` did not finish within {LIMIT:?}", arguments.join(" "));
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        let status = child.wait().unwrap();
        let stdout = out_thread.join().unwrap();
        let stderr = err_thread.join().unwrap();
        (status.code().unwrap_or(-1), stdout, stderr)
    }

    fn wait_until_ready(&self) {
        let port = self.port();
        let deadline = Instant::now() + LIMIT;
        while Instant::now() < deadline {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let mut stream = stream;
                let probe = format!("GET /__qgateway HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
                if stream.write_all(probe.as_bytes()).is_ok() {
                    let mut reply = String::new();
                    let _ = stream.read_to_string(&mut reply);
                    let lower = reply.to_ascii_lowercase();
                    if reply.starts_with("HTTP/1.") && reply.contains(" 200") && lower.contains("x-qgateway-host:") {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("Host did not answer GET /__qgateway on 127.0.0.1:{port} with X-Qgateway-Host within {LIMIT:?}");
    }

    fn stop_and_wait(&self, data_dir: &str) {
        let _ = self.run(&["stop", "--data-dir", data_dir]);
        let deadline = Instant::now() + STOP_LIMIT;
        while Instant::now() < deadline {
            let (status_code, _, _) = self.run(&["status", "--data-dir", data_dir]);
            let pid_gone = self
                .host_pid
                .get()
                .is_none_or(|pid| app::host::process::started(pid).is_none());
            if status_code != 0 && pid_gone {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        let pid_alive = self
            .host_pid
            .get()
            .is_some_and(|pid| app::host::process::started(pid).is_some());
        if self.program.join("data").join("qgateway.pid").is_file() || pid_alive {
            self.stop_and_wait("data");
        }
    }
}

/// Minimal browser-shaped HTTP session against the real running Host.
struct BrowserSession {
    port: u16,
    origin: String,
    cookies: BTreeMap<String, String>,
}

impl BrowserSession {
    fn new(port: u16) -> Self {
        Self {
            port,
            origin: format!("http://127.0.0.1:{port}"),
            cookies: BTreeMap::new(),
        }
    }

    fn record_cookies(&mut self, response: &HttpResponse) {
        for line in &response.headers {
            let Some(raw_cookie) = line.strip_prefix("set-cookie:") else {
                continue;
            };
            let Some(pair) = raw_cookie.split(';').next() else {
                continue;
            };
            if let Some((name, value)) = pair.split_once('=') {
                let name = name.trim();
                let value = value.trim();
                if !name.is_empty() {
                    if value.is_empty() {
                        self.cookies.remove(name);
                    } else {
                        self.cookies.insert(name.to_owned(), value.to_owned());
                    }
                }
            }
        }
    }

    fn cookie_header(&self) -> String {
        self.cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn xsrf_token(&self) -> String {
        self.cookies
            .get("XSRF-TOKEN")
            .cloned()
            .expect("session holds XSRF-TOKEN cookie")
    }

    fn get(&mut self, path: &str) -> HttpResponse {
        let cookie = self.cookie_header();
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if !cookie.is_empty() {
            headers.push(("Cookie", &cookie));
        }
        let response = send_loopback_http(self.port, "GET", path, &headers, None);
        self.record_cookies(&response);
        response
    }

    fn post_json(&mut self, path: &str, body: &Value) -> HttpResponse {
        let cookie = self.cookie_header();
        let xsrf = self.xsrf_token();
        let payload = body.to_string();
        let headers = [
            ("Cookie", cookie.as_str()),
            ("Origin", self.origin.as_str()),
            ("X-XSRF-TOKEN", xsrf.as_str()),
            ("Content-Type", "application/json"),
        ];
        let response = send_loopback_http(self.port, "POST", path, &headers, Some(&payload));
        self.record_cookies(&response);
        response
    }
}

/// Sorted top-level keys of a JSON value, or of every element when the value
/// is an array (the Interface answers some Requests with a bare array).
fn sorted_top_level_shape(value: &Value) -> Vec<Vec<String>> {
    match value {
        Value::Array(items) if !items.is_empty() => items.iter().map(sorted_top_level_keys).collect(),
        Value::Array(_) => vec![],
        other => vec![sorted_top_level_keys(other)],
    }
}

/// C2: run one list Command against the running Host and the same Request
/// over the Interface, then require the same top-level JSON shape. Returns
/// both answers so a caller can look deeper.
fn assert_command_matches_interface(
    install: &Install,
    session: &mut BrowserSession,
    command: &str,
    path: &str,
    body: Option<&Value>,
) -> (Value, Value) {
    let (code, out, err) = install.run(&[command, "--data-dir", "data"]);
    assert_eq!(code, 0, "`{command}` must exit 0:\nstdout:\n{out}\nstderr:\n{err}");
    let command_json: Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("`{command}` stdout must be JSON ({e}):\n{out}"));

    let response = match body {
        Some(payload) => session.post_json(path, payload),
        None => session.get(path),
    };
    assert_eq!(
        response.status, 200,
        "Interface {path} must return 200:\n{}",
        response.body
    );
    let interface_json: Value =
        serde_json::from_str(&response.body).unwrap_or_else(|e| panic!("Interface {path} must answer JSON ({e})"));

    assert_eq!(
        sorted_top_level_shape(&command_json),
        sorted_top_level_shape(&interface_json),
        "C2 parity: `{command}` Command and Interface {path} must return identical top-level JSON keys"
    );
    (command_json, interface_json)
}

/// `init` a fresh install, start the real Host, and unlock the vault with the
/// one-time Setup password. Returns the password (for canary checks), the
/// Host pid, and a browser-shaped session that is logged in.
fn start_and_unlock(name: &str) -> (Install, String, u32, BrowserSession) {
    let install = Install::new(name);

    let (code, out, err) = install.run(&["init", "--data-dir", "data"]);
    assert_eq!(code, 0, "init must exit 0:\nstdout:\n{out}\nstderr:\n{err}");
    let setup_password = password_shown(&out);
    assert!(!setup_password.is_empty(), "init must print Setup password:\n{out}");

    let _started = START_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    install.select_start_port();
    let (code, out, err) = install.run(&["start", "--data-dir", "data"]);
    assert_eq!(code, 0, "start must exit 0:\nstdout:\n{out}\nstderr:\n{err}");
    let host_pid = pid_shown(&out).unwrap_or_else(|| panic!("start must print pid:\n{out}"));
    install.host_pid.set(Some(host_pid));
    install.wait_until_ready();
    drop(_started);

    // Browser-shaped login dance to unlock the Host vault (DESIGN.md §7).
    let mut session = BrowserSession::new(install.port());
    let login_page = session.get("/login");
    assert_eq!(
        login_page.status, 200,
        "GET /login must return 200:\n{}",
        login_page.body
    );

    let logged_in = session.post_json(
        "/login",
        &json!({
            "username": "admin",
            "password": setup_password,
        }),
    );
    assert!(
        (300..400).contains(&logged_in.status),
        "POST /login must redirect after unlocking vault, got {}:\n{}",
        logged_in.status,
        logged_in.body
    );
    let location = logged_in.header("location").unwrap_or_default();
    assert!(
        location == "/" || !location.ends_with("/login"),
        "POST /login must not bounce back to /login: location={location:?}"
    );

    (install, setup_password, host_pid, session)
}

#[test]
fn capability_commands_parity_and_canary_against_running_host() {
    let (install, setup_password, host_pid, mut session) = start_and_unlock("six-cmds");

    // 4a. `mail:extract`
    let (code, out, err) = install.run(&[
        "mail:extract",
        "--text",
        "Your verification code is 552200",
        "--data-dir",
        "data",
    ]);
    assert_eq!(code, 0, "mail:extract must exit 0:\nstdout:\n{out}\nstderr:\n{err}");
    assert!(
        out.contains("552200") && out.contains("codes"),
        "mail:extract stdout must contain `552200` and `codes`:\n{out}"
    );
    let extract_cmd_json: Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("mail:extract stdout must be JSON ({e}):\n{out}"));

    // 4b. `relay:terms`
    let (code, out, err) = install.run(&["relay:terms", "--platform", "cloudflare", "--data-dir", "data"]);
    assert_eq!(code, 0, "relay:terms must exit 0:\nstdout:\n{out}\nstderr:\n{err}");
    assert!(
        out.contains("Cloudflare"),
        "relay:terms stdout must mention Cloudflare:\n{out}"
    );
    let terms_cmd_json: Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("relay:terms stdout must be JSON ({e}):\n{out}"));

    // 4c. C2 parity over Interface for `mail:extract` and `relay:terms` (same top-level shape).
    let extract_api = session.post_json(
        "/api/mail/extract",
        &json!({ "text": "Your verification code is 552200" }),
    );
    assert_eq!(
        extract_api.status, 200,
        "Interface POST /api/mail/extract must return 200:\n{}",
        extract_api.body
    );
    let extract_api_json: Value =
        serde_json::from_str(&extract_api.body).expect("Interface /api/mail/extract returns JSON");
    assert_eq!(
        sorted_top_level_keys(&extract_cmd_json),
        sorted_top_level_keys(&extract_api_json),
        "C2 parity: mail:extract Command and Interface must return identical top-level JSON keys"
    );

    let terms_api = session.get("/api/relay/terms?platform=cloudflare");
    assert_eq!(
        terms_api.status, 200,
        "Interface GET /api/relay/terms must return 200:\n{}",
        terms_api.body
    );
    let terms_api_json: Value = serde_json::from_str(&terms_api.body).expect("Interface /api/relay/terms returns JSON");
    assert_eq!(
        sorted_top_level_keys(&terms_cmd_json),
        sorted_top_level_keys(&terms_api_json),
        "C2 parity: relay:terms Command and Interface must return identical top-level JSON keys"
    );

    // 4d. `proxy:import`
    let wg_conf = format!(
        "[Interface]\nPrivateKey = {CANARY_WG_PRIVATE_KEY}\nAddress = 10.0.0.2/32\n\
         [Peer]\nPublicKey = {CANARY_WG_PUBLIC_KEY}\nEndpoint = 198.51.100.1:51820\n\
         AllowedIPs = 0.0.0.0/0\n"
    );
    let (code, out, err) = install.run(&[
        "proxy:import",
        "--name",
        "wg-parity",
        "--kind",
        "wireguard",
        "--config",
        &wg_conf,
        "--data-dir",
        "data",
    ]);
    assert_eq!(code, 0, "proxy:import must exit 0:\nstdout:\n{out}\nstderr:\n{err}");
    assert!(
        !out.contains(CANARY_WG_PRIVATE_KEY) && !err.contains(CANARY_WG_PRIVATE_KEY),
        "proxy:import must never echo the WireGuard private key"
    );
    let proxy_import_json: Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("proxy:import stdout must be JSON ({e}):\n{out}"));
    let address = proxy_import_json["address"]
        .as_str()
        .unwrap_or_else(|| panic!("proxy:import JSON missing string `address`: {proxy_import_json}"));
    assert!(
        address.starts_with("socks5h://127.0.0.1:"),
        "proxy:import address must start with `socks5h://127.0.0.1:`, got `{address}`"
    );

    // 4e. `proxy:check`
    let (proxy_check_code, out, err) = install.run(&["proxy:check", "wg-parity", "--data-dir", "data"]);
    assert!(
        proxy_check_code == 0 || proxy_check_code == 2,
        "proxy:check must exit 0 or 2, got {proxy_check_code}:\nstdout:\n{out}\nstderr:\n{err}"
    );
    let proxy_check_json: Value = serde_json::from_str(&out).unwrap_or_else(|e| {
        panic!("proxy:check stdout must be JSON with `ok` field ({e}):\nstdout:\n{out}\nstderr:\n{err}")
    });
    assert!(
        proxy_check_json.get("ok").is_some(),
        "proxy:check JSON must contain `ok` field:\n{proxy_check_json}"
    );

    // 4f. `mail:messages` requires its Domain to be onboarded (otherwise 404).
    let domain_resp = session.post_json("/api/mail/domains", &json!({ "domain": "example.test" }));
    assert_eq!(
        domain_resp.status, 201,
        "onboarding example.test must return 201:\n{}",
        domain_resp.body
    );

    let (code, out, err) = install.run(&[
        "mail:messages",
        "--address",
        "someone@example.test",
        "--data-dir",
        "data",
    ]);
    assert_eq!(code, 0, "mail:messages must exit 0:\nstdout:\n{out}\nstderr:\n{err}");
    let messages_cmd_json: Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("mail:messages stdout must be JSON ({e}):\n{out}"));
    assert!(
        messages_cmd_json["emails"].is_array(),
        "mail:messages must return an `emails` array:\n{messages_cmd_json}"
    );

    let messages_api = session.get("/api/mail/messages?address=someone%40example.test");
    assert_eq!(
        messages_api.status, 200,
        "Interface GET /api/mail/messages must return 200:\n{}",
        messages_api.body
    );
    let messages_api_json: Value =
        serde_json::from_str(&messages_api.body).expect("Interface /api/mail/messages returns JSON");
    assert_eq!(
        sorted_top_level_keys(&messages_cmd_json),
        sorted_top_level_keys(&messages_api_json),
        "C2 parity: mail:messages Command and Interface must return identical top-level JSON keys"
    );

    // 4g. `relay:deploy` with the real transport bound and Netlify chosen:
    // the transport refuses honestly before any network call (502 -> CLI exit 1).
    // `call_host` reports non-2xx HTTP status on stderr without echoing the body,
    // so verify the CLI exit code + 502 diagnostic + zero Credential leak here,
    // and verify the 502 body naming the Netlify refusal over the Interface.
    let (relay_deploy_code, relay_deploy_out, relay_deploy_err) = install.run(&[
        "relay:deploy",
        "--name",
        "parity-relay",
        "--platform",
        "netlify",
        "--allowlist",
        "api.example.com",
        "--credential",
        CANARY_RELAY_CRED,
        "--acknowledge-terms",
        "--data-dir",
        "data",
    ]);
    assert!(
        relay_deploy_code == 1 || relay_deploy_code == 2,
        "relay:deploy with Netlify refused must exit 1 or 2, got {relay_deploy_code}:\n\
         stdout:\n{relay_deploy_out}\nstderr:\n{relay_deploy_err}"
    );
    assert!(
        !relay_deploy_out.contains(CANARY_RELAY_CRED) && !relay_deploy_err.contains(CANARY_RELAY_CRED),
        "relay:deploy must never leak Credential in stdout/stderr:\nstdout:\n{relay_deploy_out}\nstderr:\n{relay_deploy_err}"
    );
    assert!(
        relay_deploy_err.contains("502"),
        "relay:deploy stderr must report the honest 502 failure from the Host:\n{relay_deploy_err}"
    );

    let relay_api = session.post_json(
        "/api/relay/deploy",
        &json!({
            "name": "parity-relay",
            "platform": "netlify",
            "allowlist": ["api.example.com"],
            "platform_credential": CANARY_RELAY_CRED,
            "endpoint_url": null,
            "acknowledge_terms": true,
        }),
    );
    assert_eq!(
        relay_api.status, 502,
        "Interface POST /api/relay/deploy with Netlify refused must return 502:\n{}",
        relay_api.body
    );
    assert!(
        relay_api.body.to_ascii_lowercase().contains("netlify"),
        "Interface 502 response must clearly name the Netlify refusal:\n{}",
        relay_api.body
    );
    assert!(
        !relay_api.body.contains(CANARY_RELAY_CRED),
        "Interface 502 response must never leak Credential:\n{}",
        relay_api.body
    );

    // Sanity check: Interface still answers /api/version.
    let version = session.get("/api/version");
    assert_eq!(version.status, 200, "GET /api/version failed:\n{}", version.body);

    // 5. Stop the Host cleanly so `backup` can run and zero Host processes remain.
    install.stop_and_wait("data");
    assert!(
        app::host::process::started(host_pid).is_none(),
        "Host process (pid {host_pid}) must be gone after stop"
    );

    // 6. Take a Backup after the Commands ran, then run C4 canary checks over
    //    both `data/qgateway.log` and the latest `data/backups/*.sqlite`.
    let (code, out, err) = install.run(&["backup", "--data-dir", "data"]);
    assert_eq!(
        code, 0,
        "backup after stop must exit 0:\nstdout:\n{out}\nstderr:\n{err}"
    );

    let log_path = install.data_dir().join("qgateway.log");
    assert!(log_path.is_file(), "Host log must exist at {}", log_path.display());
    let log_bytes = std::fs::read(&log_path).expect("read Host log");
    for canary in [CANARY_RELAY_CRED, CANARY_WG_PRIVATE_KEY, setup_password.as_str()] {
        assert!(
            !contains_bytes(&log_bytes, canary.as_bytes()),
            "C4 canary violation: secret leaked into {}",
            log_path.display()
        );
    }

    let backups_dir = install.data_dir().join("backups");
    let latest_backup = std::fs::read_dir(&backups_dir)
        .expect("read backups dir")
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".sqlite"))
        })
        .max()
        .expect("at least one Backup .sqlite file must exist");

    let backup_bytes = std::fs::read(&latest_backup).expect("read latest Backup");
    assert!(
        contains_bytes(&backup_bytes, b"SQLite format 3"),
        "latest Backup must be a valid SQLite database: {}",
        latest_backup.display()
    );
    for canary in [CANARY_RELAY_CRED, CANARY_WG_PRIVATE_KEY, setup_password.as_str()] {
        assert!(
            !contains_bytes(&backup_bytes, canary.as_bytes()),
            "C4 canary violation: secret leaked into Backup {}",
            latest_backup.display()
        );
    }

    // 7. Drop install cleanly and verify temp dir is removed.
    let root_path = install.root.path().to_path_buf();
    drop(install);
    assert!(
        !root_path.exists(),
        "temp install directory must be cleaned up: {}",
        root_path.display()
    );
}

/// C2 for the seven Commands only proven with the Host down before: each runs
/// against a live Host, exits 0, prints valid JSON, and answers the same
/// top-level shape as its Request over the Interface.
///
/// One LLM Key, one traffic row, one Proxy and one Domain are created first
/// so the shape comparison is between populated answers. `llm:endpoints` is
/// compared with one Owner Endpoint on record, which a Command must not see.
#[test]
fn list_commands_match_the_interface_against_a_running_host() {
    let (install, _setup_password, _host_pid, mut session) = start_and_unlock("seven-cmds");

    // An Owner Endpoint on a loopback port nothing listens on: the `/v1`
    // call below is refused by the connection, which is the traffic row.
    let endpoint = session.post_json(
        "/api/llm/endpoints",
        &json!({
            "name": "parity-ep",
            "base_url": "http://127.0.0.1:9",
            "shape": "openai",
            "owner_owned": true,
            "models": [{ "model_id": "gpt-4o" }],
        }),
    );
    assert_eq!(endpoint.status, 201, "create Endpoint:\n{}", endpoint.body);

    let key = session.post_json("/api/llm/keys", &json!({ "name": "parity-key" }));
    assert_eq!(key.status, 201, "create LLM Key:\n{}", key.body);
    let llm_key = key.body.parse::<Value>().unwrap()["key"].as_str().unwrap().to_owned();
    assert!(
        llm_key.starts_with("qgk_"),
        "LLM Key plaintext is shown once: {}",
        key.body
    );

    // A Program call with that Key to the dead Endpoint: the connection is
    // refused, the Host records a 502 traffic row, and no upstream is needed.
    let refused = send_loopback_http(
        install.port(),
        "POST",
        "/v1/chat/completions",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {llm_key}")),
        ],
        Some(r#"{"model":"parity-ep/gpt-4o","messages":[{"role":"user","content":"hi"}]}"#),
    );
    assert!(
        refused.status == 502,
        "calling a dead Endpoint must record a 502 traffic row, got {}:\n{}",
        refused.status,
        refused.body
    );

    let proxy = session.post_json(
        "/api/proxy/import",
        &json!({ "name": "parity-list", "kind": "proxy_url", "url": "socks5h://127.0.0.1:9050" }),
    );
    assert_eq!(proxy.status, 200, "import Proxy:\n{}", proxy.body);

    let domain = session.post_json("/api/mail/domains", &json!({ "domain": "example.test" }));
    assert_eq!(domain.status, 201, "onboard Domain:\n{}", domain.body);

    // `identity:generate` writes nothing, so Command and Interface each
    // generate their own identity: same keys, never the same values.
    let (identity_cmd, identity_api) = assert_command_matches_interface(
        &install,
        &mut session,
        "identity:generate",
        "/api/identity/generate",
        Some(&json!({})),
    );
    assert_ne!(identity_cmd, identity_api, "two generations are two identities");

    // `llm:endpoints` hides Owner Endpoints from a caller with no Owner
    // Session, and a Command never carries one. Same shape, fewer rows.
    let (endpoints_cmd, endpoints_api) =
        assert_command_matches_interface(&install, &mut session, "llm:endpoints", "/api/llm/endpoints", None);
    assert_eq!(
        endpoints_api["data"].as_array().map(Vec::len),
        Some(1),
        "Interface lists the Owner Endpoint"
    );
    assert_eq!(
        endpoints_cmd["data"],
        json!([]),
        "llm:endpoints must not show an Owner Endpoint to a caller without an Owner Session"
    );

    // Each list reads one table in one order, so the Command must answer
    // the same rows as the Interface, not merely the same shape.
    let lists = [
        ("llm:keys", "/api/llm/keys", "/data", "name", "parity-key"),
        ("llm:requests", "/api/llm/requests", "/data", "endpoint", "parity-ep"),
        ("mail:domains", "/api/mail/domains", "", "domain", "example.test"),
        ("proxy:list", "/api/proxy", "/proxies", "name", "parity-list"),
    ];
    for (command, path, envelope, field, value) in lists {
        let (command_json, interface_json) =
            assert_command_matches_interface(&install, &mut session, command, path, None);
        assert_eq!(
            command_json, interface_json,
            "`{command}` must answer the same rows as {path}"
        );
        assert!(
            !command_json.to_string().contains(&llm_key),
            "`{command}` must never return the LLM Key plaintext:\n{command_json}"
        );
        let rows = command_json
            .pointer(envelope)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("`{command}` must answer rows at `{envelope}`:\n{command_json}"));
        assert!(
            rows.iter().any(|row| row[field] == value),
            "`{command}` must list `{field}` = `{value}`:\n{command_json}"
        );
    }

    let (relays_cmd, _) = assert_command_matches_interface(&install, &mut session, "relay:list", "/api/relay", None);
    assert!(
        relays_cmd["relays"].is_array(),
        "relay:list must answer a `relays` array:\n{relays_cmd}"
    );

    install.stop_and_wait("data");
}
