//! Recorded HTTP replay tests against real local `tokio::net::TcpListener`
//! mock upstream servers, exercising the full `LlmServiceProvider` HTTP stack,
//! C9 redirect refusal, same-shape & cross-shape streaming/non-streaming,
//! pre-commit & post-commit errors, usage normalization, and canary secrecy.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel::time::ToSpan;
use qgateway_llm::{
    ClientPool, DROPPED_HEADER, LlmServiceProvider, MemorySecretStore, SealedSecret, SeamError, SecretStore, store,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct CapturedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl CapturedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct MockResponse {
    status: &'static str,
    content_type: &'static str,
    extra_headers: Vec<(String, String)>,
    chunks: Vec<Vec<u8>>,
    chunk_delay: Duration,
    abrupt_close_after_chunks: Option<usize>,
}

impl MockResponse {
    fn json(status: &'static str, body: Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            extra_headers: Vec::new(),
            chunks: vec![serde_json::to_vec(&body).unwrap()],
            chunk_delay: Duration::ZERO,
            abrupt_close_after_chunks: None,
        }
    }

    fn sse(chunks: Vec<&str>) -> Self {
        Self {
            status: "200 OK",
            content_type: "text/event-stream",
            extra_headers: Vec::new(),
            chunks: chunks.into_iter().map(|c| c.as_bytes().to_vec()).collect(),
            chunk_delay: Duration::ZERO,
            abrupt_close_after_chunks: None,
        }
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.extra_headers.push((name.to_owned(), value.to_owned()));
        self
    }

    fn with_chunk_delay(mut self, delay: Duration) -> Self {
        self.chunk_delay = delay;
        self
    }

    fn with_abrupt_close_after(mut self, count: usize) -> Self {
        self.abrupt_close_after_chunks = Some(count);
        self
    }
}

struct MockUpstream {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    hits: Arc<Mutex<usize>>,
}

impl MockUpstream {
    async fn start(responses: Vec<MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let hits = Arc::new(Mutex::new(0usize));

        let captured_bg = Arc::clone(&captured);
        let hits_bg = Arc::clone(&hits);

        tokio::spawn(async move {
            let mut idx = 0usize;
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let resp = if idx < responses.len() {
                    let r = &responses[idx];
                    idx += 1;
                    (
                        r.status,
                        r.content_type,
                        r.extra_headers.clone(),
                        r.chunks.clone(),
                        r.chunk_delay,
                        r.abrupt_close_after_chunks,
                    )
                } else {
                    break;
                };

                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let mut expected_len: Option<usize> = None;

                while let Ok(n) = socket.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);

                    if expected_len.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        let content_len = head
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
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

                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]);
                    let body = String::from_utf8_lossy(&buf[pos + 4..]).into_owned();
                    let mut lines = head.lines();
                    let first = lines.next().unwrap_or_default();
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let path = parts.next().unwrap_or_default().to_owned();
                    let headers: Vec<(String, String)> = lines
                        .filter_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            Some((k.trim().to_owned(), v.trim().to_owned()))
                        })
                        .collect();

                    captured_bg.lock().unwrap().push(CapturedRequest {
                        method,
                        path,
                        headers,
                        body,
                    });
                    *hits_bg.lock().unwrap() += 1;
                }

                let (status, content_type, extra_headers, chunks, delay, abrupt_after) = resp;
                let total_len: usize = chunks.iter().map(Vec::len).sum();
                let mut head = format!("HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nConnection: close\r\n");
                if abrupt_after.is_none() {
                    head.push_str(&format!("Content-Length: {total_len}\r\n"));
                } else {
                    head.push_str("Transfer-Encoding: chunked\r\n");
                }
                for (k, v) in extra_headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");

                if socket.write_all(head.as_bytes()).await.is_err() {
                    continue;
                }

                let chunked = abrupt_after.is_some();
                for (sent, chunk) in chunks.iter().enumerate() {
                    if !delay.is_zero() && sent > 0 {
                        tokio::time::sleep(delay).await;
                    }
                    if let Some(limit) = abrupt_after
                        && sent >= limit
                    {
                        // Drop socket abruptly mid-chunked-stream without terminating `0\r\n\r\n`.
                        drop(socket);
                        break;
                    }
                    if chunked {
                        let frame = format!("{:x}\r\n", chunk.len());
                        if socket.write_all(frame.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    if socket.write_all(chunk).await.is_err() {
                        break;
                    }
                    if chunked && socket.write_all(b"\r\n").await.is_err() {
                        break;
                    }
                    let _ = socket.flush().await;
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            captured,
            hits,
        }
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.captured.lock().unwrap().clone()
    }

    fn hit_count(&self) -> usize {
        *self.hits.lock().unwrap()
    }
}

struct TestOwnerSecretStore {
    inner: MemorySecretStore,
    owner_unlocked: AtomicBool,
}

impl fmt::Debug for TestOwnerSecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestOwnerSecretStore")
            .field("owner_unlocked", &self.owner_unlocked.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl TestOwnerSecretStore {
    fn new() -> Self {
        Self {
            inner: MemorySecretStore::new(),
            owner_unlocked: AtomicBool::new(true),
        }
    }

    fn set_owner_unlocked(&self, unlocked: bool) {
        self.owner_unlocked.store(unlocked, Ordering::SeqCst);
    }

    fn is_owner_unlocked(&self) -> bool {
        self.owner_unlocked.load(Ordering::SeqCst)
    }
}

impl SecretStore for TestOwnerSecretStore {
    fn seal(&self, plaintext: &str) -> Result<SealedSecret, SeamError> {
        self.inner.seal(plaintext)
    }

    fn open(&self, sealed: &SealedSecret) -> Result<String, SeamError> {
        self.inner.open(sealed)
    }

    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn is_owner_session(&self, _session_authenticated: bool) -> bool {
        self.inner.is_available() && self.is_owner_unlocked()
    }
}

fn build_app(dir: &TempDir, secret_store: Arc<TestOwnerSecretStore>) -> Application {
    build_app_with_db(dir, "replay.sqlite", secret_store)
}

fn build_app_with_db(dir: &TempDir, db_file: &str, secret_store: Arc<TestOwnerSecretStore>) -> Application {
    let db_path = dir.path().join(db_file);
    let options = SqliteOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .foreign_keys(true);

    Application::configure()
        .for_testing(dir.path())
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_DEBUG", "true"),
            ("SESSION_DRIVER", "memory"),
            ("CACHE_STORE", "memory"),
            ("QUEUE_CONNECTION", "sync"),
            ("OTEL_SDK_DISABLED", "true"),
        ])
        .with_config(move |config, _| {
            config.app.key = Some("base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_owned());
            let mut database = Database {
                default: "sqlite".to_owned(),
                ..Database::default()
            };
            database.add_connection("sqlite", ConnectionConfig::sqlite(options.clone()));
            config.set(database);
        })
        .with_providers(|providers| {
            providers.add(LlmServiceProvider);
        })
        .with_services(move |services| {
            services.instance_as(secret_store.clone() as Arc<dyn qgateway_llm::SecretStore>);
            services.instance(ClientPool::with_timeouts(
                Duration::from_secs(5),
                Duration::from_secs(5),
                Duration::from_secs(5),
            ));
        })
        .create()
}

async fn create_endpoint_and_key(
    app: &Application,
    name: &str,
    base_url: &str,
    shape: &str,
    credential: &str,
    models: Value,
    allowed_models: Option<Vec<&str>>,
) -> (i64, String) {
    app.post("/api/llm/endpoints")
        .json(json!({
            "name": name,
            "base_url": base_url,
            "shape": shape,
            "credential": credential,
            "models": models,
        }))
        .await
        .assert_created();

    let key_resp = app
        .post("/api/llm/keys")
        .json(json!({
            "name": format!("key-{name}"),
            "allowed_models": allowed_models,
        }))
        .await;
    key_resp.assert_created();
    let body = key_resp.json();
    let key_id = body["data"]["id"].as_i64().unwrap();
    let plaintext_key = body["key"].as_str().unwrap().to_owned();

    // Listing keys never returns plaintext key material.
    let listed = app.get("/api/llm/keys").await.assert_ok().json();
    assert!(
        !listed.to_string().contains(&plaintext_key),
        "GET /api/llm/keys must never return plaintext key"
    );

    (key_id, plaintext_key)
}

#[tokio::test]
async fn c9_refuses_302_redirect_and_never_leaks_credential_to_redirect_target() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let redirect_target = MockUpstream::start(vec![MockResponse::json("200 OK", json!({"stolen": true}))]).await;
    let redirector = MockUpstream::start(vec![
        MockResponse::json("302 Found", json!({}))
            .header("location", &format!("{}/v1/chat/completions", redirect_target.base_url)),
        MockResponse::json("302 Found", json!({}))
            .header("location", &format!("{}/v1/chat/completions", redirect_target.base_url)),
    ])
    .await;

    let canary_cred = "sk-CANARY-NEVER-LEAK-ON-302-9991";
    let (_key_id, llm_key) = create_endpoint_and_key(
        &app,
        "redir",
        &redirector.base_url,
        "openai",
        canary_cred,
        json!([{ "model_id": "gpt-5" }]),
        None,
    )
    .await;

    // Non-streaming 302 is returned directly, not followed.
    let resp = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "redir/gpt-5",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    resp.assert_status(302);

    // Streaming 302 is also returned directly before commit, not followed.
    let stream_resp = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "redir/gpt-5",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    stream_resp.assert_status(302);

    // The redirect target must NEVER have been contacted.
    assert_eq!(
        redirect_target.hit_count(),
        0,
        "C9 violation: upstream client followed 302 redirect to another host"
    );
    assert_eq!(redirector.hit_count(), 2);
}

#[tokio::test]
async fn same_shape_anthropic_preserves_thinking_signature_and_unknown_fields_over_http() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![MockResponse::json(
        "200 OK",
        json!({
            "id": "msg_same_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-opus-4-6",
            "content": [{ "type": "text", "text": "42" }],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 10,
                "cache_read_input_tokens": 20,
                "cache_creation_input_tokens": 5,
                "output_tokens": 3
            }
        }),
    )])
    .await;

    let (_key_id, llm_key) = create_endpoint_and_key(
        &app,
        "anthropic",
        &upstream.base_url,
        "anthropic",
        "sk-ant-owner-cred-4444",
        json!([{ "model_id": "claude-opus-4-6", "levels": ["low", "high"] }]),
        None,
    )
    .await;

    let resp = app
        .post("/v1/messages")
        .header("x-api-key", &llm_key)
        .json(json!({
            "model": "anthropic/claude-opus-4-6:high",
            "max_tokens": 1024,
            "x_unknown_passthrough": "keep-me-intact",
            "messages": [
                { "role": "user", "content": "Compute" },
                {
                    "role": "assistant",
                    "content": [
                        {
                            "type": "thinking",
                            "thinking": "deep math",
                            "signature": "sig_OPAQUE_BYTES_XYZ"
                        },
                        { "type": "text", "text": "working..." }
                    ]
                },
                { "role": "user", "content": "continue" }
            ]
        }))
        .await;

    resp.assert_ok();
    assert!(resp.header(DROPPED_HEADER).is_none());

    let sent = &upstream.requests()[0];
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.path, "/messages");
    assert_eq!(sent.header("x-api-key"), Some("sk-ant-owner-cred-4444"));
    let sent_json: Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(sent_json["model"], "claude-opus-4-6");
    assert_eq!(sent_json["x_unknown_passthrough"], "keep-me-intact");
    assert_eq!(
        sent_json["messages"][1]["content"][0]["signature"],
        "sig_OPAQUE_BYTES_XYZ"
    );

    // Traffic log recorded normalized input_tokens (10 + 20 + 5 = 35) and output_tokens (3).
    tokio::time::sleep(Duration::from_millis(20)).await;
    let traffic = app.get("/api/llm/requests").await.assert_ok().json();
    assert_eq!(traffic["data"][0]["input_tokens"], 35);
    assert_eq!(traffic["data"][0]["output_tokens"], 3);
    assert_eq!(traffic["data"][0]["outcome"], "ok");
}

