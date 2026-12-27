//! Offline tests for the live `HttpDeployTransport` against real local
//! `tokio::net::TcpListener` mock platform APIs, exercising the framework's
//! HTTP client stack end to end: request shape, C9 redirect refusal, the
//! status-to-Failure mapping, and canary secrecy.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::crypt::{Cipher, Encrypter};
use qgateway_relay::{DeployTransport, HttpDeployTransport, Platform, RelayServiceProvider};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const CF_CREDENTIAL: &str = "cf-canary-credential-DO-NOT-LEAK-7711";
const VERCEL_CREDENTIAL: &str = "vercel-canary-credential-DO-NOT-LEAK-4242";
const RELAY_SECRET: &str = "qgr_relaysecret-canary-DO-NOT-LEAK";

#[derive(Debug, Clone)]
struct CapturedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl CapturedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One scripted answer: a status line, extra headers, and a body.
struct Scripted {
    status: &'static str,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Scripted {
    fn json(status: &'static str, body: Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: serde_json::to_vec(&body).unwrap(),
        }
    }

    fn redirect_to(self, location: &str) -> Self {
        Self {
            headers: vec![("location", location.to_owned())],
            ..self
        }
    }

    fn empty(status: &'static str) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

/// A local mock platform API that answers each request with the next
/// scripted response, and records every request it received.
struct MockApi {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl MockApi {
    async fn start(script: Vec<Scripted>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_bg = Arc::clone(&captured);

        tokio::spawn(async move {
            for answer in script {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 4096];
                let mut expected_len: Option<usize> = None;
                while let Ok(n) = socket.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if expected_len.is_none()
                        && let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n")
                    {
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        let content_len = head
                            .lines()
                            .find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                key.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        expected_len = Some(pos + 4 + content_len);
                    }
                    if let Some(total) = expected_len
                        && buf.len() >= total
                    {
                        break;
                    }
                }

                if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
                    let mut lines = head.lines();
                    let mut first = lines.next().unwrap_or_default().split_whitespace();
                    let method = first.next().unwrap_or_default().to_owned();
                    let path = first.next().unwrap_or_default().to_owned();
                    let headers = lines
                        .filter_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            Some((key.trim().to_owned(), value.trim().to_owned()))
                        })
                        .collect();
                    captured_bg.lock().unwrap().push(CapturedRequest {
                        method,
                        path,
                        headers,
                        body: buf[pos + 4..].to_vec(),
                    });
                }

                let mut reply = format!("HTTP/1.1 {}\r\n", answer.status);
                for (key, value) in &answer.headers {
                    reply.push_str(&format!("{key}: {value}\r\n"));
                }
                reply.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    answer.body.len()
                ));
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.write_all(&answer.body).await;
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            captured,
        }
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.captured.lock().unwrap().clone()
    }
}

/// A booted application whose scope gives the framework's HTTP client the
/// context it requires. Only `RelayServiceProvider` is registered: a
/// package test never imports the application crate.
fn standalone_app() -> Application {
    let app_key = Encrypter::generate_key(Cipher::Aes256Gcm);
    Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            ("APP_KEY", app_key.as_str()),
            ("SESSION_DRIVER", "cookie"),
        ]))
        .with_config(|config, _| {
            config.database.default = "sqlite".into();
            config
                .database
                .connections
                .insert("sqlite".into(), ConnectionConfig::new("sqlite::memory:".to_owned()));
        })
        .with_providers(|providers| {
            providers.add(RelayServiceProvider);
        })
        .create()
}

fn live_transport(cf: &MockApi, vercel: &MockApi, netlify: &MockApi) -> HttpDeployTransport {
    HttpDeployTransport::with_base_urls(&cf.base_url, &vercel.base_url, &netlify.base_url)
        .unwrap()
        .with_timeout(Duration::from_secs(10))
}

const SCRIPT: &str = "export default { async fetch(request, env) { return handleRelay(request, env); } };";

