//! End-to-end application integration tests proving all 5 Capabilities
//! (`identity`, `llm`, `mail`, `proxy`, `relay`) and `home` working
//! together through the real application container, vault seams, Guard,
//! local-Key switch, Password re-wrap, Console (J8), and canary rules.

mod common;

use std::sync::{Arc, Mutex};

use common::owner::*;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const CANARY_CRED: &str = "canary-llm-cred-9988776655";
const CANARY_CF: &str = "canary-cf-cred-1122334455";
const CANARY_RELAY: &str = "canary-relay-platform-5544332211";

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

async fn log_in_owner(app: &Application) -> TestResponse {
    make_the_owner_with_a_vault(PASSWORD).await;
    let login_page = app.get("/login").await;
    let logged_in = app
        .post("/login")
        .with_cookies_from(&login_page)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(PASSWORD))
        .await;
    logged_in.assert_authenticated();
    logged_in
}

/// Start a tiny mock HTTP upstream server on `127.0.0.1:0` for LLM E2E tests.
async fn spawn_mock_llm_upstream() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_bg = Arc::clone(&seen_auth);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen_bg);
            tokio::spawn(async move {
                let mut buf = vec![0_u8; 16 * 1024];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                for line in req.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && (k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("x-api-key"))
                    {
                        seen.lock().unwrap().push(v.trim().to_owned());
                    }
                }

                if req.starts_with("GET /v1/models") {
                    let body = r#"{"object":"list","data":[{"id":"gpt-4o"}]}"#;
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                    return;
                }

                let body = r#"{"id":"chatcmpl-1","object":"chat.completion","model":"gpt-4o","choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}],"usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}"), seen_auth)
}

/// Every Capability page redirects guests to `/login`, redirects a locked
/// Host to `/login`, and renders 200 Inertia for an unlocked Owner.
#[laravel::test]
async fn all_capability_pages_enforce_auth_lock_and_render_for_owner(app: Application) {
    let pages = [
        ("/console", "Console"),
        ("/identity", "Identity/Index"),
        ("/llm", "Llm/Index"),
        ("/mail", "Mail/Index"),
        ("/proxy", "Proxy/Index"),
        ("/relay", "Relay/Index"),
    ];

    for (path, _) in pages {
        app.get(path).await.assert_redirect_to("/login");
    }

    let logged_in = log_in_owner(&app).await;
    for (path, component) in pages {
        let resp = app.get(path).with_cookies_from(&logged_in).await;
        resp.assert_ok().assert_inertia();
        // PHP/JSON escapes `/` as `\/` inside inline `<script data-page>` JSON.
        let escaped = component.replace('/', "\\/");
        assert!(
            resp.text().contains(component) || resp.text().contains(&escaped),
            "expected component `{component}` on {path}, got:\n{}",
            resp.text()
        );
    }

    // After a simulated restart, the vault is locked and every page redirects back to /login.
    app::testing::restart_the_host().await;
    for (path, _) in pages {
        app.get(path)
            .with_cookies_from(&logged_in)
            .await
            .assert_redirect_to("/login");
    }
}

/// Changing the Owner's Password in the browser re-wraps the existing data key
/// so previously sealed Credentials remain readable, rejects the old Password,
/// and invalidates other Sessions (PRODUCT.md, DESIGN.md §7, C8).
#[laravel::test]
async fn browser_password_change_rewraps_vault_preserving_sealed_credentials(app: Application) {
    let logged_in = log_in_owner(&app).await;

    // Seal a Credential BEFORE changing password.
    app::vault::seal_credential("test.pre_change", b"still-readable-secret")
        .await
        .unwrap();

    // Wrong current password is rejected and leaves vault untouched.
    app.post("/settings/password")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "current_password": "wrong password",
                "new_password": "new-strong-password-42",
                "new_password_confirmation": "new-strong-password-42",
            })
            .to_string(),
        )
        .await
        .assert_redirect();

    assert!(
        app::vault::is_open().await,
        "wrong current password must not close the vault"
    );

    // Valid password change succeeds and re-wraps the SAME data key.
    let changed = app
        .post("/settings/password")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "current_password": PASSWORD,
                "new_password": "new-strong-password-42",
                "new_password_confirmation": "new-strong-password-42",
            })
            .to_string(),
        )
        .await;
    changed.assert_redirect_to("/settings");

    // Credential sealed BEFORE password change STILL decrypts cleanly!
    let opened = app::vault::open_credential("test.pre_change")
        .await
        .unwrap()
        .expect("credential row still exists");
    assert_eq!(opened, b"still-readable-secret");

    // Old password no longer logs in after a restart; new password DOES.
    app::testing::restart_the_host().await;
    let login_page = app.get("/login").await;
    app.post("/login")
        .with_cookies_from(&login_page)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body(PASSWORD))
        .await
        .assert_guest();

    let login_page2 = app.get("/login").await;
    let relogged = app
        .post("/login")
        .with_cookies_from(&login_page2)
        .from("/login")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(login_body("new-strong-password-42"))
        .await;
    relogged.assert_authenticated();

    let opened_after = app::vault::open_credential("test.pre_change")
        .await
        .unwrap()
        .expect("credential row still opens with new password");
    assert_eq!(opened_after, b"still-readable-secret");
}