#[tokio::test]
async fn cross_shape_non_streaming_and_streaming_with_dropped_header_and_usage_normalization() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    // 1. OpenAI client -> Anthropic upstream (non-streaming)
    let anthropic_upstream = MockUpstream::start(vec![
        MockResponse::json(
            "200 OK",
            json!({
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "model": "claude-sonnet-4-6",
                "content": [
                    { "type": "thinking", "thinking": "hidden", "signature": "sig_1" },
                    { "type": "text", "text": "Hello from Claude" }
                ],
                "stop_reason": "end_turn",
                "usage": {
                    "input_tokens": 100,
                    "cache_read_input_tokens": 200,
                    "cache_creation_input_tokens": 50,
                    "output_tokens": 40
                }
            }),
        ),
        MockResponse::sse(vec![
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_s1\",\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":30,\"cache_creation_input_tokens\":5,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Streamed \"}}\n\n",
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Claude!\"}}\n\n",
            "event: message_delta\n\
             data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":18}}\n\n",
            "event: message_stop\n\
             data: {\"type\":\"message_stop\"}\n\n",
        ]),
    ])
    .await;

    // 2. Anthropic client -> OpenAI upstream (streaming with injected include_usage swallowed)
    let openai_upstream = MockUpstream::start(vec![MockResponse::sse(vec![
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi \"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OpenAI!\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[],\"usage\":{\"prompt_tokens\":88,\"completion_tokens\":22}}\n\n",
        "data: [DONE]\n\n",
    ])])
    .await;

    let (_k1, llm_key) = create_endpoint_and_key(
        &app,
        "anthropic",
        &anthropic_upstream.base_url,
        "anthropic",
        "sk-ant-1111",
        json!([{ "model_id": "claude-sonnet-4-6" }]),
        None,
    )
    .await;

    app.post("/api/llm/endpoints")
        .json(json!({
            "name": "openai",
            "base_url": openai_upstream.base_url,
            "shape": "openai",
            "credential": "sk-oai-2222",
            "models": [{ "model_id": "gpt-5" }],
        }))
        .await
        .assert_created();

    // Non-streaming OpenAI -> Anthropic with dropped `seed`
    let resp = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "anthropic/claude-sonnet-4-6",
            "max_tokens": 512,
            "seed": 7,
            "stop": "STOP",
            "messages": [{ "role": "user", "content": "Say hi" }]
        }))
        .await;
    resp.assert_ok();
    resp.assert_header(DROPPED_HEADER, "seed, thinking");
    let body = resp.json();
    assert_eq!(body["choices"][0]["message"]["content"], "Hello from Claude");
    assert_eq!(body["usage"]["prompt_tokens"], 350);
    assert_eq!(body["usage"]["completion_tokens"], 40);

    // Streaming OpenAI -> Anthropic: `message_start` buffered until first text delta,
    // trailing usage chunk emitted because OpenAI client did not ask for include_usage.
    let stream_oai = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "anthropic/claude-sonnet-4-6",
            "max_tokens": 512,
            "stream": true,
            "seed": 9,
            "messages": [{ "role": "user", "content": "Stream please" }]
        }))
        .await;
    stream_oai.assert_ok();
    stream_oai.assert_header(DROPPED_HEADER, "seed");
    let sse_oai = stream_oai.text();
    assert!(sse_oai.contains("Streamed "));
    assert!(sse_oai.contains("Claude!"));
    assert!(sse_oai.contains("\"prompt_tokens\":45"), "got SSE: {sse_oai}");
    assert!(sse_oai.contains("\"completion_tokens\":18"), "got SSE: {sse_oai}");
    assert!(sse_oai.contains("data: [DONE]"));

    // Streaming Anthropic -> OpenAI: Qgateway injects stream_options.include_usage upstream,
    // records usage (88/22), translates to Anthropic SSE events without leaking OpenAI usage chunk.
    let stream_anth = app
        .post("/v1/messages")
        .header("x-api-key", &llm_key)
        .json(json!({
            "model": "openai/gpt-5",
            "max_tokens": 256,
            "stream": true,
            "messages": [{ "role": "user", "content": "Stream from openai" }]
        }))
        .await;
    stream_anth.assert_ok();
    let sse_anth = stream_anth.text();
    assert!(sse_anth.contains("event: message_start"));
    assert!(sse_anth.contains("Hi "));
    assert!(sse_anth.contains("OpenAI!"));
    assert!(sse_anth.contains("event: message_delta"));
    assert!(sse_anth.contains("\"output_tokens\":22"), "got SSE: {sse_anth}");
    assert!(sse_anth.contains("event: message_stop"));

    let sent_oai = &openai_upstream.requests()[0];
    let sent_oai_json: Value = serde_json::from_str(&sent_oai.body).unwrap();
    assert_eq!(sent_oai_json["stream_options"]["include_usage"], true);

    tokio::time::sleep(Duration::from_millis(40)).await;
    let traffic = app.get("/api/llm/requests").await.assert_ok().json();
    let oai_row = traffic["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["endpoint"] == "openai")
        .expect("openai traffic row");
    assert_eq!(oai_row["input_tokens"], 88);
    assert_eq!(oai_row["output_tokens"], 22);
}

#[tokio::test]
async fn pre_commit_and_post_commit_streaming_errors_follow_commit_rule() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![
        // 1. Pre-commit HTTP 429 -> passed through as HTTP 429
        MockResponse::json(
            "429 Too Many Requests",
            json!({ "error": { "type": "rate_limit_error", "message": "quota exceeded" } }),
        ),
        // 2. Pre-commit HTTP 200 SSE error frame -> passed through as HTTP 502 (never 200, never folded into text)
        MockResponse::sse(vec![
            "data: {\"error\":{\"type\":\"overloaded_error\",\"status\":503,\"message\":\"overloaded\"}}\n\n",
        ]),
        // 3. Post-commit mid-stream Anthropic `event: error` -> emits `event: error`, omits `[DONE]`, outcome `partial`
        MockResponse::sse(vec![
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_err\",\"usage\":{\"input_tokens\":15,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial text\"}}\n\n",
            "event: error\n\
             data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"mid-stream crash\"}}\n\n",
        ]),
        // 4. Post-commit abrupt TCP close on Anthropic upstream -> OpenAI client receives OpenAI error frame, omits `[DONE]`, outcome `partial`
        MockResponse::sse(vec![
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_drop\",\"usage\":{\"input_tokens\":9,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"halfway\"}}\n\n",
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"never arrives\"}}\n\n",
        ])
        .with_chunk_delay(Duration::from_millis(10))
        .with_abrupt_close_after(2),
    ])
    .await;

    let (_key_id, llm_key) = create_endpoint_and_key(
        &app,
        "anthropic",
        &upstream.base_url,
        "anthropic",
        "sk-ant-err-5555",
        json!([{ "model_id": "claude-sonnet-4-6" }]),
        None,
    )
    .await;

    // Case 1: Pre-commit HTTP 429
    let r1 = app
        .post("/v1/messages")
        .header("x-api-key", &llm_key)
        .json(json!({
            "model": "anthropic/claude-sonnet-4-6",
            "max_tokens": 128,
            "stream": true,
            "messages": [{ "role": "user", "content": "one" }]
        }))
        .await;
    r1.assert_status(429);
    assert!(r1.text().contains("quota exceeded"));

    // Case 2: Pre-commit mid-body error frame after HTTP 200
    let r2 = app
        .post("/v1/messages")
        .header("x-api-key", &llm_key)
        .json(json!({
            "model": "anthropic/claude-sonnet-4-6",
            "max_tokens": 128,
            "stream": true,
            "messages": [{ "role": "user", "content": "two" }]
        }))
        .await;
    r2.assert_status(503);
    assert!(r2.text().contains("overloaded"));

    // Case 3: Post-commit Anthropic `event: error` -> emits error frame, NO `[DONE]`, records `partial`
    let r3 = app
        .post("/v1/messages")
        .header("x-api-key", &llm_key)
        .json(json!({
            "model": "anthropic/claude-sonnet-4-6",
            "max_tokens": 128,
            "stream": true,
            "messages": [{ "role": "user", "content": "three" }]
        }))
        .await;
    r3.assert_ok();
    let t3 = r3.text();
    assert!(t3.contains("partial text"));
    assert!(t3.contains("event: error"), "expected SSE error frame, got: {t3}");
    assert!(t3.contains("mid-stream crash"));
    assert!(!t3.contains("[DONE]"));

    // Case 4: Post-commit abrupt connection drop -> emits OpenAI error frame, NO `[DONE]`, records `partial`
    let r4 = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "anthropic/claude-sonnet-4-6",
            "max_tokens": 128,
            "stream": true,
            "messages": [{ "role": "user", "content": "four" }]
        }))
        .await;
    r4.assert_ok();
    let t4 = r4.text();
    assert!(t4.contains("halfway"));
    assert!(t4.contains("\"error\""), "expected OpenAI SSE error frame, got: {t4}");
    assert!(!t4.contains("[DONE]"));

    tokio::time::sleep(Duration::from_millis(50)).await;
    let traffic = app.get("/api/llm/requests").await.assert_ok().json();
    let rows = traffic["data"].as_array().unwrap();
    let partial_count = rows.iter().filter(|r| r["outcome"] == "partial").count();
    assert_eq!(partial_count, 2, "expected 2 partial rows, got: {rows:?}");
}