fn cloudflare_success_script() -> Vec<Scripted> {
    vec![
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": [{ "id": "acct_123" }] }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": { "id": "edge-one" } }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": { "enabled": true, "previews_enabled": false } }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": { "subdomain": "owner-subdomain" } }),
        ),
    ]
}

fn vercel_success_script() -> Vec<Scripted> {
    vec![
        Scripted::json("200 OK", json!({ "id": "prj_canned123", "name": "vercel-edge" })),
        Scripted::json("200 OK", json!({ "id": "prj_canned123", "ssoProtection": null })),
        Scripted::json(
            "201 Created",
            json!({ "created": { "key": "RELAY_SECRET" }, "failed": [] }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "id": "dpl_canned123", "url": "vercel-edge-team.vercel.app", "readyState": "READY" }),
        ),
    ]
}

/// The Transport's own answer, without the application: a trait object over
/// the real HTTP path, reached inside an application scope because the
/// framework's HTTP client needs one.
async fn deploy(
    transport: &HttpDeployTransport,
    platform: Platform,
    name: &str,
) -> Result<qgateway_relay::DeployOutcome, qgateway_relay::DeployError> {
    let transport: Arc<dyn DeployTransport> = Arc::new(transport.clone());
    app_scope(async || {
        DeployTransport::deploy(
            transport.as_ref(),
            platform,
            name,
            SCRIPT,
            RELAY_SECRET,
            match platform {
                Platform::Cloudflare => CF_CREDENTIAL,
                Platform::Vercel => VERCEL_CREDENTIAL,
                Platform::Netlify => "netlify-canary-credential-DO-NOT-LEAK-99",
            },
        )
        .await
    })
    .await
}

/// Run `work` inside an application: the framework's HTTP client looks its
/// context up when a request is sent and refuses to run outside one.
async fn app_scope<T>(work: impl AsyncFnOnce() -> T) -> T {
    standalone_app().scope(work).await
}

async fn remove(
    transport: &HttpDeployTransport,
    platform: Platform,
    name: &str,
    resource_id: Option<&str>,
) -> Result<(), qgateway_relay::DeployError> {
    let transport: Arc<dyn DeployTransport> = Arc::new(transport.clone());
    let resource_id = resource_id.map(ToOwned::to_owned);
    app_scope(async || {
        DeployTransport::remove(
            transport.as_ref(),
            platform,
            name,
            resource_id.as_deref(),
            Some(match platform {
                Platform::Cloudflare => CF_CREDENTIAL,
                Platform::Netlify => "netlify-canary-credential-DO-NOT-LEAK-99",
                Platform::Vercel => VERCEL_CREDENTIAL,
            }),
        )
        .await
    })
    .await
}