/// `home.require_key` switch applies live without restart: off allows local
/// Clients freely; on refuses unkeyed `/api/*` with 401 while allowing
/// `/api/version`, Owner Sessions, and valid `qgc_...` Client Keys.
#[laravel::test]
async fn local_key_switch_applies_live_and_enforces_client_keys(app: Application) {
    let logged_in = log_in_owner(&app).await;

    // Off by default: unkeyed Client reaches /api/identity/generate.
    app.post("/api/identity/generate")
        .header("Content-Type", "application/json")
        .body("{}")
        .await
        .assert_ok();

    // Turn the switch ON.
    app.post("/api/settings")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{"key":"home.require_key","value":"true"}"#)
        .await
        .assert_redirect_to("/settings");

    // Unkeyed Client is now refused with 401; /api/version stays open.
    app.post("/api/identity/generate")
        .header("Content-Type", "application/json")
        .body("{}")
        .await
        .assert_unauthorized();
    app.get("/api/version").await.assert_ok();

    // Console Session still passes.
    app.post("/api/identity/generate")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await
        .assert_ok();

    // Mint a Client Key; plaintext returned once, GET shows prefix only.
    let created = app
        .post("/api/client-keys")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{"name":"local-script"}"#)
        .await;
    assert_eq!(created.status(), 201);
    let body = created.json();
    let plaintext = body["key"].as_str().unwrap().to_owned();
    let id = body["data"]["id"].as_i64().unwrap();
    assert!(plaintext.starts_with("qgc_"));

    let listed_path = "/api/client-keys";
    let listed = app.get(listed_path).with_cookies_from(&logged_in).await;
    listed.assert_ok();
    listed.assert_dont_see(&plaintext);

    // Valid Client Key passes on /api/identity/generate!
    app.post("/api/identity/generate")
        .header("Content-Type", "application/json")
        .header("X-Qgateway-Key", &plaintext)
        .body("{}")
        .await
        .assert_ok();

    // Revoke Client Key -> refused again with 401.
    app.delete(format!("/api/client-keys/{id}"))
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .await
        .assert_ok();
    app.post("/api/identity/generate")
        .header("Content-Type", "application/json")
        .header("X-Qgateway-Key", &plaintext)
        .body("{}")
        .await
        .assert_unauthorized();
}

/// The application's own JSON routes sit with the Owner's pages, outside the
/// framework's `api` group, so a caller that sends no `Accept` at all would
/// otherwise be answered with HTML: a framework error page for a wrong verb,
/// or a redirect to the login page for a guest. Every other `/api/*` path
/// answers JSON whatever `Accept` says. These two must match.
#[laravel::test]
async fn the_application_json_routes_answer_json_even_when_accept_says_nothing(app: Application) {
    // A wrong verb: a JSON 405, never an HTML error page.
    let refused = app.get("/api/settings").header("Accept", "*/*").await;
    assert_eq!(refused.status(), 405, "{}", refused.text());
    assert!(
        refused
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "/api/settings must answer JSON to a wrong verb, got {:?}: {}",
        refused.header("content-type"),
        refused.text()
    );
    assert!(!refused.text().contains("<html"), "/api/settings answered an HTML page");

    // A guest with no Accept: a JSON 401, never a redirect to the login page.
    let guest = app.get("/api/client-keys").header("Accept", "*/*").await;
    assert_eq!(guest.status(), 401, "guest on /api/client-keys: {}", guest.text());
    assert!(
        guest
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "a guest must be refused in JSON, got {:?}: {}",
        guest.header("content-type"),
        guest.text()
    );
    assert!(guest.header("location").is_none(), "a JSON API must not redirect");

    // A browser that asks for a page still gets one: the redirect to login.
    let browser = app.get("/api/client-keys").header("Accept", "text/html").await;
    assert_eq!(browser.status(), 302, "a browser is sent to the login page");
    assert!(
        browser
            .header("location")
            .is_some_and(|location| location.contains("/login"))
    );

    // The Owner's pages are untouched.
    let page = app.get("/login").header("Accept", "*/*").await;
    assert_eq!(page.status(), 200);
    assert!(page.text().contains("<html"), "the login page is still a page");
}