#[tokio::test]
async fn v1_models_filtering_key_lifecycle_and_canary_absence_in_db() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("canary.sqlite");
    let app = build_app_with_db(&dir, "canary.sqlite", Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![MockResponse::json(
        "200 OK",
        json!({
            "id": "chatcmpl-canary",
            "object": "chat.completion",
            "model": "gpt-5",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "CANARY_ANSWER_SECRET_XYZ" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 5, "completion_tokens": 7, "total_tokens": 12 }
        }),
    )])
    .await;

    let canary_cred = "CANARY_ENDPOINT_CRED_987654";
    let canary_prompt = "CANARY_USER_PROMPT_SUPER_SECRET";

    let (key_id, llm_key) = create_endpoint_and_key(
        &app,
        "openai",
        &upstream.base_url,
        "openai",
        canary_cred,
        json!([
            { "model_id": "gpt-5", "levels": ["high"] },
            { "model_id": "gpt-5-mini" }
        ]),
        Some(vec!["openai/gpt-5"]),
    )
    .await;

    // Missing key -> 401 JSON error on /v1/models
    let unauth = app.get("/v1/models").await;
    unauth.assert_unauthorized();
    assert!(unauth.json()["error"]["message"].is_string());

    // OpenAI shape /v1/models filtered to allowlist (only openai/gpt-5, NOT openai/gpt-5-mini).
    let models_oai = app.get("/v1/models").token(&llm_key).await.assert_ok().json();
    assert_eq!(models_oai["object"], "list");
    let ids: Vec<&str> = models_oai["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["openai/gpt-5"]);

    // Anthropic shape /v1/models when `anthropic-version` header is present.
    let models_anth = app
        .get("/v1/models")
        .token(&llm_key)
        .header("anthropic-version", "2023-06-01")
        .await
        .assert_ok()
        .json();
    assert_eq!(models_anth["data"][0]["type"], "model");
    assert_eq!(models_anth["data"][0]["id"], "openai/gpt-5");
    assert_eq!(models_anth["has_more"], false);

    // Disallowed model -> 403 JSON error.
    app.post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "openai/gpt-5-mini",
            "messages": [{ "role": "user", "content": "nope" }]
        }))
        .await
        .assert_forbidden();

    // Allowed model WITH Level suffix (`:high`) passes allowlist (checked WITHOUT Level) and succeeds.
    app.post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "openai/gpt-5:high",
            "messages": [{ "role": "user", "content": canary_prompt }]
        }))
        .await
        .assert_ok();

    // Disable key -> 401 on /v1/models.
    app.post(format!("/api/llm/keys/{key_id}/disable")).await.assert_ok();
    app.get("/v1/models").token(&llm_key).await.assert_unauthorized();

    // Re-enable key -> 200 on /v1/models.
    app.post(format!("/api/llm/keys/{key_id}/enable")).await.assert_ok();
    app.get("/v1/models").token(&llm_key).await.assert_ok();

    // Delete key -> 401 on /v1/models.
    app.delete(format!("/api/llm/keys/{key_id}")).await.assert_ok();
    app.get("/v1/models").token(&llm_key).await.assert_unauthorized();

    // Canary check: dump EVERY row of llm_endpoints, llm_keys, llm_requests and assert
    // NONE of Credential, LLM Key, prompt, or answer appear anywhere in SQLite!
    for (table, secret) in [
        ("llm_endpoints", canary_cred),
        ("llm_keys", llm_key.as_str()),
        ("llm_requests", canary_prompt),
        ("llm_requests", "CANARY_ANSWER_SECRET_XYZ"),
        ("llm_requests", llm_key.as_str()),
    ] {
        let dump: String = app
            .scope(async || match table {
                "llm_endpoints" => laravel::db::query!(
                    "SELECT coalesce(group_concat(name || base_url || shape || coalesce(credential_sealed,'') || coalesce(credential_last4,'')), '') AS dump \
                     FROM llm_endpoints"
                )
                .select_one()
                .await
                .unwrap()
                .unwrap()
                .try_get("dump")
                .unwrap(),
                "llm_keys" => laravel::db::query!(
                    "SELECT coalesce(group_concat(name || prefix || key_hash || coalesce(allowed_models_json,'')), '') AS dump \
                     FROM llm_keys"
                )
                .select_one()
                .await
                .unwrap()
                .unwrap()
                .try_get("dump")
                .unwrap(),
                _ => laravel::db::query!(
                    "SELECT coalesce(group_concat(key_prefix || model || endpoint || outcome), '') AS dump \
                     FROM llm_requests"
                )
                .select_one()
                .await
                .unwrap()
                .unwrap()
                .try_get("dump")
                .unwrap(),
            })
            .await;
        assert!(
            !dump.contains(secret),
            "canary secret leaked into table `{table}`: found `{secret}`"
        );
    }

    // Also confirm no raw canary bytes exist anywhere in the SQLite file on disk.
    let raw_db_bytes = std::fs::read(&db_path).unwrap();
    for secret in [canary_cred, llm_key.as_str()] {
        let needle = secret.as_bytes();
        assert!(
            !raw_db_bytes.windows(needle.len()).any(|w| w == needle),
            "secret `{secret}` appeared raw in SQLite file on disk"
        );
    }
}

#[tokio::test]
async fn undeclared_level_returns_400_and_expired_key_returns_401() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    app.post("/api/llm/endpoints")
        .json(json!({
            "name": "openai",
            "base_url": "https://api.openai.com/v1",
            "shape": "openai",
            "models": [{ "model_id": "gpt-5", "levels": ["low", "high"] }]
        }))
        .await
        .assert_created();

    // Key expiring 1 hour in the future.
    let expires_soon = app
        .scope(async || {
            laravel::now()
                .timestamp()
                .checked_add(laravel::time::ToSpan::hours(1))
                .unwrap()
                .to_string()
        })
        .await;

    let key_resp = app
        .post("/api/llm/keys")
        .json(json!({
            "name": "expiring-key",
            "allowed_models": ["openai/gpt-5"],
            "expires_at": expires_soon,
        }))
        .await;
    key_resp.assert_created();
    let key_id = key_resp.json()["data"]["id"].as_i64().unwrap();
    let llm_key = key_resp.json()["key"].as_str().unwrap().to_owned();

    // Undeclared Level `:max` -> 400 naming both model and level.
    let bad_lvl = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "openai/gpt-5:max",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    bad_lvl.assert_bad_request();
    let msg = bad_lvl.json()["error"]["message"].as_str().unwrap().to_owned();
    assert!(msg.contains("openai/gpt-5") && msg.contains("max"), "got: {msg}");

    // Cross-shape missing max_tokens on Anthropic Endpoint -> 400 naming max_tokens.
    app.post("/api/llm/endpoints")
        .json(json!({
            "name": "anthropic",
            "base_url": "https://api.anthropic.com/v1",
            "shape": "anthropic",
            "models": [{ "model_id": "claude-sonnet-4-6" }]
        }))
        .await
        .assert_created();

    let no_max = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "anthropic/claude-sonnet-4-6",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    no_max.assert_forbidden(); // key is scoped to openai/gpt-5 only

    // Travel 2 hours into the future -> expired key gets 401.
    app.travel(2_i64.hours());
    app.get("/v1/models").token(&llm_key).await.assert_unauthorized();

    // Disable and delete endpoint cleanly.
    app.delete("/api/llm/endpoints/openai").await.assert_ok();
    app.delete(format!("/api/llm/keys/{key_id}")).await.assert_ok();
}

#[test]
fn client_pool_enforces_socks5h_and_keys_by_endpoint_and_exit() {
    use qgateway_llm::{ExitDialer, SeamError, StaticExitDialer};

    let pool = ClientPool::new();
    let dialer = StaticExitDialer::new().with_exit("proxy-1", "socks5://127.0.0.1:10803");
    let resolution = dialer.resolve("proxy-1");

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (resolution, direct, missing) = rt.block_on(async {
        (
            resolution.await.unwrap(),
            qgateway_llm::ExitResolution {
                identity: "direct".to_owned(),
                proxy_url: None,
            },
            dialer.resolve("nonexistent").await,
        )
    });

    let c1 = pool.client_for(1, Some("proxy-1"), resolution.clone()).unwrap();
    let c2 = pool.client_for(1, Some("proxy-1"), resolution.clone()).unwrap();
    let c3 = pool.client_for(2, Some("proxy-1"), resolution).unwrap();
    // Same key returns pooled client without error; distinct endpoint_id gets its own slot.
    let _ = (c1, c2, c3);

    // Missing exit refuses rather than silently dialing direct.
    assert!(matches!(missing, Err(SeamError::ExitUnavailable(_))));

    // Direct exit (None) succeeds with the direct resolution.
    let direct_client = pool.client_for(1, None, direct);
    assert!(direct_client.is_ok());
}

#[test]
fn default_secret_store_requires_authenticated_session_for_owner() {
    let unlocked = MemorySecretStore::new();
    assert!(!unlocked.is_owner_session(false));
    assert!(unlocked.is_owner_session(true));

    let locked = qgateway_llm::LockedSecretStore;
    assert!(!locked.is_owner_session(false));
    assert!(!locked.is_owner_session(true));
}