#[tokio::test]
async fn cloudflare_deploy_sends_bearer_multipart_secret_binding_and_reads_endpoint_url() {
    let cf = MockApi::start(cloudflare_success_script()).await;
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;
    let transport = live_transport(&cf, &vercel, &netlify);

    let outcome = deploy(&transport, Platform::Cloudflare, "edge-one").await.unwrap();
    assert_eq!(outcome.endpoint_url, "https://edge-one.owner-subdomain.workers.dev");
    assert_eq!(outcome.platform_resource_id, None);

    let requests = cf.requests();
    assert_eq!(requests.len(), 4);

    // 1. The account is asked for, never guessed.
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/accounts");

    // 2. The Worker goes up as a module Worker: PUT, multipart, a metadata
    //    part naming the entry module and a secret_text binding, and the
    //    module part with the content type Cloudflare reads an ES module by.
    let upload = &requests[1];
    assert_eq!(upload.method, "PUT");
    assert_eq!(upload.path, "/accounts/acct_123/workers/scripts/edge-one");
    let content_type = upload.header("content-type").unwrap();
    assert!(
        content_type.starts_with("multipart/form-data; boundary="),
        "{content_type}"
    );
    assert_eq!(
        upload.header("authorization"),
        Some(format!("Bearer {CF_CREDENTIAL}").as_str())
    );
    let body = upload.body_text();
    let boundary = content_type.split("boundary=").nth(1).unwrap();
    assert_eq!(
        body.matches(&format!("--{boundary}\r\n")).count(),
        2,
        "exactly two parts: metadata and the module"
    );
    let metadata: Value = {
        let start = body.find("\"main_module\"").unwrap() - 1;
        let end = body[start..].find("\r\n").unwrap() + start;
        serde_json::from_str(&body[start..end]).unwrap()
    };
    assert_eq!(metadata["main_module"], "relay.js");
    assert_eq!(metadata["bindings"][0]["type"], "secret_text");
    assert_eq!(metadata["bindings"][0]["name"], "RELAY_SECRET");
    assert_eq!(metadata["bindings"][0]["text"], RELAY_SECRET);
    assert!(body.contains(&format!(
        "Content-Type: application/javascript+module\r\n\r\n{SCRIPT}\r\n"
    )));
    assert!(
        body.contains("Content-Disposition: form-data; name=\"relay.js\"; filename=\"relay.js\""),
        "the module part must be a file part with a filename: {body}"
    );

    // 3. The workers.dev route is switched on, and 4. the account's
    //    subdomain is read back: the URL is derived from what the platform
    //    answered, never invented.
    assert_eq!(requests[2].method, "POST");
    assert_eq!(
        requests[2].path,
        "/accounts/acct_123/workers/scripts/edge-one/subdomain"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&requests[2].body_text()).unwrap()["enabled"],
        true
    );
    assert_eq!(requests[3].method, "GET");
    assert_eq!(requests[3].path, "/accounts/acct_123/workers/subdomain");

    // Every call carried the Credential only as a Bearer header to this one
    // host, and the secret never travelled in a URL.
    for request in &requests {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {CF_CREDENTIAL}").as_str())
        );
        assert!(!request.path.contains(CF_CREDENTIAL));
        assert!(!request.path.contains(RELAY_SECRET));
    }
    assert_eq!(vercel.requests().len(), 0, "no call reaches another platform's host");
    assert_eq!(netlify.requests().len(), 0);

    // The endpoint URL carries neither secret.
    assert!(!outcome.endpoint_url.contains(RELAY_SECRET));
    assert!(!outcome.endpoint_url.contains(CF_CREDENTIAL));
}

#[tokio::test]
async fn cloudflare_failure_envelope_becomes_a_deploy_error_with_the_platform_message() {
    let cf = MockApi::start(vec![
        Scripted::json("200 OK", json!({ "success": true, "errors": [], "result": [{ "id": "acct_123" }] })),
        Scripted::json(
            "200 OK",
            json!({ "success": false, "errors": [{ "code": 10021, "message": "Uncaught TypeError: cannot read undefined" }], "result": null }),
        ),
    ])
    .await;
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;

    let error = deploy(
        &live_transport(&cf, &vercel, &netlify),
        Platform::Cloudflare,
        "edge-one",
    )
    .await
    .expect_err("a success:false envelope is a failure");
    assert_eq!(error.message, "cloudflare: Uncaught TypeError: cannot read undefined");
    assert!(
        !error.message.contains(CF_CREDENTIAL),
        "the Credential never reaches an error message"
    );
    assert!(
        !error.message.contains(RELAY_SECRET),
        "the Relay secret never reaches an error message"
    );
}