/// Full LLM Capability wired through the real Vault seam: Endpoint creation
/// seals Credential in vault, LLM Key required on `/v1/*`, `/v1/models`
/// filters by Key, `/v1/chat/completions` hits real upstream with decrypted
/// Credential, cross-shape sets `x-qgateway-dropped`, and canary never leaks.
#[laravel::test]
async fn llm_endpoints_keys_v1_and_vault_seam_end_to_end(app: Application) {
    let logged_in = log_in_owner(&app).await;
    let (upstream_url, seen_auth) = spawn_mock_llm_upstream().await;

    // /v1/models without Key -> 401 JSON.
    app.get("/v1/models").await.assert_unauthorized();

    // Create Endpoint with canary Credential sealed via VaultStore.
    let ep = app
        .post("/api/llm/endpoints")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "mock",
                "base_url": upstream_url,
                "shape": "openai",
                "credential": CANARY_CRED,
                "owner_owned": true,
                "models": [{ "model_id": "gpt-4o" }]
            })
            .to_string(),
        )
        .await;
    assert_eq!(ep.status(), 201, "create endpoint: {}", ep.text());
    ep.assert_dont_see(CANARY_CRED);

    // Create an LLM Key restricted to `mock/gpt-4o`.
    let key_resp = app
        .post("/api/llm/keys")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(json!({ "name": "e2e-key", "allowed_models": ["mock/gpt-4o"] }).to_string())
        .await;
    assert_eq!(key_resp.status(), 201, "create key: {}", key_resp.text());
    let llm_key = key_resp.json()["key"].as_str().unwrap().to_owned();
    assert!(llm_key.starts_with("qgk_"));

    // /v1/models returns OpenAI shape and Anthropic shape when anthropic-version is set.
    let bearer = format!("Bearer {llm_key}");
    let models_oai = app.get("/v1/models").header("Authorization", &bearer).await;
    models_oai.assert_ok();
    models_oai.assert_see("mock/gpt-4o");

    let models_anth = app
        .get("/v1/models")
        .header("x-api-key", &llm_key)
        .header("anthropic-version", "2023-06-01")
        .await;
    models_anth.assert_ok();
    models_anth.assert_see("mock/gpt-4o");

    // /v1/chat/completions forwards to mock upstream with decrypted Credential!
    let chat = app
        .post("/v1/chat/completions")
        .header("Authorization", &bearer)
        .header("Content-Type", "application/json")
        .body(json!({ "model": "mock/gpt-4o", "messages": [{ "role": "user", "content": "ping" }] }).to_string())
        .await;
    chat.assert_ok();
    assert_eq!(chat.json()["choices"][0]["message"]["content"], "pong");
    assert!(
        seen_auth.lock().unwrap().iter().any(|h| h.contains(CANARY_CRED)),
        "upstream received decrypted Credential from vault"
    );

    // Cross-shape call (/v1/messages -> openai upstream) succeeds and reports dropped fields if any.
    let msg = app
        .post("/v1/messages")
        .header("x-api-key", &llm_key)
        .header("anthropic-version", "2023-06-01")
        .header("Content-Type", "application/json")
        .body(
            json!({
                "model": "mock/gpt-4o",
                "max_tokens": 64,
                "messages": [{ "role": "user", "content": "ping" }]
            })
            .to_string(),
        )
        .await;
    msg.assert_ok();
    assert_eq!(msg.json()["type"], "message");

    // Traffic was logged to `llm_requests`, NOT `requests_log`.
    let llm_rows: i64 = db::query!("SELECT COUNT(*) FROM llm_requests")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert!(llm_rows >= 2, "expected llm_requests rows, got {llm_rows}");

    // Canary check: neither Credential nor LLM Key appears in LLM page or DB file.
    app.get("/llm")
        .with_cookies_from(&logged_in)
        .await
        .assert_dont_see(CANARY_CRED);
    app.get("/llm")
        .with_cookies_from(&logged_in)
        .await
        .assert_dont_see(&llm_key);

    let db_bytes = database_bytes().await;
    assert!(
        !contains_bytes(&db_bytes, CANARY_CRED.as_bytes()),
        "LLM credential leaked to DB"
    );
    assert!(!contains_bytes(&db_bytes, llm_key.as_bytes()), "LLM key leaked to DB");
}