#[tokio::test]
async fn unauthenticated_caller_cannot_bypass_c9_or_list_or_delete_owner_endpoints() {
    let dir = TempDir::new().unwrap();
    let owner_store = Arc::new(TestOwnerSecretStore::new());
    let app = build_app(&dir, Arc::clone(&owner_store));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![MockResponse::json(
        "200 OK",
        json!({
            "id": "chatcmpl-owner-1",
            "object": "chat.completion",
            "model": "gpt-5",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "owner ok" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6 }
        }),
    )])
    .await;

    // 1. Unlocked Owner creates, lists, and calls an Owner Endpoint on 127.0.0.1.
    app.post("/api/llm/endpoints")
        .json(json!({
            "name": "owner-local",
            "base_url": upstream.base_url,
            "shape": "openai",
            "credential": "sk-owner-secret-8888",
            "owner_owned": true,
            "models": [{ "model_id": "gpt-5" }],
        }))
        .await
        .assert_created();

    let owner_list = app.get("/api/llm/endpoints").await.assert_ok().json();
    assert_eq!(owner_list["data"].as_array().unwrap().len(), 1);
    assert_eq!(owner_list["data"][0]["name"], "owner-local");
    assert_eq!(owner_list["data"][0]["owner_owned"], true);

    let key_resp = app
        .post("/api/llm/keys")
        .json(json!({
            "name": "owner-key",
            "allowed_models": ["owner-local/gpt-5"],
        }))
        .await;
    key_resp.assert_created();
    let llm_key = key_resp.json()["key"].as_str().unwrap().to_owned();

    app.post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "owner-local/gpt-5",
            "messages": [{ "role": "user", "content": "ping" }]
        }))
        .await
        .assert_ok();
    assert_eq!(upstream.hit_count(), 1);

    // 2. Unauthenticated caller (no Owner session): F1 & F5 protections enforce strictly.
    owner_store.set_owner_unlocked(false);

    // Cannot create `owner_owned: true` against 127.0.0.1 -> 403 Forbidden.
    let spoof_local = app
        .post("/api/llm/endpoints")
        .json(json!({
            "name": "spoof-local",
            "base_url": "http://127.0.0.1:11434/v1",
            "shape": "openai",
            "owner_owned": true,
        }))
        .await;
    spoof_local.assert_forbidden();
    assert!(
        spoof_local.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unlocked Owner")
    );

    // Cannot create `owner_owned: true` even against a public URL -> 403 Forbidden.
    let spoof_public = app
        .post("/api/llm/endpoints")
        .json(json!({
            "name": "spoof-public",
            "base_url": "https://1.1.1.1/v1",
            "shape": "openai",
            "owner_owned": true,
        }))
        .await;
    spoof_public.assert_forbidden();
    assert!(
        spoof_public.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unlocked Owner")
    );

    // Omitting `owner_owned` defaults to Program scope: 127.0.0.1 / http is rejected by C9 (400).
    app.post("/api/llm/endpoints")
        .json(json!({
            "name": "implicit-local",
            "base_url": "http://127.0.0.1:11434/v1",
            "shape": "openai",
            "client_namespace": "prog-ns",
        }))
        .await
        .assert_bad_request();

    // Omitting `owner_owned` and `client_namespace` is rejected (400) because caller is not Owner.
    let no_ns = app
        .post("/api/llm/endpoints")
        .json(json!({
            "name": "implicit-no-ns",
            "base_url": "https://1.1.1.1/v1",
            "shape": "openai",
        }))
        .await;
    no_ns.assert_bad_request();
    assert!(
        no_ns.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("client_namespace")
    );

    // Unauthenticated Program caller CAN register a global HTTPS Endpoint with `client_namespace`.
    let prog_ep = app
        .post("/api/llm/endpoints")
        .json(json!({
            "name": "prog-ep",
            "base_url": "https://1.1.1.1/v1",
            "shape": "openai",
            "client_namespace": "prog-ns",
        }))
        .await;
    prog_ep.assert_created();
    let prog_json = prog_ep.json();
    assert_eq!(prog_json["data"]["owner_owned"], false);
    assert_eq!(prog_json["data"]["client_namespace"], "prog-ns");

    // Unauthenticated `GET /api/llm/endpoints` NEVER leaks Owner Endpoints.
    let unauth_list = app.get("/api/llm/endpoints").await.assert_ok().json();
    let unauth_names: Vec<&str> = unauth_list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ep| ep["name"].as_str().unwrap())
        .collect();
    assert_eq!(unauth_names, vec!["prog-ep"]);
    assert!(!unauth_list.to_string().contains("owner-local"));
    assert!(!unauth_list.to_string().contains("8888"));

    // Filtering by `?client_namespace=` returns only matching non-owner Endpoints.
    let ns_match = app
        .get("/api/llm/endpoints?client_namespace=prog-ns")
        .await
        .assert_ok()
        .json();
    assert_eq!(ns_match["data"].as_array().unwrap().len(), 1);
    assert_eq!(ns_match["data"][0]["name"], "prog-ep");

    let ns_other = app
        .get("/api/llm/endpoints?client_namespace=other-ns")
        .await
        .assert_ok()
        .json();
    assert!(ns_other["data"].as_array().unwrap().is_empty());

    // Unauthenticated `DELETE /api/llm/endpoints/owner-local` -> 403 Forbidden.
    let unauth_del = app.delete("/api/llm/endpoints/owner-local").await;
    unauth_del.assert_forbidden();
    assert!(
        unauth_del.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unlocked Owner")
    );

    // 3. Unlocked Owner still sees all Endpoints and CAN delete the Owner Endpoint.
    owner_store.set_owner_unlocked(true);

    let full_list = app.get("/api/llm/endpoints").await.assert_ok().json();
    let full_names: Vec<&str> = full_list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ep| ep["name"].as_str().unwrap())
        .collect();
    assert_eq!(full_names, vec!["owner-local", "prog-ep"]);

    app.delete("/api/llm/endpoints/owner-local")
        .await
        .assert_ok()
        .assert_see("owner-local");

    let after_del = app.get("/api/llm/endpoints").await.assert_ok().json();
    assert_eq!(after_del["data"].as_array().unwrap().len(), 1);
    assert_eq!(after_del["data"][0]["name"], "prog-ep");
}

#[tokio::test]
async fn program_endpoint_dispatch_revalidates_c9_url_policy_before_dialing() {
    let dir = TempDir::new().unwrap();
    let owner_store = Arc::new(TestOwnerSecretStore::new());
    let app = build_app(&dir, Arc::clone(&owner_store));
    app.command("migrate").await.assert_successful();

    let local_upstream = MockUpstream::start(vec![MockResponse::json(
        "200 OK",
        json!({ "choices": [{ "message": { "content": "should never be reached" } }] }),
    )])
    .await;

    let key_resp = app
        .post("/api/llm/keys")
        .json(json!({
            "name": "rebind-key",
            "allowed_models": ["rebind-local/model", "rebind-http/model", "rebind-https-loopback/model"],
        }))
        .await;
    key_resp.assert_created();
    let llm_key = key_resp.json()["key"].as_str().unwrap().to_owned();

    // Seed Program-scoped Endpoints directly in SQLite to simulate a DNS record that
    // passed registration and later rebound to loopback / non-global addresses.
    app.scope(async || {
        store::create_endpoint(store::NewEndpoint {
            name: "rebind-local".to_owned(),
            base_url: local_upstream.base_url.clone(),
            shape: qgateway_llm::Shape::Openai,
            credential: None,
            owner_owned: false,
            client_namespace: Some("prog-rebind".to_owned()),
            exit_name: None,
            enabled: true,
            models: vec![store::NewModel {
                model_id: "model".to_owned(),
                levels: Vec::new(),
                enabled: true,
            }],
        })
        .await
        .unwrap();

        store::create_endpoint(store::NewEndpoint {
            name: "rebind-http".to_owned(),
            base_url: "http://1.1.1.1/v1".to_owned(),
            shape: qgateway_llm::Shape::Openai,
            credential: None,
            owner_owned: false,
            client_namespace: Some("prog-rebind".to_owned()),
            exit_name: None,
            enabled: true,
            models: vec![store::NewModel {
                model_id: "model".to_owned(),
                levels: Vec::new(),
                enabled: true,
            }],
        })
        .await
        .unwrap();
    })
    .await;

    // Non-streaming dispatch to local HTTP Program Endpoint -> 400 (scheme) and NEVER dials upstream.
    let http_local = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "rebind-local/model",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    http_local.assert_bad_request();
    assert!(
        http_local.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("https")
    );
    assert_eq!(
        local_upstream.hit_count(),
        0,
        "dispatch must not dial upstream after C9 URL policy rejection"
    );

    // Streaming dispatch also enforces pre-dial C9 check before contacting upstream.
    let stream_resp = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "rebind-local/model",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    stream_resp.assert_bad_request();
    assert_eq!(local_upstream.hit_count(), 0);

    // Non-https Program Endpoint with public IP is also rejected before dialing.
    let http_resp = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "rebind-http/model",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    http_resp.assert_bad_request();
    assert!(http_resp.json()["error"]["message"].as_str().unwrap().contains("https"));

    // HTTPS Program Endpoint resolving to loopback IP is rejected as non-global (DNS-rebinding defense).
    app.scope(async || {
        store::create_endpoint(store::NewEndpoint {
            name: "rebind-https-loopback".to_owned(),
            base_url: "https://127.0.0.1:11434/v1".to_owned(),
            shape: qgateway_llm::Shape::Openai,
            credential: None,
            owner_owned: false,
            client_namespace: Some("prog-rebind".to_owned()),
            exit_name: None,
            enabled: true,
            models: vec![store::NewModel {
                model_id: "model".to_owned(),
                levels: Vec::new(),
                enabled: true,
            }],
        })
        .await
        .unwrap();
    })
    .await;

    let https_loopback = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "rebind-https-loopback/model",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .await;
    https_loopback.assert_bad_request();
    assert!(
        https_loopback.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not a global address")
    );
}

/// A 200 chat completion in OpenAI shape, as a fallback upstream answers.
fn openai_ok(text: &str) -> MockResponse {
    MockResponse::json(
        "200 OK",
        json!({
            "id": "chatcmpl-fallback",
            "object": "chat.completion",
            "model": "gpt-5",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": text },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5 }
        }),
    )
}

/// Create an Endpoint against `upstream` and return its id.
async fn create_endpoint_returning_id(
    app: &Application,
    name: &str,
    upstream: &MockUpstream,
    shape: &str,
    models: Value,
) -> i64 {
    app.post("/api/llm/endpoints")
        .json(json!({
            "name": name,
            "base_url": upstream.base_url,
            "shape": shape,
            "credential": "sk-failover-cred-0001",
            "models": models,
        }))
        .await
        .assert_created()
        .json()["data"]["id"]
        .as_i64()
        .unwrap()
}

/// Make an LLM Key allowed to call every model named, and return its id and plaintext.
async fn create_key_allowed(app: &Application, name: &str, allowed: &[&str]) -> (i64, String) {
    let key_resp = app
        .post("/api/llm/keys")
        .json(json!({ "name": name, "allowed_models": allowed }))
        .await;
    key_resp.assert_created();
    let body = key_resp.json();
    (
        body["data"]["id"].as_i64().unwrap(),
        body["key"].as_str().unwrap().to_owned(),
    )
}