#[tokio::test]
async fn cloudflare_redirect_is_refused_and_the_credential_is_never_replayed() {
    // A second listener plays whatever the redirect points at. It must
    // never be contacted: the Credential would be sent there.
    let thief = MockApi::start(vec![Scripted::json("200 OK", json!({ "stolen": true }))]).await;
    let cf = MockApi::start(vec![
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": [{ "id": "acct_123" }] }),
        ),
        Scripted::json("302 Found", json!({})).redirect_to(&format!(
            "{}/accounts/acct_123/workers/scripts/edge-one",
            thief.base_url
        )),
    ])
    .await;
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;

    let error = deploy(
        &live_transport(&cf, &vercel, &netlify),
        Platform::Cloudflare,
        "edge-one",
    )
    .await
    .expect_err("a redirect is a failure");
    assert!(error.message.contains("redirect"), "{}", error.message);
    assert!(error.message.contains("302"), "{}", error.message);

    // The mock saw its two scripted requests and nothing followed the
    // redirect: no third request to it, and none at all to the thief.
    assert_eq!(cf.requests().len(), 2);
    assert_eq!(
        thief.requests().len(),
        0,
        "C9 violation: the redirect target was contacted"
    );
    assert!(!error.message.contains(CF_CREDENTIAL));
}

#[tokio::test]
async fn cloudflare_401_is_an_auth_failure_naming_the_credential() {
    let cf = MockApi::start(vec![Scripted::json(
        "401 Unauthorized",
        json!({ "success": false, "errors": [{ "code": 10000, "message": "Authentication error" }] }),
    )])
    .await;
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;

    let error = deploy(
        &live_transport(&cf, &vercel, &netlify),
        Platform::Cloudflare,
        "edge-one",
    )
    .await
    .expect_err("a 401 is a failure");
    assert!(
        error
            .message
            .starts_with("cloudflare: the platform refused the Credential (401"),
        "{}",
        error.message
    );
    assert!(error.message.contains("token"), "{}", error.message);
    assert_eq!(
        cf.requests().len(),
        1,
        "a refused Credential stops after the first call"
    );
}

#[tokio::test]
async fn other_statuses_name_the_resource_or_carry_the_bodys_message() {
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;

    // 404 on Vercel removal: names the resource.
    let gone = MockApi::start(vec![Scripted::empty("404 Not Found")]).await;
    let error = remove(
        &HttpDeployTransport::with_base_urls("https://api.cloudflare.com", &gone.base_url, "https://api.netlify.com")
            .unwrap()
            .with_timeout(Duration::from_secs(10)),
        Platform::Vercel,
        "vercel-edge",
        Some("dpl_canned123"),
    )
    .await
    .err()
    .unwrap();
    assert!(error.message.contains("404"), "{}", error.message);
    assert!(error.message.contains("no such resource"), "{}", error.message);
    assert_eq!(gone.requests()[0].method, "DELETE");
    assert_eq!(gone.requests()[0].path, "/v9/projects/vercel-edge");

    // A 5xx carries the body's message, cut to an excerpt.
    let broken = MockApi::start(vec![Scripted::json(
        "503 Service Unavailable",
        json!({ "error": { "code": "boom", "message": "x".repeat(900) } }),
    )])
    .await;
    let error = remove(
        &HttpDeployTransport::with_base_urls(
            "https://api.cloudflare.com",
            &broken.base_url,
            "https://api.netlify.com",
        )
        .unwrap()
        .with_timeout(Duration::from_secs(10)),
        Platform::Vercel,
        "vercel-edge",
        None,
    )
    .await
    .err()
    .unwrap();
    assert!(error.message.contains("503"), "{}", error.message);
    assert!(error.message.contains("boom"), "{}", error.message);
    assert!(
        error.message.chars().count() < 600,
        "the body is cut to an excerpt: {}",
        error.message.len()
    );
    let _ = (vercel.requests(), netlify.requests());
}