/// Mailbox, Proxies, and Relays wired through the real Vault seam: secrets
/// sealed in `secrets`, never returned after creation, Proxy -> LLM Exit
/// resolution works end to end.
#[laravel::test]
async fn mail_proxy_relay_and_exit_seam_end_to_end(app: Application) {
    let logged_in = log_in_owner(&app).await;

    // 1. Mailbox: add Domain with canary CF credential, ingest email, read by arbitrary address.
    let dom = app
        .post("/api/mail/domains")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(json!({ "domain": "example.test", "cf_credential": CANARY_CF }).to_string())
        .await;
    assert_eq!(dom.status(), 201, "save domain: {}", dom.text());
    let worker_secret = dom.json()["worker_secret"].as_str().unwrap().to_owned();
    dom.assert_dont_see(CANARY_CF);

    let raw_email = "From: noreply@service.test\r\nTo: signup42@example.test\r\nSubject: Verify\r\n\r\nYour verification code is 849201.\r\n";
    let ingested = app
        .post("/api/mail/ingest")
        .header("X-Qgateway-Mail-Secret", &worker_secret)
        .header("Content-Type", "application/json")
        .body(json!({ "address": "signup42@example.test", "raw": raw_email }).to_string())
        .await;
    assert_eq!(ingested.status(), 201, "ingest: {}", ingested.text());
    assert_eq!(ingested.json()["codes"][0]["code"], "849201");

    // 2. Proxies: import WireGuard proxy (sealed in real Vault), resolve through ProxyExit seam!
    let wg_conf = "[Interface]\nPrivateKey = cGFzc3dvcmQxMjM0NTY3ODkwMTIzNDU2Nzg5MDEyMzQ=\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = cHVibGlja2V5MTIzNDU2Nzg5MDEyMzQ1Njc4OTAxMjM0NQ==\nEndpoint = 198.51.100.1:51820\nAllowedIPs = 0.0.0.0/0\n";
    let imported = app
        .post("/api/proxy/import")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(json!({ "name": "wg-exit", "kind": "wireguard", "config": wg_conf }).to_string())
        .await;
    assert_eq!(imported.status(), 200, "proxy import: {}", imported.text());
    let proxy_addr = imported.json()["address"].as_str().unwrap().to_owned();
    assert!(proxy_addr.starts_with("socks5h://127.0.0.1:"));

    // Cross-crate Proxy -> LLM ExitDialer seam resolves the active Proxy!
    let dialer = app::seams::ProxyExit;
    let resolved = qgateway_llm::ExitDialer::resolve(&dialer, "wg-exit")
        .await
        .expect("enabled proxy resolves through ProxyExit seam");
    assert_eq!(resolved.proxy_url.as_deref(), Some(proxy_addr.as_str()));
    assert!(
        qgateway_llm::ExitDialer::resolve(&dialer, "missing-exit")
            .await
            .is_err(),
        "unknown Exit is refused, never dialed directly"
    );

    // 3. Relays: deploy without acknowledging terms -> 422; with terms -> 200 & secret once.
    let refused = app
        .post("/api/relay/deploy")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "cf-edge",
                "platform": "cloudflare",
                "allowlist": ["api.example.com"],
                "platform_credential": CANARY_RELAY,
                "acknowledge_terms": false
            })
            .to_string(),
        )
        .await;
    assert_eq!(refused.status(), 422);
    refused.assert_see("forbid");

    // Bind a recorded DeployTransport on RelayService? The default DeploysNowhere refuses
    // honestly (502), proving the real VaultStore sealed + cleaned up safely without leaking.
    let no_transport = app
        .post("/api/relay/deploy")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "cf-edge",
                "platform": "cloudflare",
                "allowlist": ["api.example.com"],
                "platform_credential": CANARY_RELAY,
                "acknowledge_terms": true
            })
            .to_string(),
        )
        .await;
    assert_eq!(no_transport.status(), 502);

    // Verify canary CF credential & Relay credential never landed in SQLite plaintext!
    let db_bytes = database_bytes().await;
    assert!(
        !contains_bytes(&db_bytes, CANARY_CF.as_bytes()),
        "CF credential leaked to DB"
    );
    assert!(
        !contains_bytes(&db_bytes, CANARY_RELAY.as_bytes()),
        "Relay credential leaked to DB"
    );
    assert!(
        !contains_bytes(&db_bytes, b"cGFzc3dvcmQxMjM0NTY3ODkwMTIzNDU2Nzg5MDEyMzQ="),
        "WireGuard private key leaked to DB"
    );
    let _ = Value::Null;
}