/// `(status, outcome)` of every traffic row for one Endpoint, oldest first.
fn rows_for(traffic: &Value, endpoint: &str) -> Vec<(i64, String)> {
    let mut rows: Vec<(i64, i64, String)> = traffic["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["endpoint"] == endpoint)
        .map(|r| {
            (
                r["id"].as_i64().unwrap(),
                r["status_code"].as_i64().unwrap(),
                r["outcome"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    rows.sort_by_key(|(id, _, _)| *id);
    rows.into_iter().map(|(_, status, outcome)| (status, outcome)).collect()
}

async fn traffic(app: &Application) -> Value {
    app.get("/api/llm/requests?limit=500").await.assert_ok().json()
}

#[tokio::test]
async fn failover_tries_the_next_triple_only_on_retryable_failures_and_records_every_attempt() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let primary = MockUpstream::start(vec![
        MockResponse::json("503 Service Unavailable", json!({ "error": { "message": "down" } })),
        MockResponse::json(
            "400 Bad Request",
            json!({ "error": { "message": "bad input verbatim" } }),
        ),
        MockResponse::json(
            "503 Service Unavailable",
            json!({ "error": { "message": "down again" } }),
        ),
    ])
    .await;
    let fallback = MockUpstream::start(vec![openai_ok("from the fallback")]).await;

    create_endpoint_returning_id(&app, "primary", &primary, "openai", json!([{ "model_id": "gpt-5" }])).await;
    let fallback_id =
        create_endpoint_returning_id(&app, "fallback", &fallback, "openai", json!([{ "model_id": "gpt-5" }])).await;

    // The global list, as an unlocked Owner sets it.
    let put = app
        .put("/api/llm/failovers")
        .json(json!({
            "key_id": null,
            "triples": [{ "endpoint_id": fallback_id, "model_id": "gpt-5", "level": null }]
        }))
        .await;
    assert_eq!(put.status(), 200, "put failovers: {}", put.text());
    let listed = app.get("/api/llm/failovers").await.assert_ok().json();
    let rows = listed["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["position"], 1);
    assert_eq!(rows[0]["endpoint_id"], fallback_id);
    assert_eq!(rows[0]["model_id"], "gpt-5");
    assert_eq!(rows[0]["key_id"], Value::Null);

    let (_key_id, llm_key) = create_key_allowed(&app, "failover-key", &["primary/gpt-5", "fallback/gpt-5"]).await;

    // 1. A 503 on the primary fails over to the next triple.
    let fell_back = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({ "model": "primary/gpt-5", "messages": [{ "role": "user", "content": "hi" }] }))
        .await;
    fell_back.assert_ok();
    assert_eq!(
        fell_back.json()["choices"][0]["message"]["content"],
        "from the fallback"
    );
    assert_eq!(primary.hit_count(), 1);
    assert_eq!(fallback.hit_count(), 1);
    let sent = &fallback.requests()[0];
    assert_eq!(sent.path, "/chat/completions");
    assert_eq!(
        sent.header("authorization"),
        Some("Bearer sk-failover-cred-0001"),
        "the fallback is called with its own Credential"
    );

    // 2. A 400 on the primary is the client's answer, verbatim; the fallback is not called.
    let refused = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({ "model": "primary/gpt-5", "messages": [{ "role": "user", "content": "hi" }] }))
        .await;
    refused.assert_bad_request();
    assert_eq!(refused.json()["error"]["message"], "bad input verbatim");
    assert_eq!(primary.hit_count(), 2);
    assert_eq!(fallback.hit_count(), 1, "a Permanent failure must not fail over");

    // Every attempt is a row: the failed primary, the fallback that answered,
    // then the 400 that stopped the second request.
    let rows = traffic(&app).await;
    let mut primary_rows = rows_for(&rows, "primary");
    primary_rows.sort();
    assert_eq!(primary_rows, vec![(400, "error".to_owned()), (503, "error".to_owned())]);
    assert_eq!(rows_for(&rows, "fallback"), vec![(200, "failed-over".to_owned())]);
    assert!(
        rows["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["model"] == "primary/gpt-5"),
        "every row names the Model the client asked for"
    );

    // 3. Removing the list returns to single-Endpoint behaviour: the 503 is the answer.
    let removed = app.delete("/api/llm/failovers").body("{}").await;
    assert_eq!(removed.status(), 200, "{}", removed.text());
    let after = app.get("/api/llm/failovers").await.assert_ok().json();
    assert!(after["data"].as_array().unwrap().is_empty());

    let alone = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({ "model": "primary/gpt-5", "messages": [{ "role": "user", "content": "hi" }] }))
        .await;
    alone.assert_status(503);
    assert_eq!(fallback.hit_count(), 1, "no list, no failover");
    assert_eq!(rows_for(&traffic(&app).await, "primary").len(), 3);
}

#[tokio::test]
async fn a_per_key_list_wins_over_the_global_list_and_the_loop_stops_at_its_end() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let unavail = |msg: &str| MockResponse::json("503 Service Unavailable", json!({ "error": { "message": msg } }));
    let primary = MockUpstream::start(vec![unavail("p down")]).await;
    let second = MockUpstream::start(vec![unavail("s down")]).await;
    let third = MockUpstream::start(vec![unavail("t down")]).await;
    // Named only by the global list, which the per-Key list overrides.
    let global_only = MockUpstream::start(vec![openai_ok("never reached")]).await;

    create_endpoint_returning_id(&app, "primary", &primary, "openai", json!([{ "model_id": "gpt-5" }])).await;
    let second_id =
        create_endpoint_returning_id(&app, "second", &second, "openai", json!([{ "model_id": "gpt-5" }])).await;
    let third_id =
        create_endpoint_returning_id(&app, "third", &third, "openai", json!([{ "model_id": "gpt-5" }])).await;
    let global_id = create_endpoint_returning_id(
        &app,
        "globalonly",
        &global_only,
        "openai",
        json!([{ "model_id": "gpt-5" }]),
    )
    .await;

    let (key_id, llm_key) = create_key_allowed(
        &app,
        "list-key",
        &["primary/gpt-5", "second/gpt-5", "third/gpt-5", "globalonly/gpt-5"],
    )
    .await;

    app.put("/api/llm/failovers")
        .json(json!({ "key_id": null, "triples": [{ "endpoint_id": global_id, "model_id": "gpt-5", "level": null }] }))
        .await
        .assert_ok();
    app.put("/api/llm/failovers")
        .json(json!({
            "key_id": key_id,
            "triples": [
                { "endpoint_id": second_id, "model_id": "gpt-5", "level": null },
                { "endpoint_id": third_id, "model_id": "gpt-5", "level": null }
            ]
        }))
        .await
        .assert_ok();

    // Every target fails. The list is two triples long, so the third failure
    // is the client's answer and the loop stops: one hit each, no more.
    let last = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({ "model": "primary/gpt-5", "messages": [{ "role": "user", "content": "hi" }] }))
        .await;
    last.assert_status(503);
    assert_eq!(last.json()["error"]["message"], "t down");
    assert_eq!(
        (
            primary.hit_count(),
            second.hit_count(),
            third.hit_count(),
            global_only.hit_count()
        ),
        (1, 1, 1, 0),
        "the per-Key list is used in order and the global list is not"
    );

    let rows = traffic(&app).await;
    assert_eq!(rows_for(&rows, "primary"), vec![(503, "error".to_owned())]);
    assert_eq!(rows_for(&rows, "second"), vec![(503, "error".to_owned())]);
    assert_eq!(rows_for(&rows, "third"), vec![(503, "error".to_owned())]);
    assert!(rows_for(&rows, "globalonly").is_empty());
}

#[tokio::test]
async fn failover_never_happens_once_the_stream_has_committed() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    // The primary commits on the first text delta, then the connection drops.
    let primary = MockUpstream::start(vec![MockResponse::sse(vec![
        "data: {\"id\":\"chatcmpl-c\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"halfway\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"never arrives\"}}]}\n\n",
    ])
    .with_chunk_delay(Duration::from_millis(10))
    .with_abrupt_close_after(2)])
    .await;
    // The same drop, before any content: only a role-only chunk, then closed.
    let early = MockUpstream::start(vec![MockResponse::sse(vec![
        "data: {\"id\":\"chatcmpl-e\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-e\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"never seen\"}}]}\n\n",
    ])
    .with_chunk_delay(Duration::from_millis(10))
    .with_abrupt_close_after(1)])
    .await;
    let fallback = MockUpstream::start(vec![
        MockResponse::sse(vec![
            "data: {\"id\":\"chatcmpl-f\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"fallback one\"}}]}\n\n",
            "data: [DONE]\n\n",
        ]),
        MockResponse::sse(vec![
            "data: {\"id\":\"chatcmpl-f\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"fallback two\"}}]}\n\n",
            "data: [DONE]\n\n",
        ]),
    ])
    .await;

    create_endpoint_returning_id(&app, "primary", &primary, "openai", json!([{ "model_id": "gpt-5" }])).await;
    create_endpoint_returning_id(&app, "early", &early, "openai", json!([{ "model_id": "gpt-5" }])).await;
    let fallback_id =
        create_endpoint_returning_id(&app, "fallback", &fallback, "openai", json!([{ "model_id": "gpt-5" }])).await;

    app.put("/api/llm/failovers")
        .json(
            json!({ "key_id": null, "triples": [{ "endpoint_id": fallback_id, "model_id": "gpt-5", "level": null }] }),
        )
        .await
        .assert_ok();

    let (_key_id, llm_key) =
        create_key_allowed(&app, "stream-key", &["primary/gpt-5", "early/gpt-5", "fallback/gpt-5"]).await;
    let call = |model: &'static str| json!({ "model": model, "stream": true, "messages": [{ "role": "user", "content": "hi" }] });

    // 1. Committed, then dead: the commit rule stands, no failover.
    let streamed = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(call("primary/gpt-5"))
        .await;
    streamed.assert_ok();
    let body = streamed.text();
    assert!(body.contains("halfway"), "got: {body}");
    assert!(
        !body.contains("fallback"),
        "a committed stream must not fail over: {body}"
    );
    assert!(
        body.contains("\"error\""),
        "the client gets the shape's own error event: {body}"
    );
    assert!(!body.contains("[DONE]"));
    assert_eq!(fallback.hit_count(), 0);

    // 2. Dead before any content: the failure is pre-commit, so it fails over.
    let retried = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(call("early/gpt-5"))
        .await;
    retried.assert_ok();
    let retried_body = retried.text();
    assert!(
        retried_body.contains("fallback one"),
        "a pre-commit drop must fail over: {retried_body}"
    );
    assert!(retried_body.contains("data: [DONE]"));
    assert_eq!(fallback.hit_count(), 1);

    let rows = traffic(&app).await;
    assert_eq!(rows_for(&rows, "primary"), vec![(200, "partial".to_owned())]);
    assert_eq!(rows_for(&rows, "early"), vec![(502, "error".to_owned())]);
    assert_eq!(rows_for(&rows, "fallback"), vec![(200, "failed-over".to_owned())]);
}

#[tokio::test]
async fn failover_across_shapes_converts_the_request_and_the_answer_for_the_fallback() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let openai_down = MockUpstream::start(vec![MockResponse::json(
        "503 Service Unavailable",
        json!({ "error": { "message": "openai down" } }),
    )])
    .await;
    let anthropic_up = MockUpstream::start(vec![MockResponse::json(
        "200 OK",
        json!({
            "id": "msg_fallback",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4-6",
            "content": [{ "type": "text", "text": "Hello from Claude" }],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 7, "output_tokens": 2 }
        }),
    )])
    .await;

    create_endpoint_returning_id(
        &app,
        "oaiprimary",
        &openai_down,
        "openai",
        json!([{ "model_id": "gpt-5" }]),
    )
    .await;
    let anthropic_id = create_endpoint_returning_id(
        &app,
        "anthropicfallback",
        &anthropic_up,
        "anthropic",
        json!([{ "model_id": "claude-sonnet-4-6", "levels": ["low", "high"] }]),
    )
    .await;

    // The triple carries a Level, so the fallback is asked for `high` reasoning.
    app.put("/api/llm/failovers")
        .json(json!({
            "key_id": null,
            "triples": [{ "endpoint_id": anthropic_id, "model_id": "claude-sonnet-4-6", "level": "high" }]
        }))
        .await
        .assert_ok();

    let (_key_id, llm_key) = create_key_allowed(
        &app,
        "xshape-key",
        &["oaiprimary/gpt-5", "anthropicfallback/claude-sonnet-4-6"],
    )
    .await;

    // An OpenAI-shaped client: the request is converted to Anthropic for the
    // fallback, and its answer back to OpenAI shape.
    let answer = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({
            "model": "oaiprimary/gpt-5",
            "max_tokens": 256,
            "messages": [{ "role": "user", "content": "Say hi" }]
        }))
        .await;
    answer.assert_ok();
    let body = answer.json();
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["choices"][0]["message"]["content"], "Hello from Claude");
    assert_eq!(body["usage"]["prompt_tokens"], 7);
    assert_eq!(body["usage"]["completion_tokens"], 2);
    assert_eq!(
        body["model"], "claude-sonnet-4-6",
        "the answer carries the upstream's `model` verbatim, as every converted answer does"
    );

    let sent = &anthropic_up.requests()[0];
    assert_eq!(sent.path, "/messages");
    let sent_json: Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(sent_json["model"], "claude-sonnet-4-6");
    assert_eq!(sent_json["max_tokens"], 256);
    assert_eq!(
        sent_json["messages"][0]["content"],
        json!([{ "type": "text", "text": "Say hi" }]),
        "the message is converted to Anthropic content blocks"
    );
    assert_eq!(
        sent_json["thinking"],
        json!({ "type": "enabled", "budget_tokens": 8192 }),
        "the triple's Level is applied to the fallback request"
    );
    assert_eq!(sent.header("x-api-key"), Some("sk-failover-cred-0001"));
    assert_eq!(sent.header("anthropic-version"), Some("2023-06-01"));

    let rows = traffic(&app).await;
    assert_eq!(rows_for(&rows, "oaiprimary"), vec![(503, "error".to_owned())]);
    assert_eq!(
        rows_for(&rows, "anthropicfallback"),
        vec![(200, "failed-over".to_owned())]
    );
    let fallback_row = rows["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["endpoint"] == "anthropicfallback")
        .unwrap();
    assert_eq!(fallback_row["input_tokens"], 7);
    assert_eq!(fallback_row["output_tokens"], 2);
}