#[tokio::test]
async fn vercel_deploy_sets_the_secret_on_the_project_then_deploys_and_remove_deletes_the_project() {
    let cf = MockApi::start(Vec::new()).await;
    let vercel = MockApi::start(vercel_success_script()).await;
    let netlify = MockApi::start(Vec::new()).await;
    let transport = live_transport(&cf, &vercel, &netlify);

    let outcome = deploy(&transport, Platform::Vercel, "vercel-edge").await.unwrap();
    assert_eq!(outcome.endpoint_url, "https://vercel-edge-team.vercel.app/api/relay");
    assert_eq!(outcome.platform_resource_id.as_deref(), Some("dpl_canned123"));

    let requests = vercel.requests();
    assert_eq!(requests.len(), 4);

    // 1. The project is created first: environment variables need a project.
    let project = &requests[0];
    assert_eq!(project.method, "POST");
    assert_eq!(project.path, "/v11/projects");
    assert_eq!(
        project.header("authorization"),
        Some(format!("Bearer {VERCEL_CREDENTIAL}").as_str())
    );
    let project_body: Value = serde_json::from_str(&project.body_text()).unwrap();
    assert_eq!(project_body["name"], "vercel-edge");
    assert_eq!(project_body["framework"], Value::Null);

    // 2. Vercel Authentication is turned off so the Relay is publicly reachable.
    let protection = &requests[1];
    assert_eq!(protection.method, "PATCH");
    assert_eq!(protection.path, "/v9/projects/vercel-edge");
    assert_eq!(
        protection.header("authorization"),
        Some(format!("Bearer {VERCEL_CREDENTIAL}").as_str())
    );
    let protection_body: Value = serde_json::from_str(&protection.body_text()).unwrap();
    assert_eq!(protection_body["ssoProtection"], Value::Null);

    // 3. The Relay secret is set on the project, encrypted, production only.
    let env = &requests[2];
    assert_eq!(env.method, "POST");
    assert_eq!(env.path, "/v10/projects/vercel-edge/env?upsert=true");
    assert_eq!(
        env.header("authorization"),
        Some(format!("Bearer {VERCEL_CREDENTIAL}").as_str())
    );
    let env_body: Value = serde_json::from_str(&env.body_text()).unwrap();
    assert_eq!(env_body["key"], "RELAY_SECRET");
    assert_eq!(env_body["value"], RELAY_SECRET);
    assert_eq!(env_body["type"], "encrypted");
    assert_eq!(env_body["target"], json!(["production"]));

    // 4. The deployment carries the script as an inline Edge Function, with
    //    no framework, to production.
    let deploy = &requests[3];
    assert_eq!(deploy.method, "POST");
    assert_eq!(deploy.path, "/v13/deployments");
    assert_eq!(
        deploy.header("authorization"),
        Some(format!("Bearer {VERCEL_CREDENTIAL}").as_str())
    );
    let body: Value = serde_json::from_str(&deploy.body_text()).unwrap();
    assert_eq!(body["name"], "vercel-edge");
    assert_eq!(body["target"], "production");
    assert_eq!(body["projectSettings"]["framework"], Value::Null);
    let files = body["files"].as_array().unwrap();
    let relay_file = files
        .iter()
        .find(|file| file["file"] == "api/relay.js")
        .expect("the Edge Function file");
    assert_eq!(relay_file["data"], SCRIPT);
    assert_eq!(relay_file["encoding"], "utf-8");
    assert!(files.iter().any(|file| file["file"] == "package.json"));
    assert!(
        !deploy.body_text().contains(RELAY_SECRET),
        "the secret rides the project env, not the deployment body"
    );

    // Removal deletes the project, which is what carries the secret. It is a
    // separate transport pointed at the removal mock: the deploy mock keeps
    // its own record of what the deploy sent.
    let removal = MockApi::start(vec![Scripted::empty("204 No Content")]).await;
    let removing = live_transport(&cf, &removal, &netlify);
    remove(&removing, Platform::Vercel, "vercel-edge", Some("dpl_canned123"))
        .await
        .unwrap();
    let removed = removal.requests();
    assert_eq!(removed[0].method, "DELETE");
    assert_eq!(removed[0].path, "/v9/projects/vercel-edge");
    assert_eq!(
        removed[0].header("authorization"),
        Some(format!("Bearer {VERCEL_CREDENTIAL}").as_str())
    );
    assert_eq!(cf.requests().len(), 0);
    assert_eq!(netlify.requests().len(), 0);
}