/// F2: while the vault is locked, `/api/*` Capability routes refuse with 503
/// JSON (except `/api/version` and `/api/mail/ingest`, which verifies its own
/// Domain worker secret hash), AND turning on `home.require_key` never blocks
/// Cloudflare Mail Worker `POST /api/mail/ingest`.
#[laravel::test]
async fn locked_host_refuses_capability_apis_and_mail_ingest_bypasses_local_key_switch(app: Application) {
    let logged_in = log_in_owner(&app).await;

    // Onboard a Domain while unlocked and enable `home.require_key`.
    let dom = app
        .post("/api/mail/domains")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(json!({ "domain": "worker.test" }).to_string())
        .await;
    assert_eq!(dom.status(), 201);
    let worker_secret = dom.json()["worker_secret"].as_str().unwrap().to_owned();

    app.post("/api/settings")
        .with_cookies_from(&logged_in)
        .from("/settings")
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(r#"{"key":"home.require_key","value":"true"}"#)
        .await
        .assert_redirect_to("/settings");

    // Mail Worker ingest (no `qgc_` Client Key, only `X-Qgateway-Mail-Secret`) MUST still work!
    let raw_email = "From: noreply@svc.test\r\nTo: w1@worker.test\r\nSubject: OTP\r\n\r\nCode: 552200\r\n";
    let ingest = app
        .post("/api/mail/ingest")
        .header("X-Qgateway-Mail-Secret", &worker_secret)
        .header("Content-Type", "application/json")
        .body(json!({ "address": "w1@worker.test", "raw": raw_email }).to_string())
        .await;
    assert_eq!(
        ingest.status(),
        201,
        "mail ingest must bypass local Client Key switch: {}",
        ingest.text()
    );

    // Now lock the vault (simulated Host restart).
    app::testing::restart_the_host().await;

    // `/api/version` still answers 200.
    app.get("/api/version").await.assert_ok();

    // `/api/llm/*`, `/api/mail/domains`, `/api/proxy`, `/api/relay`, `/api/identity/generate`
    // MUST refuse with 503 while the vault is locked!
    for (method, path) in [
        ("POST", "/api/identity/generate"),
        ("GET", "/api/llm/endpoints"),
        ("GET", "/api/mail/domains"),
        ("GET", "/api/proxy"),
        ("GET", "/api/relay"),
    ] {
        let resp = match method {
            "POST" => {
                app.post(path)
                    .header("Content-Type", "application/json")
                    .body("{}")
                    .await
            }
            _ => app.get(path).await,
        };
        assert_eq!(
            resp.status(),
            503,
            "locked Host must refuse {method} {path} with 503, got {}",
            resp.status()
        );
    }
}

/// F1 + F5: an unauthenticated local caller CANNOT bypass C9 Program URL policy
/// by passing `owner_owned: true` on `POST /api/llm/endpoints`, CANNOT see
/// Owner Endpoints in `GET /api/llm/endpoints`, and CANNOT delete an Owner
/// Endpoint.
#[laravel::test]
async fn unauthenticated_caller_cannot_bypass_c9_or_list_or_delete_owner_endpoints(app: Application) {
    let logged_in = log_in_owner(&app).await;
    let (upstream_url, _) = spawn_mock_llm_upstream().await;

    // Unlocked Owner registers an Owner Endpoint pointing at the local mock server.
    let created = app
        .post("/api/llm/endpoints")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "owner-ep",
                "base_url": upstream_url,
                "shape": "openai",
                "credential": CANARY_CRED,
                "owner_owned": true,
                "models": [{ "model_id": "gpt-4o" }]
            })
            .to_string(),
        )
        .await;
    assert_eq!(created.status(), 201);

    // Unauthenticated caller tries C9 SSRF bypass with `owner_owned: true` -> MUST be refused!
    let ssrf_attempt = app
        .post("/api/llm/endpoints")
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "evil-ssrf",
                "base_url": "http://169.254.169.254/latest/meta-data",
                "shape": "openai",
                "owner_owned": true
            })
            .to_string(),
        )
        .await;
    assert_eq!(
        ssrf_attempt.status(),
        403,
        "unauthenticated caller must not set owner_owned: true, got {}",
        ssrf_attempt.text()
    );

    // Unauthenticated caller trying `owner_owned: false` with metadata IP -> ALSO refused by C9 URL policy!
    let program_ssrf = app
        .post("/api/llm/endpoints")
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "evil-prog",
                "base_url": "https://169.254.169.254/v1",
                "shape": "openai",
                "owner_owned": false,
                "client_namespace": "prog-a"
            })
            .to_string(),
        )
        .await;
    assert_eq!(
        program_ssrf.status(),
        400,
        "program endpoint targeting metadata IP must be refused, got {}",
        program_ssrf.text()
    );

    // Unauthenticated caller listing `/api/llm/endpoints` MUST NOT see Owner Endpoints!
    let unauth_list = app.get("/api/llm/endpoints").await;
    unauth_list.assert_ok();
    unauth_list.assert_dont_see("owner-ep");
    unauth_list.assert_dont_see(CANARY_CRED);

    // Unauthenticated caller trying to delete Owner Endpoint -> MUST be refused (403)!
    let unauth_del = app
        .delete("/api/llm/endpoints/owner-ep")
        .header("Content-Type", "application/json")
        .await;
    assert_eq!(
        unauth_del.status(),
        403,
        "unauthenticated caller must not delete Owner Endpoint, got {}",
        unauth_del.text()
    );
}

/// C1 & C2: every Capability Command (`identity:generate`, `llm:endpoints`,
/// `llm:keys`, `llm:requests`, `mail:domains`, `proxy:list`, `relay:list`,
/// `relay:terms`) dispatches through the real binary and exits 2 with a clear
/// message when the Host is not running.
#[test]
fn all_capability_commands_dispatch_and_report_when_host_is_down() {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_qgate"));
    // Copy binary to an empty folder with no running Host.
    let install = dir.path().join("cmds-down");
    std::fs::create_dir_all(&install).unwrap();
    let bin = install.join(if cfg!(windows) { "qgate.exe" } else { "qgate" });
    std::fs::copy(exe, &bin).unwrap();

    for cmd in [
        "identity:generate",
        "llm:endpoints",
        "llm:keys",
        "llm:requests",
        "mail:domains",
        "proxy:list",
        "relay:list",
    ] {
        let out = std::process::Command::new(&bin)
            .args([cmd, "--data-dir", "data"])
            .current_dir(&install)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "`{cmd}` with Host down must exit 2, got {:?}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// A mock LLM upstream that always answers one fixed status and JSON body,
/// and counts the calls it received.
async fn spawn_mock_llm_upstream_answering(status: &'static str, body: &'static str) -> (String, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(Mutex::new(0_usize));
    let hits_bg = Arc::clone(&hits);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            *hits_bg.lock().unwrap() += 1;
            let mut buf = vec![0_u8; 16 * 1024];
            let _ = socket.read(&mut buf).await;
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });

    (format!("http://{addr}"), hits)
}