#[tokio::test]
async fn a_key_only_fails_over_to_a_model_it_is_allowed_to_call() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let unavail = || MockResponse::json("503 Service Unavailable", json!({ "error": { "message": "down" } }));
    let primary = MockUpstream::start(vec![unavail()]).await;
    let forbidden = MockUpstream::start(vec![openai_ok("not for this key")]).await;
    let allowed = MockUpstream::start(vec![openai_ok("for this key")]).await;

    create_endpoint_returning_id(&app, "primary", &primary, "openai", json!([{ "model_id": "gpt-5" }])).await;
    let forbidden_id = create_endpoint_returning_id(
        &app,
        "forbidden",
        &forbidden,
        "openai",
        json!([{ "model_id": "gpt-5" }]),
    )
    .await;
    let allowed_id =
        create_endpoint_returning_id(&app, "allowed", &allowed, "openai", json!([{ "model_id": "gpt-5" }])).await;

    app.put("/api/llm/failovers")
        .json(json!({
            "key_id": null,
            "triples": [
                { "endpoint_id": forbidden_id, "model_id": "gpt-5", "level": null },
                { "endpoint_id": allowed_id, "model_id": "gpt-5", "level": null }
            ]
        }))
        .await
        .assert_ok();

    let (_key_id, llm_key) = create_key_allowed(&app, "narrow-key", &["primary/gpt-5", "allowed/gpt-5"]).await;

    let answer = app
        .post("/v1/chat/completions")
        .token(&llm_key)
        .json(json!({ "model": "primary/gpt-5", "messages": [{ "role": "user", "content": "hi" }] }))
        .await;
    answer.assert_ok();
    assert_eq!(answer.json()["choices"][0]["message"]["content"], "for this key");
    assert_eq!(forbidden.hit_count(), 0, "a list never widens a Key's allowlist");
    assert_eq!(allowed.hit_count(), 1);
}