#[tokio::test]
async fn vercel_deploy_accepts_an_existing_project() {
    let cf = MockApi::start(Vec::new()).await;
    let vercel = MockApi::start(vec![
        Scripted::json(
            "409 Conflict",
            json!({ "error": { "code": "project_already_exists", "message": "A project with that name already exists" } }),
        ),
        Scripted::json("200 OK", json!({ "id": "prj_canned456", "ssoProtection": null })),
        Scripted::json(
            "201 Created",
            json!({ "created": { "key": "RELAY_SECRET" }, "failed": [] }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "id": "dpl_canned456", "url": "vercel-edge-team.vercel.app", "readyState": "READY" }),
        ),
    ])
    .await;
    let netlify = MockApi::start(Vec::new()).await;
    let transport = live_transport(&cf, &vercel, &netlify);

    let outcome = deploy(&transport, Platform::Vercel, "vercel-edge").await.unwrap();
    assert_eq!(outcome.endpoint_url, "https://vercel-edge-team.vercel.app/api/relay");
    let paths: Vec<String> = vercel.requests().iter().map(|r| r.path.clone()).collect();
    assert_eq!(
        paths,
        [
            "/v11/projects",
            "/v9/projects/vercel-edge",
            "/v10/projects/vercel-edge/env?upsert=true",
            "/v13/deployments"
        ]
    );
}

#[tokio::test]
async fn netlify_refuses_honestly_without_touching_the_network() {
    let cf = MockApi::start(Vec::new()).await;
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;
    let transport = live_transport(&cf, &vercel, &netlify);

    let error = deploy(&transport, Platform::Netlify, "nl-edge")
        .await
        .expect_err("Netlify is an honest refusal");
    assert_eq!(
        error.message,
        "netlify: Netlify deploys Edge Functions only as a bundle its own Deno bundler emits, which Qgateway cannot produce. Deploy the generated script yourself with the Netlify CLI (`netlify deploy`) with RELAY_SECRET set as an environment variable \u{2014} the script is on the Relay page."
    );

    let error = remove(&transport, Platform::Netlify, "nl-edge", None)
        .await
        .err()
        .unwrap();
    assert!(error.message.starts_with("netlify: "));

    assert_eq!(netlify.requests().len(), 0, "an honest refusal makes no call");
}

#[tokio::test]
async fn remove_without_a_credential_says_nothing_was_removed() {
    let cf = MockApi::start(Vec::new()).await;
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;
    let transport = live_transport(&cf, &vercel, &netlify);

    let error = DeployTransport::remove(&transport, Platform::Vercel, "vercel-edge", Some("dpl_1"), None)
        .await
        .err()
        .unwrap();
    assert!(error.message.contains("nothing was removed"), "{}", error.message);
    let error = DeployTransport::remove(&transport, Platform::Vercel, "vercel-edge", Some("dpl_1"), Some("  "))
        .await
        .err()
        .unwrap();
    assert!(error.message.contains("nothing was removed"), "{}", error.message);
    assert_eq!(vercel.requests().len(), 0, "no Credential means no call");
}

#[tokio::test]
async fn unreachable_platform_is_a_transport_error_not_a_panic() {
    // A port nothing listens on: the call fails to connect.
    let dead = format!("http://127.0.0.1:{}", unused_port());
    let transport = HttpDeployTransport::with_base_urls("https://api.cloudflare.com", &dead, "https://api.netlify.com")
        .unwrap()
        .with_timeout(Duration::from_secs(5));

    let error = remove(&transport, Platform::Vercel, "vercel-edge", None)
        .await
        .expect_err("an unreachable platform is a failure");
    assert!(
        error.message.contains("could not reach the platform API"),
        "{}",
        error.message
    );
    assert!(
        !error.message.contains(VERCEL_CREDENTIAL),
        "the Credential never reaches an error message"
    );
}