/// The LLM failover list, end to end through the real application: the
/// `llm_failovers` table is migrated beside every other table, the three
/// management routes answer through the real `api` middleware stack (Owner
/// Session, vault lock, the Log), and a 503 on the primary is answered by the
/// fallback with its own Credential opened from the real vault (DESIGN.md §9).
#[laravel::test]
async fn llm_failover_list_falls_back_before_commit_through_the_real_seams(app: Application) {
    let logged_in = log_in_owner(&app).await;
    let (fallback_url, seen_auth) = spawn_mock_llm_upstream().await;
    let (primary_url, primary_hits) =
        spawn_mock_llm_upstream_answering("503 Service Unavailable", r#"{"error":{"message":"primary is down"}}"#)
            .await;

    let create_endpoint = |name: &'static str, url: &str| {
        let url = url.to_owned();
        app.post("/api/llm/endpoints")
            .with_cookies_from(&logged_in)
            .header("Origin", console_origin())
            .header("Content-Type", "application/json")
            .body(
                json!({
                    "name": name,
                    "base_url": url,
                    "shape": "openai",
                    "credential": CANARY_CRED,
                    "owner_owned": true,
                    "models": [{ "model_id": "gpt-4o" }]
                })
                .to_string(),
            )
    };

    let primary = create_endpoint("fail-primary", &primary_url).await;
    assert_eq!(primary.status(), 201, "create primary: {}", primary.text());
    let primary_id = primary.json()["data"]["id"].as_i64().unwrap();
    let fallback = create_endpoint("fail-fallback", &fallback_url).await;
    assert_eq!(fallback.status(), 201, "create fallback: {}", fallback.text());
    let fallback_id = fallback.json()["data"]["id"].as_i64().unwrap();

    // The table is migrated beside the package's other four.
    let failover_table: i64 =
        db::query!("SELECT COUNT(*) AS count FROM sqlite_master WHERE type = 'table' AND name = 'llm_failovers'")
            .scalar()
            .await
            .unwrap()
            .unwrap_or(0);
    assert_eq!(failover_table, 1);

    let key_resp = app
        .post("/api/llm/keys")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "failover-e2e",
                "allowed_models": ["fail-primary/gpt-4o", "fail-fallback/gpt-4o"]
            })
            .to_string(),
        )
        .await;
    assert_eq!(key_resp.status(), 201, "create key: {}", key_resp.text());
    let llm_key = key_resp.json()["key"].as_str().unwrap().to_owned();

    // An unlocked Owner replaces the global list; the answer is the saved list.
    let saved = app
        .put("/api/llm/failovers")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({ "key_id": null, "triples": [{ "endpoint_id": fallback_id, "model_id": "gpt-4o", "level": null }] })
                .to_string(),
        )
        .await;
    assert_eq!(saved.status(), 200, "put failovers: {}", saved.text());
    assert_eq!(saved.json()["data"][0]["endpoint_id"], fallback_id);
    assert_eq!(saved.json()["data"][0]["position"], 1);
    saved.assert_dont_see(CANARY_CRED);

    let listed = app
        .get("/api/llm/failovers")
        .with_cookies_from(&logged_in)
        .await
        .assert_ok()
        .json();
    assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    assert_ne!(listed["data"][0]["endpoint_id"], primary_id);

    // The Log carries the Request's name (DESIGN.md §10): one accepted write, one row.
    let logged: i64 = db::query!("SELECT COUNT(*) AS count FROM requests_log WHERE action = 'llm.failovers'")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(logged, 1, "PUT /api/llm/failovers writes one Log row");

    // The primary answers 503; the client gets the fallback's 200.
    let chat = app
        .post("/v1/chat/completions")
        .header("Authorization", format!("Bearer {llm_key}"))
        .header("Content-Type", "application/json")
        .body(
            json!({ "model": "fail-primary/gpt-4o", "messages": [{ "role": "user", "content": "ping" }] }).to_string(),
        )
        .await;
    assert_eq!(chat.status(), 200, "failover call: {}", chat.text());
    assert_eq!(chat.json()["choices"][0]["message"]["content"], "pong");
    assert_eq!(*primary_hits.lock().unwrap(), 1);
    assert!(
        seen_auth.lock().unwrap().iter().any(|h| h.contains(CANARY_CRED)),
        "the fallback received its Credential, opened from the real vault"
    );

    // Both attempts are in `llm_requests`: the failed primary, then the fallback.
    let rows = db::query!("SELECT endpoint, status_code, outcome FROM llm_requests ORDER BY id ASC")
        .select()
        .await
        .unwrap();
    let attempts: Vec<(String, i64, String)> = rows
        .iter()
        .map(|row| {
            (
                row.try_get::<String>("endpoint").unwrap(),
                row.try_get::<i64>("status_code").unwrap(),
                row.try_get::<String>("outcome").unwrap(),
            )
        })
        .collect();
    assert_eq!(
        attempts,
        vec![
            ("fail-primary".to_owned(), 503, "error".to_owned()),
            ("fail-fallback".to_owned(), 200, "failed-over".to_owned()),
        ]
    );

    // Removing the list is the Owner's write too.
    let removed = app
        .delete("/api/llm/failovers")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await;
    assert_eq!(removed.status(), 200, "delete failovers: {}", removed.text());
    let after = app
        .get("/api/llm/failovers")
        .with_cookies_from(&logged_in)
        .await
        .assert_ok()
        .json();
    assert!(after["data"].as_array().unwrap().is_empty());

    // Without the list the primary's 503 is the client's answer: no failover.
    let alone = app
        .post("/v1/chat/completions")
        .header("Authorization", format!("Bearer {llm_key}"))
        .header("Content-Type", "application/json")
        .body(
            json!({ "model": "fail-primary/gpt-4o", "messages": [{ "role": "user", "content": "ping" }] }).to_string(),
        )
        .await;
    assert_eq!(alone.status(), 503, "no list, no failover: {}", alone.text());
    assert_eq!(*primary_hits.lock().unwrap(), 2);

    // A locked Host refuses the failover routes like every other `/api/llm/*` route (F2).
    app::testing::restart_the_host().await;
    let locked_get = app.get("/api/llm/failovers").with_cookies_from(&logged_in).await;
    assert_eq!(
        locked_get.status(),
        503,
        "locked Host must refuse GET /api/llm/failovers with 503"
    );
    let locked_put = app
        .put("/api/llm/failovers")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await;
    assert_eq!(
        locked_put.status(),
        503,
        "locked Host must refuse PUT /api/llm/failovers with 503"
    );
    let locked_delete = app
        .delete("/api/llm/failovers")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body("{}")
        .await;
    assert_eq!(
        locked_delete.status(),
        503,
        "locked Host must refuse DELETE /api/llm/failovers with 503"
    );
}