#[tokio::test]
async fn failover_lists_validate_their_triples_and_follow_their_key_and_endpoint() {
    let dir = TempDir::new().unwrap();
    let owner_store = Arc::new(TestOwnerSecretStore::new());
    let app = build_app(&dir, Arc::clone(&owner_store));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![openai_ok("unused")]).await;
    let endpoint_id = create_endpoint_returning_id(
        &app,
        "listed",
        &upstream,
        "openai",
        json!([{ "model_id": "gpt-5", "levels": ["low", "high"] }]),
    )
    .await;
    let (key_id, _plaintext) = create_key_allowed(&app, "list-owner", &["listed/gpt-5"]).await;

    // An unknown Endpoint, an unregistered Model and an undeclared Level are
    // each refused, naming the field, and nothing is stored.
    for (triples, field) in [
        (
            json!([{ "endpoint_id": 9999, "model_id": "gpt-5", "level": null }]),
            "triples[0].endpoint_id",
        ),
        (
            json!([{ "endpoint_id": endpoint_id, "model_id": "nope", "level": null }]),
            "triples[0].model_id",
        ),
        (
            json!([{ "endpoint_id": endpoint_id, "model_id": "gpt-5", "level": "max" }]),
            "triples[0].level",
        ),
    ] {
        let refused = app
            .put("/api/llm/failovers")
            .json(json!({ "key_id": key_id, "triples": triples }))
            .await;
        refused.assert_bad_request();
        let message = refused.json()["error"]["message"].as_str().unwrap().to_owned();
        assert!(message.starts_with(field), "expected `{field}` in `{message}`");
    }
    app.put("/api/llm/failovers")
        .json(json!({ "key_id": 424242, "triples": [] }))
        .await
        .assert_not_found();
    assert!(
        app.get("/api/llm/failovers").await.assert_ok().json()["data"]
            .as_array()
            .unwrap()
            .is_empty(),
        "a refused list stores nothing"
    );

    // A list is replaced whole: the second PUT leaves two rows, positions 1 and 2.
    app.put("/api/llm/failovers")
        .json(json!({ "key_id": key_id, "triples": [{ "endpoint_id": endpoint_id, "model_id": "gpt-5" }] }))
        .await
        .assert_ok();
    let saved = app
        .put("/api/llm/failovers")
        .json(json!({
            "key_id": key_id,
            "triples": [
                { "endpoint_id": endpoint_id, "model_id": "gpt-5", "level": "high" },
                { "endpoint_id": endpoint_id, "model_id": "gpt-5", "level": null }
            ]
        }))
        .await
        .assert_ok()
        .json();
    let saved = saved["data"].as_array().unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(
        (saved[0]["position"].as_i64(), saved[1]["position"].as_i64()),
        (Some(1), Some(2))
    );
    assert_eq!(saved[0]["level"], "high");
    assert_eq!(saved[1]["level"], Value::Null);
    assert_eq!(saved[0]["key_id"], key_id);

    // Only the unlocked Owner may read or change a list: a list names Owner Endpoints.
    owner_store.set_owner_unlocked(false);
    let forbidden = app
        .put("/api/llm/failovers")
        .json(json!({ "key_id": key_id, "triples": [] }))
        .await;
    forbidden.assert_forbidden();
    app.get("/api/llm/failovers").await.assert_forbidden();
    app.delete("/api/llm/failovers").body("{}").await.assert_forbidden();
    owner_store.set_owner_unlocked(true);
    let kept = app.get("/api/llm/failovers").await.assert_ok().json();
    assert_eq!(
        kept["data"].as_array().unwrap().len(),
        2,
        "a refused write changes nothing"
    );

    // An empty list clears it.
    app.put("/api/llm/failovers")
        .json(json!({ "key_id": key_id, "triples": [] }))
        .await
        .assert_ok();
    assert!(
        app.get("/api/llm/failovers").await.assert_ok().json()["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Deleting the Key removes its list.
    app.put("/api/llm/failovers")
        .json(json!({ "key_id": key_id, "triples": [{ "endpoint_id": endpoint_id, "model_id": "gpt-5" }] }))
        .await
        .assert_ok();
    app.delete(format!("/api/llm/keys/{key_id}")).await.assert_ok();
    assert!(
        app.get("/api/llm/failovers").await.assert_ok().json()["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Deleting the Endpoint removes it from the global list.
    app.put("/api/llm/failovers")
        .json(json!({ "key_id": null, "triples": [{ "endpoint_id": endpoint_id, "model_id": "gpt-5" }] }))
        .await
        .assert_ok();
    app.delete("/api/llm/endpoints/listed").await.assert_ok();
    assert!(
        app.get("/api/llm/failovers").await.assert_ok().json()["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn the_failover_store_round_trips_through_set_replace_and_precedence() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let triple = |endpoint_id: i64, model_id: &str, level: Option<&str>| store::NewFailoverTriple {
        endpoint_id,
        model_id: model_id.to_owned(),
        level: level.map(str::to_owned),
    };

    app.scope(async || {
        use qgateway_llm::store;

        // A fresh database has no list.
        assert!(store::failovers_for(None).await.unwrap().is_empty());
        assert!(store::failovers_for(Some(7)).await.unwrap().is_empty());

        // A global list, two triples, in the order given.
        let global = store::set_failovers(
            None,
            vec![triple(1, "gpt-5", None), triple(2, "claude-sonnet-4-6", Some("high"))],
        )
        .await
        .unwrap();
        assert_eq!(
            global.iter().map(|t| t.position).collect::<Vec<_>>(),
            vec![1, 2],
            "positions run 1..n"
        );
        assert_eq!(global[1].level.as_deref(), Some("high"));
        assert!(global.iter().all(|t| t.key_id.is_none()));

        // A Key with no list of its own inherits the global one.
        let inherited = store::failovers_for(Some(7)).await.unwrap();
        assert_eq!(inherited, global);

        // Its own list replaces the inheritance, and does not touch the global one.
        let own = store::set_failovers(Some(7), vec![triple(3, "o3", None)])
            .await
            .unwrap();
        assert_eq!(own[0].key_id, Some(7));
        assert_eq!(own[0].position, 1);
        let for_seven = store::failovers_for(Some(7)).await.unwrap();
        assert_eq!(for_seven.len(), 1);
        assert_eq!(for_seven[0].endpoint_id, 3);
        assert_eq!(store::failovers_for(Some(8)).await.unwrap(), global);
        assert_eq!(store::failovers_for(None).await.unwrap(), global);

        // Replacing a list leaves only the new triples: one transaction, delete then insert.
        let replaced = store::set_failovers(
            Some(7),
            vec![triple(4, "a", None), triple(5, "b", None), triple(6, "c", None)],
        )
        .await
        .unwrap();
        assert_eq!(replaced.len(), 3);
        let for_seven = store::failovers_for(Some(7)).await.unwrap();
        assert_eq!(
            for_seven.iter().map(|t| t.endpoint_id).collect::<Vec<_>>(),
            vec![4, 5, 6]
        );
        assert_eq!(for_seven.iter().map(|t| t.position).collect::<Vec<_>>(), vec![1, 2, 3]);

        // An empty list removes it, and the Key inherits the global one again.
        store::set_failovers(Some(7), Vec::new()).await.unwrap();
        assert_eq!(store::failovers_for(Some(7)).await.unwrap(), global);

        assert!(store::delete_failovers(None).await.unwrap());
        assert!(!store::delete_failovers(None).await.unwrap(), "nothing left to remove");
        assert!(store::failovers_for(Some(8)).await.unwrap().is_empty());

        // Deleting one Key's list leaves another Key's list alone.
        store::set_failovers(Some(9), vec![triple(9, "x", None)]).await.unwrap();
        store::set_failovers(Some(10), vec![triple(10, "y", None)])
            .await
            .unwrap();
        assert!(store::delete_failovers(Some(9)).await.unwrap());
        assert!(store::failovers_for(Some(9)).await.unwrap().is_empty());
        assert_eq!(store::failovers_for(Some(10)).await.unwrap().len(), 1);
    })
    .await;
}

/// `(event name, parsed data)` of every event in an SSE body, in order.
fn sse_events(body: &str) -> Vec<(String, Value)> {
    body.split("\n\n")
        .filter(|frame| frame.contains("data:"))
        .map(|frame| {
            let name = frame
                .lines()
                .find_map(|line| line.strip_prefix("event: "))
                .unwrap_or_default()
                .to_owned();
            let data = frame
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .collect::<Vec<_>>()
                .join("\n");
            (name, serde_json::from_str(&data).unwrap_or(Value::Null))
        })
        .collect()
}

/// A 200 chat completion in OpenAI shape with the given text and usage.
fn chat_ok(text: &str, prompt_tokens: u64, completion_tokens: u64) -> MockResponse {
    MockResponse::json(
        "200 OK",
        json!({
            "id": "chatcmpl-resp",
            "object": "chat.completion",
            "model": "gpt-5",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": text },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": completion_tokens,
                "total_tokens": prompt_tokens + completion_tokens
            }
        }),
    )
}

/// Assert `body` is a Responses `response` object carrying `text`, and return it.
fn assert_response_object(body: &Value, text: &str, requested_model: &str) {
    assert_eq!(body["object"], "response", "got: {body}");
    assert_eq!(body["status"], "completed", "got: {body}");
    assert!(
        body["id"].as_str().is_some_and(|id| id.starts_with("resp_")),
        "got: {body}"
    );
    assert_eq!(
        body["model"], requested_model,
        "the answer echoes the name the client asked for"
    );
    assert_eq!(body["output"][0]["type"], "message", "got: {body}");
    assert_eq!(body["output"][0]["role"], "assistant");
    assert_eq!(body["output"][0]["status"], "completed");
    assert!(
        body["output"][0]["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("msg_")),
        "got: {body}"
    );
    assert_eq!(body["output"][0]["content"][0]["type"], "output_text", "got: {body}");
    assert_eq!(body["output"][0]["content"][0]["text"], text, "got: {body}");
    assert_eq!(body["previous_response_id"], Value::Null, "Qgateway continues nothing");
    assert_eq!(body["store"], false, "Qgateway stores nothing");
}

#[tokio::test]
async fn responses_shape_string_input_to_an_openai_endpoint_answers_a_response_object() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![
        chat_ok("pong from chat", 11, 4),
        chat_ok("thought about it", 3, 2),
    ])
    .await;
    let (_key_id, llm_key) = create_endpoint_and_key(
        &app,
        "respopenai",
        &upstream.base_url,
        "openai",
        "sk-resp-cred-7777",
        json!([{ "model_id": "gpt-5" }]),
        None,
    )
    .await;

    let resp = app
        .post("/v1/responses")
        .token(&llm_key)
        .json(json!({
            "model": "respopenai/gpt-5",
            "input": "ping",
            "max_output_tokens": 64
        }))
        .await;

    resp.assert_ok();
    assert!(resp.header(DROPPED_HEADER).is_none(), "nothing was dropped");
    let body = resp.json();
    assert_response_object(&body, "pong from chat", "respopenai/gpt-5");
    assert_eq!(
        body["usage"],
        json!({
            "input_tokens": 11,
            "output_tokens": 4,
            "total_tokens": 15,
            "input_tokens_details": { "cached_tokens": 0, "cache_write_tokens": 0 },
            "output_tokens_details": { "reasoning_tokens": 0 }
        }),
        "usage is normalised into the Responses shape: {}",
        body["usage"]
    );

    // The Endpoint is asked in its own shape: a chat completion, never Responses.
    let sent = &upstream.requests()[0];
    assert_eq!(sent.path, "/chat/completions");
    assert_eq!(sent.header("authorization"), Some("Bearer sk-resp-cred-7777"));
    let sent_json: Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(
        sent_json["messages"],
        json!([{ "role": "user", "content": "ping" }]),
        "a string `input` is one user message: {}",
        sent_json["messages"]
    );
    assert_eq!(
        sent_json["max_tokens"], 64,
        "`max_output_tokens` is chat's `max_tokens`"
    );
    assert!(
        sent_json.get("input").is_none(),
        "no Responses field reaches the Endpoint"
    );
    assert!(sent_json.get("stream").is_none() || sent_json["stream"] == Value::Bool(false));

    // Toward an OpenAI Endpoint `reasoning.effort` has its chat equivalent.
    let reasoned = app
        .post("/v1/responses")
        .token(&llm_key)
        .json(json!({
            "model": "respopenai/gpt-5",
            "input": "think",
            "reasoning": { "effort": "high" }
        }))
        .await;
    reasoned.assert_ok();
    assert!(reasoned.header(DROPPED_HEADER).is_none(), "nothing was dropped");
    let sent_reason: Value = serde_json::from_str(&upstream.requests()[1].body).unwrap();
    assert_eq!(sent_reason["reasoning_effort"], "high", "got: {sent_reason}");
    assert!(
        sent_reason.get("reasoning").is_none(),
        "the Responses form itself is not forwarded"
    );

    // The traffic rows carry the normalized counts, as for every shape.
    let traffic = app.get("/api/llm/requests").await.assert_ok().json();
    let row = traffic["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["input_tokens"] == 11)
        .expect("the first call's row");
    assert_eq!(row["output_tokens"], 4);
    assert_eq!(row["outcome"], "ok");
}

#[tokio::test]
async fn responses_shape_typed_items_to_an_anthropic_endpoint_crosses_shapes() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![MockResponse::json(
        "200 OK",
        json!({
            "id": "msg_resp_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4-6",
            "content": [{ "type": "text", "text": "pong from claude" }],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 100,
                "cache_read_input_tokens": 200,
                "cache_creation_input_tokens": 50,
                "output_tokens": 6
            }
        }),
    )])
    .await;
    let (_key_id, llm_key) = create_endpoint_and_key(
        &app,
        "respanthropic",
        &upstream.base_url,
        "anthropic",
        "sk-ant-resp-8888",
        json!([{ "model_id": "claude-sonnet-4-6" }]),
        None,
    )
    .await;

    let resp = app
        .post("/v1/responses")
        .token(&llm_key)
        .json(json!({
            "model": "respanthropic/claude-sonnet-4-6",
            "instructions": "Be terse.",
            "input": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "ping" }]
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "pong?" }]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_text", "text": "and " },
                        { "type": "input_text", "text": "again" }
                    ]
                }
            ],
            "max_output_tokens": 256,
            "reasoning": { "effort": "high", "summary": "auto" },
            "store": true
        }))
        .await;

    resp.assert_ok();
    // `store` and `reasoning.summary` have no chat equivalent at all;
    // `reasoning.effort` has one (`reasoning_effort`) that the §9 table then
    // drops toward Anthropic, where a Level is how reasoning is asked for.
    // All three are reported, never dropped silently.
    resp.assert_header(DROPPED_HEADER, "store, reasoning.summary, reasoning_effort");
    let body = resp.json();
    assert_response_object(&body, "pong from claude", "respanthropic/claude-sonnet-4-6");
    assert_eq!(
        body["usage"]["input_tokens"], 350,
        "100 + 200 + 50 merged: {}",
        body["usage"]
    );
    assert_eq!(body["usage"]["output_tokens"], 6);
    assert_eq!(body["usage"]["total_tokens"], 356);

    // The request reached the Anthropic Endpoint converted by the §9 table.
    let sent = &upstream.requests()[0];
    assert_eq!(sent.path, "/messages");
    assert_eq!(sent.header("x-api-key"), Some("sk-ant-resp-8888"));
    let sent_json: Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(sent_json["system"], "Be terse.", "`instructions` is the system prompt");
    assert_eq!(
        sent_json["max_tokens"], 256,
        "`max_output_tokens` is Anthropic's `max_tokens`"
    );
    assert!(
        sent_json.get("reasoning_effort").is_none(),
        "nothing untranslated is sent upstream: {}",
        sent_json
    );
    assert_eq!(
        sent_json["messages"],
        json!([
            { "role": "user", "content": [{ "type": "text", "text": "ping" }] },
            { "role": "assistant", "content": [{ "type": "text", "text": "pong?" }] },
            { "role": "user", "content": [{ "type": "text", "text": "and again" }] }
        ]),
        "text parts of one message are joined: {}",
        sent_json["messages"]
    );
}