#[tokio::test]
async fn neither_secret_reaches_a_log_line() {
    // A process-wide subscriber on every target and level, so the framework's
    // HTTP client logs its calls and the capture does not depend on which
    // test thread hit the callsite first.
    static CAPTURED: std::sync::OnceLock<Arc<Mutex<Vec<String>>>> = std::sync::OnceLock::new();
    let captured = CAPTURED.get_or_init(|| {
        let captured: Arc<Mutex<Vec<String>>> = Arc::default();
        let dispatch = tracing::Dispatch::new(CapturingSubscriber(Arc::clone(&captured)));
        let _ = tracing::dispatcher::set_global_default(dispatch);
        captured
    });
    captured.lock().unwrap().clear();

    let cf = MockApi::start(cloudflare_success_script()).await;
    let vercel = MockApi::start(vercel_success_script()).await;
    let netlify = MockApi::start(Vec::new()).await;
    let transport = live_transport(&cf, &vercel, &netlify);

    deploy(&transport, Platform::Cloudflare, "edge-one").await.unwrap();
    deploy(&transport, Platform::Vercel, "vercel-edge").await.unwrap();
    let error = deploy(&transport, Platform::Netlify, "nl-edge").await.err().unwrap();
    assert!(!error.message.contains(RELAY_SECRET));

    let lines = captured.lock().unwrap().join("\n");
    assert!(
        !lines.is_empty(),
        "the HTTP client logged its calls, so the capture works"
    );
    for secret in [RELAY_SECRET, CF_CREDENTIAL, VERCEL_CREDENTIAL] {
        assert!(!lines.contains(secret), "a secret reached a log line: {lines}");
    }
}

/// A subscriber that keeps the formatted text of every event, whatever its
/// level or target, so a test can assert no secret was logged.
#[derive(Default)]
struct CapturingSubscriber(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for CapturingSubscriber {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut visitor = StringVisitor(String::new());
        event.record(&mut visitor);
        self.0.lock().unwrap().push(visitor.0);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

struct StringVisitor(String);

impl tracing::field::Visit for StringVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={:?} ", field.name(), value));
    }
}

#[tokio::test]
async fn cloudflare_without_a_workers_dev_subdomain_fails_and_names_the_fix() {
    // The Worker is uploaded and its route switched on, but the account has
    // no workers.dev subdomain: no URL may be invented for it.
    let cf = MockApi::start(vec![
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": [{ "id": "acct_123" }] }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": { "id": "edge-one" } }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": { "enabled": true } }),
        ),
        Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": { "subdomain": "" } }),
        ),
    ])
    .await;
    let vercel = MockApi::start(Vec::new()).await;
    let netlify = MockApi::start(Vec::new()).await;

    let error = deploy(
        &live_transport(&cf, &vercel, &netlify),
        Platform::Cloudflare,
        "edge-one",
    )
    .await
    .expect_err("no subdomain means no endpoint");
    assert!(
        error.message.contains("no workers.dev subdomain") && error.message.contains("Enable workers.dev"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("the Worker is uploaded"),
        "the Owner is told what did happen: {}",
        error.message
    );
}

#[tokio::test]
async fn cloudflare_refuses_a_token_that_reaches_no_single_account() {
    // No account, and more than one: either way the account is not guessed.
    for accounts in [json!([]), json!([{ "id": "acct_a" }, { "id": "acct_b" }])] {
        let cf = MockApi::start(vec![Scripted::json(
            "200 OK",
            json!({ "success": true, "errors": [], "result": accounts }),
        )])
        .await;
        let vercel = MockApi::start(Vec::new()).await;
        let netlify = MockApi::start(Vec::new()).await;

        let error = deploy(
            &live_transport(&cf, &vercel, &netlify),
            Platform::Cloudflare,
            "edge-one",
        )
        .await
        .expect_err("an ambiguous account is a failure");
        assert!(
            error.message.contains("no account, or more than one"),
            "{}",
            error.message
        );
        assert_eq!(cf.requests().len(), 1, "nothing is uploaded to a guessed account");
    }
}

fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