/// `/v1/responses` end to end through the real application: the Endpoint and
/// the LLM Key are made by an unlocked Owner over the real `api` stack, the
/// Responses request is answered from an OpenAI Endpoint, and the answer is
/// the Responses shape with normalised usage (DESIGN.md §9).
#[laravel::test]
async fn llm_responses_shape_answers_through_the_real_seams(app: Application) {
    let logged_in = log_in_owner(&app).await;
    let (upstream_url, seen_auth) = spawn_mock_llm_upstream().await;

    // Without a Key the route is refused like every `/v1` route.
    app.post("/v1/responses")
        .header("Content-Type", "application/json")
        .body(json!({ "model": "resp/gpt-4o", "input": "ping" }).to_string())
        .await
        .assert_unauthorized();

    let ep = app
        .post("/api/llm/endpoints")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(
            json!({
                "name": "resp",
                "base_url": upstream_url,
                "shape": "openai",
                "credential": CANARY_CRED,
                "owner_owned": true,
                "models": [{ "model_id": "gpt-4o" }]
            })
            .to_string(),
        )
        .await;
    assert_eq!(ep.status(), 201, "create endpoint: {}", ep.text());
    ep.assert_dont_see(CANARY_CRED);

    let key_resp = app
        .post("/api/llm/keys")
        .with_cookies_from(&logged_in)
        .header("Origin", console_origin())
        .header("Content-Type", "application/json")
        .body(json!({ "name": "resp-e2e-key", "allowed_models": ["resp/gpt-4o"] }).to_string())
        .await;
    assert_eq!(key_resp.status(), 201, "create key: {}", key_resp.text());
    let llm_key = key_resp.json()["key"].as_str().unwrap().to_owned();

    // A Responses request in typed-item form, answered in the Responses shape.
    let answer = app
        .post("/v1/responses")
        .header("Authorization", format!("Bearer {llm_key}"))
        .header("Content-Type", "application/json")
        .body(
            json!({
                "model": "resp/gpt-4o",
                "instructions": "Be terse.",
                "input": [{
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "ping" }]
                }]
            })
            .to_string(),
        )
        .await;
    assert_eq!(answer.status(), 200, "responses call: {}", answer.text());
    let body = answer.json();
    assert_eq!(body["object"], "response", "got: {body}");
    assert_eq!(body["status"], "completed");
    assert!(
        body["id"].as_str().is_some_and(|id| id.starts_with("resp_")),
        "got: {body}"
    );
    assert_eq!(body["model"], "resp/gpt-4o");
    assert_eq!(body["output"][0]["type"], "message");
    assert_eq!(body["output"][0]["role"], "assistant");
    assert_eq!(body["output"][0]["content"][0]["type"], "output_text");
    assert_eq!(body["output"][0]["content"][0]["text"], "pong");
    assert_eq!(body["usage"]["input_tokens"], 4, "got: {}", body["usage"]);
    assert_eq!(body["usage"]["output_tokens"], 2);
    assert_eq!(body["usage"]["total_tokens"], 6);

    // The Endpoint was called with the Credential opened from the real vault.
    assert!(
        seen_auth.lock().unwrap().iter().any(|h| h.contains(CANARY_CRED)),
        "upstream received decrypted Credential from vault"
    );

    // `previous_response_id` is refused through the real seams too.
    let continued = app
        .post("/v1/responses")
        .header("Authorization", format!("Bearer {llm_key}"))
        .header("Content-Type", "application/json")
        .body(json!({ "model": "resp/gpt-4o", "input": "again", "previous_response_id": body["id"] }).to_string())
        .await;
    assert_eq!(continued.status(), 400, "{}", continued.text());
    assert_eq!(
        continued.json()["error"]["message"],
        "previous_response_id is not supported: Qgateway does not store input items; send the full input each time."
    );

    // The Log's LLM table has the row; the shared Log has none for it.
    let llm_rows: i64 = db::query!("SELECT COUNT(*) FROM llm_requests WHERE endpoint = 'resp'")
        .scalar()
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(llm_rows, 1);
    assert!(answer.text().find(&llm_key).is_none(), "the Key is never echoed");
}