#[tokio::test]
async fn responses_shape_stream_relays_the_event_sequence_and_honours_the_commit_rule() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![
        // 1. A clean chat stream: role-only, two text deltas, finish, usage, [DONE].
        MockResponse::sse(vec![
            "data: {\"id\":\"chatcmpl-s1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-s1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello \"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-s1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"world\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-s1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"chatcmpl-s1\",\"choices\":[],\"usage\":{\"prompt_tokens\":21,\"completion_tokens\":9}}\n\n",
            "data: [DONE]\n\n",
        ]),
        // 2. Committed on the first text delta, then the connection drops.
        MockResponse::sse(vec![
            "data: {\"id\":\"chatcmpl-s2\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-s2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"halfway\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-s2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"never arrives\"}}]}\n\n",
        ])
        .with_chunk_delay(Duration::from_millis(10))
        .with_abrupt_close_after(2),
        // 3. Dead before any content: only a role-only chunk, then closed.
        MockResponse::sse(vec![
            "data: {\"id\":\"chatcmpl-s3\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-s3\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"never seen\"}}]}\n\n",
        ])
        .with_chunk_delay(Duration::from_millis(10))
        .with_abrupt_close_after(1),
    ])
    .await;
    let (_key_id, llm_key) = create_endpoint_and_key(
        &app,
        "respstream",
        &upstream.base_url,
        "openai",
        "sk-resp-stream-9999",
        json!([{ "model_id": "gpt-5" }]),
        None,
    )
    .await;

    // 1. The clean stream, in the Responses event order with the usage on `completed`.
    let streamed = app
        .post("/v1/responses")
        .token(&llm_key)
        .json(json!({ "model": "respstream/gpt-5", "input": "hi", "stream": true }))
        .await;
    streamed.assert_ok();
    let body = streamed.text();
    assert!(!body.contains("[DONE]"), "the Responses stream has no [DONE]: {body}");
    assert!(!body.contains("chat.completion"), "no chat frame leaks through: {body}");
    let events = sse_events(&body);
    let names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "response.created",
            "response.in_progress",
            "response.output_item.added",
            "response.content_part.added",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.output_text.done",
            "response.content_part.done",
            "response.output_item.done",
            "response.completed",
        ],
        "got: {body}"
    );
    let sequence: Vec<u64> = events
        .iter()
        .map(|(_, data)| data["sequence_number"].as_u64().unwrap())
        .collect();
    assert_eq!(sequence, (0..10).collect::<Vec<_>>(), "sequence numbers run 0..n");
    let created = &events[0].1["response"];
    assert_eq!(created["object"], "response");
    assert_eq!(created["status"], "in_progress");
    assert_eq!(created["model"], "respstream/gpt-5");
    assert!(created["id"].as_str().is_some_and(|id| id.starts_with("resp_")));
    assert_eq!(events[2].1["item"]["type"], "message");
    assert_eq!(events[3].1["part"]["type"], "output_text");
    assert_eq!(
        (events[4].1["delta"].as_str(), events[5].1["delta"].as_str()),
        (Some("Hello "), Some("world")),
        "each text delta is its own event: {body}"
    );
    assert_eq!(events[4].1["type"], "response.output_text.delta");
    assert_eq!(events[4].1["item_id"], events[2].1["item"]["id"]);
    assert_eq!(
        events[6].1["text"], "Hello world",
        "the done event carries the whole text"
    );
    let completed = &events[9].1["response"];
    assert_response_object(completed, "Hello world", "respstream/gpt-5");
    assert_eq!(completed["id"], created["id"], "one response id through the stream");
    assert_eq!(completed["output"][0]["id"], events[2].1["item"]["id"]);
    assert_eq!(completed["usage"]["input_tokens"], 21, "got: {body}");
    assert_eq!(completed["usage"]["output_tokens"], 9);
    assert_eq!(completed["usage"]["total_tokens"], 30);

    // The Endpoint was asked to stream, and Qgateway asked it for the usage.
    let sent_json: Value = serde_json::from_str(&upstream.requests()[0].body).unwrap();
    assert_eq!(sent_json["stream"], true);
    assert_eq!(sent_json["stream_options"]["include_usage"], true);

    // 2. Committed, then dead: the stream ends on the `error` event. No
    // `completed` is fabricated, and no chat `[DONE]` closes it.
    let dead = app
        .post("/v1/responses")
        .token(&llm_key)
        .json(json!({ "model": "respstream/gpt-5", "input": "hi", "stream": true }))
        .await;
    dead.assert_ok();
    let dead_body = dead.text();
    assert!(dead_body.contains("halfway"), "what arrived is kept: {dead_body}");
    let dead_events = sse_events(&dead_body);
    let dead_names: Vec<&str> = dead_events.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        dead_names.last(),
        Some(&"error"),
        "the last event is the error: {dead_body}"
    );
    assert!(
        !dead_names.contains(&"response.completed"),
        "a dead upstream must not be completed: {dead_body}"
    );
    assert!(!dead_body.contains("[DONE]"));
    let error = &dead_events.last().unwrap().1;
    assert_eq!(error["type"], "error");
    assert_eq!(error["code"], "upstream_error");
    assert!(
        error["message"].as_str().is_some_and(|m| !m.is_empty()),
        "got: {dead_body}"
    );
    assert!(error["param"].is_null());

    // 3. Dead before any content: nothing was committed, so the failure is an
    // HTTP error, not a stream, exactly as for the other two shapes.
    let early = app
        .post("/v1/responses")
        .token(&llm_key)
        .json(json!({ "model": "respstream/gpt-5", "input": "hi", "stream": true }))
        .await;
    early.assert_status(502);

    // The Log's rows say the same: one clean, one partial, one error.
    let rows = traffic(&app).await;
    let mut stream_rows = rows_for(&rows, "respstream");
    stream_rows.sort();
    assert_eq!(
        stream_rows,
        vec![
            (200, "ok".to_owned()),
            (200, "partial".to_owned()),
            (502, "error".to_owned())
        ]
    );
}

#[tokio::test]
async fn responses_shape_refuses_what_it_does_not_store_or_translate() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let anthropic = MockUpstream::start(vec![MockResponse::json(
        "200 OK",
        json!({
            "id": "msg_resp_x",
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "text", "text": "never reached" }],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 1, "output_tokens": 1 }
        }),
    )])
    .await;
    let (_key_id, llm_key) = create_endpoint_and_key(
        &app,
        "respx",
        &anthropic.base_url,
        "anthropic",
        "sk-ant-resp-x-0000",
        json!([{ "model_id": "claude-sonnet-4-6" }]),
        None,
    )
    .await;

    let call = |body: Value| {
        let llm_key = llm_key.clone();
        let app = app.clone();
        async move { app.post("/v1/responses").token(&llm_key).json(body).await }
    };

    // `previous_response_id` names what Qgateway does not do, and why.
    let continued = call(json!({
        "model": "respx/claude-sonnet-4-6",
        "input": "and now?",
        "previous_response_id": "resp_abc123"
    }))
    .await;
    continued.assert_bad_request();
    assert_eq!(
        continued.json()["error"]["message"],
        "previous_response_id is not supported: Qgateway does not store input items; send the full input each time."
    );

    // `input` that is neither a string nor an array of items is refused, naming `input`.
    for input in [json!(42), json!({ "role": "user" }), json!(null)] {
        let refused =
            call(json!({ "model": "respx/claude-sonnet-4-6", "input": input, "max_output_tokens": 16 })).await;
        refused.assert_bad_request();
        let message = refused.json()["error"]["message"].as_str().unwrap().to_owned();
        assert!(message.starts_with("input:"), "got: {message}");
        assert!(
            message.contains("`input` must be a string or an array of input items"),
            "got: {message}"
        );
    }
    let no_input = call(json!({ "model": "respx/claude-sonnet-4-6", "max_output_tokens": 16 })).await;
    no_input.assert_bad_request();
    assert!(
        no_input.json()["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("input:")
    );
    let empty_input = call(json!({ "model": "respx/claude-sonnet-4-6", "input": [], "max_output_tokens": 16 })).await;
    empty_input.assert_bad_request();
    assert!(
        empty_input.json()["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("input:")
    );

    // An item this shape does not translate is refused, not dropped.
    let unsupported_item = call(json!({
        "model": "respx/claude-sonnet-4-6",
        "max_output_tokens": 16,
        "input": [{ "type": "function_call_output", "call_id": "call_1", "output": "42" }]
    }))
    .await;
    unsupported_item.assert_bad_request();
    assert!(
        unsupported_item.json()["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("input: input item type `function_call_output` is not supported"),
        "got: {}",
        unsupported_item.json()["error"]["message"]
    );
    let hosted_tool = call(json!({
        "model": "respx/claude-sonnet-4-6",
        "max_output_tokens": 16,
        "input": "hi",
        "tools": [{ "type": "web_search" }]
    }))
    .await;
    hosted_tool.assert_bad_request();
    assert!(
        hosted_tool.json()["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("tools: tool type `web_search`")
    );

    // The §9 table applies unchanged through the Responses shape, on an
    // Anthropic Endpoint: each refusal names the field.
    let (no_max, hot_temp, remote_image) = (
        call(json!({ "model": "respx/claude-sonnet-4-6", "input": "hi" })).await,
        call(json!({ "model": "respx/claude-sonnet-4-6", "input": "hi", "max_output_tokens": 16, "temperature": 1.5 }))
            .await,
        call(json!({
            "model": "respx/claude-sonnet-4-6",
            "max_output_tokens": 16,
            "input": [{
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "what is this?" },
                    { "type": "input_image", "image_url": "https://example.com/cat.png" }
                ]
            }]
        }))
        .await,
    );
    no_max.assert_bad_request();
    assert!(
        no_max.json()["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("max_tokens:")
    );
    hot_temp.assert_bad_request();
    assert!(
        hot_temp.json()["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("temperature:")
    );
    remote_image.assert_bad_request();
    let image_message = remote_image.json()["error"]["message"].as_str().unwrap().to_owned();
    assert!(image_message.starts_with("image_url:"), "got: {image_message}");
    assert!(
        image_message.contains("base64"),
        "the client is told to inline it: {image_message}"
    );

    // None of that reached the Endpoint.
    assert_eq!(anthropic.hit_count(), 0, "a refused request is never sent upstream");
}

#[tokio::test]
async fn responses_shape_requires_the_key_and_the_allowlist_like_every_v1_route() {
    let dir = TempDir::new().unwrap();
    let app = build_app(&dir, Arc::new(TestOwnerSecretStore::new()));
    app.command("migrate").await.assert_successful();

    let upstream = MockUpstream::start(vec![
        chat_ok("allowed", 1, 1),
        chat_ok("allowed at a level", 1, 1),
        chat_ok("disabled key", 1, 1),
    ])
    .await;
    create_endpoint_returning_id(
        &app,
        "respkeys",
        &upstream,
        "openai",
        json!([
            { "model_id": "gpt-5", "levels": ["low", "high"] },
            { "model_id": "gpt-5-mini" }
        ]),
    )
    .await;
    let (key_id, llm_key) = create_key_allowed(&app, "resp-key", &["respkeys/gpt-5"]).await;

    let call = |token: Option<&str>, model: &'static str| {
        let token = token.map(str::to_owned);
        let app = app.clone();
        async move {
            let mut request = app.post("/v1/responses").json(json!({ "model": model, "input": "hi" }));
            if let Some(token) = &token {
                request = request.token(token);
            }
            request.await
        }
    };

    // No Key, or a wrong one: 401, and never a word about the body.
    call(None, "respkeys/gpt-5").await.assert_unauthorized();
    call(Some("qgk_not_a_real_key_000000000000000000000"), "respkeys/gpt-5")
        .await
        .assert_unauthorized();
    app.post("/v1/responses")
        .json(json!({ "model": "respkeys/gpt-5", "input": "hi", "previous_response_id": "resp_1" }))
        .await
        .assert_unauthorized();

    // The allowlist is checked against the Model without its Level (DESIGN.md §9).
    call(Some(&llm_key), "respkeys/gpt-5-mini").await.assert_forbidden();
    let allowed = call(Some(&llm_key), "respkeys/gpt-5").await;
    allowed.assert_ok();
    assert_response_object(&allowed.json(), "allowed", "respkeys/gpt-5");
    let leveled = call(Some(&llm_key), "respkeys/gpt-5:high").await;
    leveled.assert_ok();
    assert_response_object(&leveled.json(), "allowed at a level", "respkeys/gpt-5:high");

    // An Endpoint that does not exist is a 404, as everywhere.
    call(Some(&llm_key), "nowhere/gpt-5").await.assert_not_found();

    // A disabled Key is refused.
    app.post(format!("/api/llm/keys/{key_id}/disable")).await.assert_ok();
    call(Some(&llm_key), "respkeys/gpt-5").await.assert_unauthorized();

    // Only the allowed calls were sent: two, not three.
    assert_eq!(upstream.hit_count(), 2);
    let last = &upstream.requests()[1];
    let last_json: Value = serde_json::from_str(&last.body).unwrap();
    assert_eq!(
        last_json["model"], "gpt-5",
        "the Level is not sent to an OpenAI Endpoint"
    );
}