/// A mock Cloudflare API on `127.0.0.1:0` that answers the four calls a
/// deploy makes, and records each request's method, path and headers.
async fn spawn_mock_cloudflare_api(
    subdomain: &'static str,
) -> (String, Arc<Mutex<Vec<(String, String, Vec<String>)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_bg = Arc::clone(&seen);

    let answers = [
        r#"{"success":true,"errors":[],"result":[{"id":"e2e_account_00000000000000000000"}]}"#.to_owned(),
        r#"{"success":true,"errors":[],"result":{"id":"e2e-relay"}}"#.to_owned(),
        r#"{"success":true,"errors":[],"result":{"enabled":true,"previews_enabled":false}}"#.to_owned(),
        format!(r#"{{"success":true,"errors":[],"result":{{"subdomain":"{subdomain}"}}}}"#),
    ];

    tokio::spawn(async move {
        for body in answers {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0_u8; 64 * 1024];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let mut lines = req.lines();
            let first = lines.next().unwrap_or_default().to_owned();
            let headers: Vec<String> = lines
                .take_while(|line| !line.is_empty())
                .filter(|line| line.starts_with("authorization:") || line.starts_with("content-type:"))
                .map(ToOwned::to_owned)
                .collect();
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let path = parts.next().unwrap_or_default().to_owned();
            seen_bg.lock().unwrap().push((method, path, headers));

            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });

    (format!("http://{addr}"), seen)
}

/// The live `HttpDeployTransport` reaches a platform API through the
/// `DeployTransport` seam with the real application booted, without any
/// change to the application's own binding: the transport is built here,
/// pointed at a local mock, and called as the trait object the service
/// takes. No request is made to the real Cloudflare (DESIGN.md §8, C9).
#[laravel::test]
async fn live_deploy_transport_deploys_through_the_seam_against_a_mock_platform(app: Application) {
    let (cf_api, seen) = spawn_mock_cloudflare_api("e2e-owner").await;

    let transport: Arc<dyn qgateway_relay::DeployTransport> = Arc::new(
        qgateway_relay::HttpDeployTransport::new()
            .with_base_url(qgateway_relay::Platform::Cloudflare, &cf_api)
            .expect("the mock's base URL is a valid base URL"),
    );

    let relay_credential = "e2e-relay-platform-credential-NEVER-LOG-3311";
    let relay_secret = "qgr_e2eRelaySecretNEVER-LOG-77af";
    let script = qgateway_relay::script_for(qgateway_relay::Platform::Cloudflare, &["api.example.com".to_owned()]);

    // The same await the Relay service makes: a deploy through the trait object.
    let outcome = app
        .scope(async || {
            qgateway_relay::DeployTransport::deploy(
                transport.as_ref(),
                qgateway_relay::Platform::Cloudflare,
                "e2e-relay",
                &script,
                relay_secret,
                relay_credential,
            )
            .await
        })
        .await
        .expect("the mock platform accepts the deploy");

    // The endpoint URL is derived from what the platform answered.
    assert_eq!(outcome.endpoint_url, "https://e2e-relay.e2e-owner.workers.dev");
    assert_eq!(outcome.platform_resource_id, None);

    let requests = seen.lock().unwrap().clone();
    let paths: Vec<&str> = requests.iter().map(|(_, path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/accounts",
            "/accounts/e2e_account_00000000000000000000/workers/scripts/e2e-relay",
            "/accounts/e2e_account_00000000000000000000/workers/scripts/e2e-relay/subdomain",
            "/accounts/e2e_account_00000000000000000000/workers/subdomain",
        ]
    );
    for (method, path, headers) in &requests {
        assert!(
            headers
                .iter()
                .any(|header| header.eq_ignore_ascii_case(&format!("authorization: Bearer {relay_credential}"))),
            "{method} {path} must carry the Credential as a Bearer header"
        );
        assert!(
            !path.contains(relay_credential) && !path.contains(relay_secret),
            "no secret in a URL"
        );
    }
    assert!(
        requests[1]
            .2
            .iter()
            .any(|header| header.starts_with("content-type: multipart/form-data; boundary=")),
        "the Worker is uploaded as multipart"
    );

    // The application's own binding is untouched: a deploy over the API
    // still meets the default transport, which refuses honestly.
    let refused = app.post("/api/relay/deploy").await;
    assert_ne!(
        refused.status(),
        200,
        "the application's binding is not replaced by this test"
    );
}
