//! The LLM Capability's service provider, Interface routes (`/api/llm/*`),
//! and stateless LLM address routes (`/v1/*`) (DESIGN.md §2, §4, §8, §9).

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use futures_util::StreamExt;
use laravel::container::{Inject, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode, Streamed};
use laravel::routing::Params;
use laravel::time::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{ClientError, ClientPool, collect_bytes};
use crate::convert::{ConversionError, DROPPED_HEADER, Shape, convert_response, prepare_request};
use crate::keys::{KeyAuthError, check_key_status, extract_key_from_headers, generate_key, is_model_allowed};
use crate::naming::{NamingError, seed_levels, split_endpoint_and_model, validate_endpoint_name};
use crate::seam::{DirectExitDialer, ExitDialer, LockedSecretStore, SealedSecret, SeamError, SecretStore};
use crate::sse::{PreCommitError, RelayItem, SseRelay, StreamOutcome};
use crate::store::{
    self, EndpointRecord, LlmKeyRecord, ModelRecord, NewEndpoint, NewLlmKey, NewModel, StoredKeyAuth, TrafficRecord,
};
use crate::url_policy::{EndpointScope, UrlPolicyError, validate_endpoint_url};

laravel::db::migrations!(pub fn migrations = "migrations");

/// Default maximum upstream error body size read before commit (1 MiB).
const MAX_ERROR_BODY_BYTES: usize = 1024 * 1024;

/// The LLM Capability's service provider.
///
/// Registers:
/// - Package migrations (`llm_endpoints`, `llm_models`, `llm_keys`, `llm_requests`)
/// - Safe default trait seams (`LockedSecretStore`, `DirectExitDialer`) and `ClientPool`
/// - Management Interface routes under `/api/llm/*` (with `EncryptCookies` + `StartSession`)
/// - Stateless LLM address routes under `/v1/*` (no session, no CSRF, LLM Key required)
#[derive(Debug, Default, Clone, Copy)]
pub struct LlmServiceProvider;

impl ServiceProvider for LlmServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.instance_as(Arc::new(LockedSecretStore) as Arc<dyn SecretStore>);
        app.instance_as(Arc::new(DirectExitDialer) as Arc<dyn ExitDialer>);
        app.instance(ClientPool::new());

        app.migrations().add(migrations());

        app.routing().api(|route| {
            route.group(|route| {
                route.get("/llm/endpoints", handlers::list_endpoints);
                route.post("/llm/endpoints", handlers::create_endpoint);
                route.delete("/llm/endpoints/{name}", handlers::delete_endpoint);

                route.get("/llm/keys", handlers::list_keys);
                route.post("/llm/keys", handlers::create_key);
                route.post("/llm/keys/{id}/disable", handlers::disable_key);
                route.post("/llm/keys/{id}/enable", handlers::enable_key);
                route.delete("/llm/keys/{id}", handlers::delete_key);

                route.get("/llm/requests", handlers::list_requests);
            });
        });

        app.routing().routes(|route| {
            route.get("/v1/models", handlers::v1_models);
            route.post("/v1/chat/completions", handlers::v1_chat_completions);
            route.post("/v1/messages", handlers::v1_messages);
        });
    }
}

/// Delete traffic rows from `llm_requests` older than `days` days.
pub async fn prune_traffic(days: i64) -> laravel::Result<u64> {
    store::prune_traffic(days).await
}

// ---------------------------------------------------------------------------
// Request payloads for /api/llm/*
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct CreateEndpointPayload {
    name: String,
    base_url: String,
    shape: String,
    credential: Option<String>,
    owner_owned: Option<bool>,
    client_namespace: Option<String>,
    exit_name: Option<String>,
    enabled: Option<bool>,
    models: Option<Vec<CreateModelPayload>>,
}

#[derive(Debug, Deserialize)]
struct CreateModelPayload {
    model_id: String,
    levels: Option<Vec<String>>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct CreateKeyPayload {
    name: String,
    allowed_models: Option<Vec<String>>,
    expires_at: Option<String>,
}

// ---------------------------------------------------------------------------
// JSON error & response helpers
// ---------------------------------------------------------------------------

fn json_error(status: StatusCode, error_type: &str, message: impl Into<String>) -> Response {
    let body = json!({
        "error": {
            "type": error_type,
            "message": message.into(),
        }
    });
    let mut response = Json(body).into_response();
    *response.status_mut() = status;
    response
}

fn conversion_error_response(error: ConversionError) -> Response {
    match error {
        ConversionError::InvalidJson(msg) => json_error(StatusCode::BAD_REQUEST, "invalid_request_error", msg),
        ConversionError::InvalidField { field, reason } => json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            format!("{field}: {reason}"),
        ),
    }
}

fn naming_error_response(error: NamingError) -> Response {
    match error {
        NamingError::UnsupportedLevel { .. } => {
            json_error(StatusCode::BAD_REQUEST, "invalid_request_error", error.to_string())
        }
        other => json_error(StatusCode::BAD_REQUEST, "invalid_request_error", other.to_string()),
    }
}

fn url_policy_error_response(error: UrlPolicyError) -> Response {
    json_error(StatusCode::BAD_REQUEST, "invalid_request_error", error.to_string())
}

fn seam_error_response(error: SeamError) -> Response {
    match error {
        SeamError::VaultLocked => json_error(StatusCode::SERVICE_UNAVAILABLE, "vault_locked", error.to_string()),
        SeamError::ExitUnavailable(_) => json_error(StatusCode::BAD_GATEWAY, "exit_unavailable", error.to_string()),
        SeamError::Other(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "secret_error", error.to_string()),
    }
}

fn client_error_response(error: ClientError) -> Response {
    match error {
        ClientError::Exit(err) => seam_error_response(err),
        ClientError::InvalidUrl(msg) | ClientError::InvalidProxy(msg) => {
            json_error(StatusCode::BAD_REQUEST, "invalid_request_error", msg)
        }
        ClientError::Transport(msg) => json_error(StatusCode::BAD_GATEWAY, "upstream_error", msg),
    }
}

fn attach_dropped_header(mut response: Response, dropped: &[String]) -> Response {
    if let Some(value) = crate::convert::format_dropped(dropped)
        && let Ok(header_val) = laravel::http::HeaderValue::from_str(&value)
    {
        response.headers_mut().insert(DROPPED_HEADER, header_val);
    }
    response
}

async fn authenticate_v1_request(request: &Request) -> Result<StoredKeyAuth, Response> {
    let candidate = extract_key_from_headers(request.headers());
    let rows = store::list_key_auth_rows().await.map_err(|_| {
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "failed to read LLM Keys",
        )
    })?;

    if rows.is_empty() {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            KeyAuthError::Invalid.message(),
        ));
    }

    let now_unix = laravel::now().timestamp().as_second();
    let mut matched: Option<StoredKeyAuth> = None;
    for row in rows {
        if crate::keys::verify_key_hash(candidate.as_deref().unwrap_or(""), &row.key_hash) {
            matched = Some(row);
        }
    }

    if candidate.is_none() {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            KeyAuthError::Missing.message(),
        ));
    }

    let Some(key_row) = matched else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            KeyAuthError::Invalid.message(),
        ));
    };

    if let Err(auth_err) = check_key_status(
        candidate.as_deref(),
        &key_row.key_hash,
        key_row.disabled,
        key_row.expires_at,
        now_unix,
    ) {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            auth_err.message(),
        ));
    }

    Ok(key_row)
}

/// Resolved routing target for a `/v1/*` model invocation.
struct ResolvedRoute {
    endpoint: EndpointRecord,
    credential_plaintext: Option<String>,
    upstream_model: String,
    level: Option<String>,
}

async fn resolve_target_model(
    raw_model: &str,
    key: &StoredKeyAuth,
    secret_store: &dyn SecretStore,
) -> Result<ResolvedRoute, Response> {
    let parsed = split_endpoint_and_model(raw_model).map_err(naming_error_response)?;

    let Some(found) = store::find_endpoint_by_name(&parsed.endpoint_name).await.map_err(|_| {
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "failed to read Endpoints",
        )
    })?
    else {
        return Err(json_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("Endpoint `{}` does not exist", parsed.endpoint_name),
        ));
    };

    if !found.record.enabled {
        return Err(json_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("Endpoint `{}` is disabled", parsed.endpoint_name),
        ));
    }

    let resolved = resolve_endpoint_model(&found.record, &parsed.model_part)?;

    // Allowlist is checked against the Model WITHOUT its Level (DESIGN.md §9).
    let bare = resolved_bare_model(&found.record.name, &resolved.upstream_model);
    if !is_model_allowed(key.allowed_models.as_deref(), &bare) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "permission_error",
            format!("LLM Key is not allowed to call `{bare}`"),
        ));
    }

    let credential_plaintext = match found.credential_sealed {
        Some(sealed) => {
            let last4 = found.credential_last4.unwrap_or_default();
            let plaintext = secret_store
                .open(&SealedSecret {
                    ciphertext: sealed,
                    last4,
                })
                .map_err(seam_error_response)?;
            Some(plaintext)
        }
        None => None,
    };

    Ok(ResolvedRoute {
        endpoint: found.record,
        credential_plaintext,
        upstream_model: resolved.upstream_model,
        level: resolved.level,
    })
}

struct ResolvedEndpointModel {
    upstream_model: String,
    level: Option<String>,
}

fn resolve_endpoint_model(endpoint: &EndpointRecord, model_part: &str) -> Result<ResolvedEndpointModel, Response> {
    // 1. Exact match on registered model_id (covers tags such as `ollama/llama3:8b`
    //    when registered as `llama3:8b`).
    if let Some(model) = endpoint.models.iter().find(|m| m.enabled && m.model_id == model_part) {
        return Ok(ResolvedEndpointModel {
            upstream_model: model.model_id.clone(),
            level: None,
        });
    }

    // 2. Check trailing `:<word>` against declared Levels on the base Model.
    if let Some((base, suffix)) = model_part.rsplit_once(':')
        && !base.is_empty()
        && crate::naming::is_known_level(suffix)
        && let Some(model) = endpoint.models.iter().find(|m| m.enabled && m.model_id == base)
    {
        if model.levels.iter().any(|lvl| lvl == suffix) {
            return Ok(ResolvedEndpointModel {
                upstream_model: model.model_id.clone(),
                level: Some(suffix.to_owned()),
            });
        }
        return Err(naming_error_response(NamingError::UnsupportedLevel {
            model: format!("{}/{base}", endpoint.name),
            level: suffix.to_owned(),
        }));
    }

    Err(json_error(
        StatusCode::NOT_FOUND,
        "not_found_error",
        format!("Model `{}/{model_part}` is not registered or disabled", endpoint.name),
    ))
}

fn resolved_bare_model(endpoint_name: &str, upstream_model: &str) -> String {
    format!("{endpoint_name}/{upstream_model}")
}

fn build_upstream_url(base_url: &str, endpoint_shape: Shape, suffix: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    match endpoint_shape {
        Shape::Openai => {
            if let Some(prefix) = trimmed.strip_suffix("/chat/completions") {
                format!("{prefix}/{suffix}")
            } else {
                format!("{trimmed}/{suffix}")
            }
        }
        Shape::Anthropic => {
            if let Some(prefix) = trimmed.strip_suffix("/messages") {
                format!("{prefix}/{suffix}")
            } else {
                format!("{trimmed}/{suffix}")
            }
        }
    }
}

fn build_upstream_headers(
    endpoint_shape: Shape,
    credential: Option<&str>,
    anthropic_version: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut headers = Vec::new();
    match endpoint_shape {
        Shape::Openai => {
            if let Some(cred) = credential {
                headers.push(("authorization", format!("Bearer {cred}")));
            }
        }
        Shape::Anthropic => {
            headers.push((
                "anthropic-version",
                anthropic_version.unwrap_or("2023-06-01").to_owned(),
            ));
            if let Some(cred) = credential {
                headers.push(("x-api-key", cred.to_owned()));
            }
        }
    }
    headers
}

async fn handle_model_call(
    request: Request,
    client_shape: Shape,
    pool: Inject<ClientPool>,
    secret_store: Inject<dyn SecretStore>,
    exit_dialer: Inject<dyn ExitDialer>,
) -> Response {
    let started = Instant::now();

    let key = match authenticate_v1_request(&request).await {
        Ok(key) => key,
        Err(resp) => return resp,
    };

    let Some(raw_bytes) = request.content() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "request body must be JSON",
        );
    };
    let raw_bytes = raw_bytes.clone();

    let parsed_json: Value = match serde_json::from_slice(&raw_bytes) {
        Ok(v) => v,
        Err(error) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("invalid JSON body: {error}"),
            );
        }
    };

    let Some(requested_model) = parsed_json.get("model").and_then(Value::as_str).map(str::to_owned) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "missing required string field `model`",
        );
    };

    let stream = parsed_json.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let anthropic_version = request.header("anthropic-version").map(str::to_owned);

    let target = match resolve_target_model(&requested_model, &key, &*secret_store).await {
        Ok(target) => target,
        Err(resp) => return resp,
    };

    // Re-validate Program Endpoints against C9 URL policy immediately before dialing
    // to close DNS-rebinding TOCTOU between registration and dispatch.
    if !target.endpoint.owner_owned
        && let Err(error) = validate_endpoint_url(&target.endpoint.base_url, EndpointScope::Program).await
    {
        return url_policy_error_response(error);
    }

    let converted = match prepare_request(
        client_shape,
        target.endpoint.shape,
        &raw_bytes,
        &target.upstream_model,
        target.level.as_deref(),
    ) {
        Ok(converted) => converted,
        Err(error) => return conversion_error_response(error),
    };

    let suffix = match target.endpoint.shape {
        Shape::Openai => "chat/completions",
        Shape::Anthropic => "messages",
    };
    let upstream_url = build_upstream_url(&target.endpoint.base_url, target.endpoint.shape, suffix);
    let upstream_headers = build_upstream_headers(
        target.endpoint.shape,
        target.credential_plaintext.as_deref(),
        anthropic_version.as_deref(),
    );

    let endpoint_id = target.endpoint.id;
    let endpoint_name = target.endpoint.name.clone();
    let endpoint_shape = target.endpoint.shape;
    let exit_name = target.endpoint.exit_name.clone();
    let key_prefix = key.prefix.clone();

    if stream {
        let streamed = match pool
            .send_stream(
                endpoint_id,
                exit_name.as_deref(),
                &*exit_dialer,
                &upstream_url,
                &upstream_headers,
                converted.body,
            )
            .await
        {
            Ok(resp) => resp,
            Err(error) => {
                let _ = store::record_request(
                    &key_prefix,
                    &requested_model,
                    &endpoint_name,
                    502,
                    "error",
                    None,
                    None,
                    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
                )
                .await;
                return client_error_response(error);
            }
        };

        // Pre-commit non-2xx HTTP status (including C9 3xx redirects!): pass straight through as HTTP error.
        if !streamed.successful() {
            let status = streamed.status();
            let upstream_content_type = streamed.header("content-type").map(str::to_owned);
            let body = collect_bytes(streamed.chunks(), MAX_ERROR_BODY_BYTES)
                .await
                .unwrap_or_default();
            let status_u16 = status.as_u16();
            let _ = store::record_request(
                &key_prefix,
                &requested_model,
                &endpoint_name,
                i32::from(status_u16),
                "error",
                None,
                None,
                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            )
            .await;

            let mut resp = Response::new(laravel::axum::body::Body::from(body)).with_status(status);
            if let Some(ct) = upstream_content_type
                && let Ok(val) = laravel::http::HeaderValue::from_str(&ct)
            {
                resp.headers_mut().insert(laravel::http::header::CONTENT_TYPE, val);
            }
            return resp;
        }

        let client_requested_usage = converted.client_requested_usage;
        let dropped_for_stream = converted.dropped.clone();
        let dropped_for_header = converted.dropped;
        let mut chunks = streamed.chunks();
        let mut relay = SseRelay::new(
            endpoint_shape,
            client_shape,
            requested_model.clone(),
            client_requested_usage,
            dropped_for_stream,
        );

        // Pump upstream frames until the first content delta commits the
        // response or a pre-commit error terminates it (DESIGN.md §9).
        let mut initial_chunks: Vec<Bytes> = Vec::new();
        let mut pre_done_outcome: Option<StreamOutcome> = None;

        loop {
            match chunks.next().await {
                Some(Ok(chunk)) => {
                    let mut failed_pre: Option<PreCommitError> = None;
                    let mut done_outcome: Option<StreamOutcome> = None;
                    for item in relay.feed(&chunk) {
                        match item {
                            RelayItem::Chunk(bytes) => initial_chunks.push(bytes),
                            RelayItem::Done(outcome) => done_outcome = Some(outcome),
                            RelayItem::FailedPreCommit(err) => {
                                failed_pre = Some(err);
                                break;
                            }
                        }
                    }
                    if let Some(err) = failed_pre {
                        return record_pre_commit_error(&key_prefix, &requested_model, &endpoint_name, err, started)
                            .await;
                    }
                    if let Some(outcome) = done_outcome {
                        pre_done_outcome = Some(outcome);
                        break;
                    }
                    if relay.is_committed() || relay.is_finished() {
                        break;
                    }
                }
                Some(Err(error)) => {
                    let msg = error.to_string();
                    for item in relay.fail_transport(&msg) {
                        match item {
                            RelayItem::Chunk(bytes) => initial_chunks.push(bytes),
                            RelayItem::Done(outcome) => pre_done_outcome = Some(outcome),
                            RelayItem::FailedPreCommit(err) => {
                                return record_pre_commit_error(
                                    &key_prefix,
                                    &requested_model,
                                    &endpoint_name,
                                    err,
                                    started,
                                )
                                .await;
                            }
                        }
                    }
                    break;
                }
                None => {
                    for item in relay.finish_eof() {
                        match item {
                            RelayItem::Chunk(bytes) => initial_chunks.push(bytes),
                            RelayItem::Done(outcome) => pre_done_outcome = Some(outcome),
                            RelayItem::FailedPreCommit(err) => {
                                return record_pre_commit_error(
                                    &key_prefix,
                                    &requested_model,
                                    &endpoint_name,
                                    err,
                                    started,
                                )
                                .await;
                            }
                        }
                    }
                    break;
                }
            }
        }

        let body_stream = Streamed::channel(async move |sender| {
            for chunk in initial_chunks {
                if sender.send(chunk).await.is_err() {
                    let usage = relay.usage();
                    let _ = store::record_request(
                        &key_prefix,
                        &requested_model,
                        &endpoint_name,
                        200,
                        "cancelled",
                        i64::try_from(usage.input_tokens).ok(),
                        i64::try_from(usage.output_tokens).ok(),
                        i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
                    )
                    .await;
                    return Ok(());
                }
            }

            if let Some(outcome) = pre_done_outcome {
                let _ = store::record_request(
                    &key_prefix,
                    &requested_model,
                    &endpoint_name,
                    i32::from(outcome.status_code),
                    outcome.outcome,
                    i64::try_from(outcome.usage.input_tokens).ok(),
                    i64::try_from(outcome.usage.output_tokens).ok(),
                    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
                )
                .await;
                return Ok(());
            }

            let final_outcome = loop {
                match chunks.next().await {
                    Some(Ok(chunk)) => {
                        let batch = relay.feed(&chunk);
                        let done = batch.iter().find_map(|item| match item {
                            RelayItem::Done(outcome) => Some(outcome.clone()),
                            _ => None,
                        });
                        if let Some(outcome) = done {
                            // Persist traffic row before flushing final chunk so
                            // callers observing EOF see the recorded row immediately.
                            let _ = store::record_request(
                                &key_prefix,
                                &requested_model,
                                &endpoint_name,
                                i32::from(outcome.status_code),
                                outcome.outcome,
                                i64::try_from(outcome.usage.input_tokens).ok(),
                                i64::try_from(outcome.usage.output_tokens).ok(),
                                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
                            )
                            .await;
                            for item in batch {
                                if let RelayItem::Chunk(bytes) = item {
                                    let _ = sender.send(bytes).await;
                                }
                            }
                            return Ok(());
                        }
                        for item in batch {
                            if let RelayItem::Chunk(bytes) = item
                                && sender.send(bytes).await.is_err()
                            {
                                let usage = relay.usage();
                                let _ = store::record_request(
                                    &key_prefix,
                                    &requested_model,
                                    &endpoint_name,
                                    200,
                                    "cancelled",
                                    i64::try_from(usage.input_tokens).ok(),
                                    i64::try_from(usage.output_tokens).ok(),
                                    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
                                )
                                .await;
                                return Ok(());
                            }
                        }
                        if relay.is_finished() {
                            let usage = relay.usage();
                            break (200_u16, "ok", usage);
                        }
                    }
                    Some(Err(error)) => {
                        let msg = error.to_string();
                        let batch = relay.fail_transport(&msg);
                        let mut recorded = None;
                        for item in &batch {
                            match item {
                                RelayItem::Done(outcome) => {
                                    recorded = Some((outcome.status_code, outcome.outcome, outcome.usage));
                                }
                                RelayItem::FailedPreCommit(_) => {
                                    let usage = relay.usage();
                                    recorded = Some((502, "error", usage));
                                }
                                RelayItem::Chunk(_) => {}
                            }
                        }
                        if let Some((status, outcome, usage)) = recorded {
                            let _ = store::record_request(
                                &key_prefix,
                                &requested_model,
                                &endpoint_name,
                                i32::from(status),
                                outcome,
                                i64::try_from(usage.input_tokens).ok(),
                                i64::try_from(usage.output_tokens).ok(),
                                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
                            )
                            .await;
                        }
                        for item in batch {
                            if let RelayItem::Chunk(bytes) = item {
                                let _ = sender.send(bytes).await;
                            }
                        }
                        return Ok(());
                    }
                    None => {
                        let batch = relay.finish_eof();
                        let mut recorded = None;
                        for item in &batch {
                            match item {
                                RelayItem::Done(outcome) => {
                                    recorded = Some((outcome.status_code, outcome.outcome, outcome.usage));
                                }
                                RelayItem::FailedPreCommit(err) => {
                                    recorded = Some((err.status_code, "error", err.usage));
                                }
                                RelayItem::Chunk(_) => {}
                            }
                        }
                        if let Some((status, outcome, usage)) = recorded {
                            let _ = store::record_request(
                                &key_prefix,
                                &requested_model,
                                &endpoint_name,
                                i32::from(status),
                                outcome,
                                i64::try_from(usage.input_tokens).ok(),
                                i64::try_from(usage.output_tokens).ok(),
                                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
                            )
                            .await;
                        }
                        for item in batch {
                            if let RelayItem::Chunk(bytes) = item {
                                let _ = sender.send(bytes).await;
                            }
                        }
                        return Ok(());
                    }
                }
            };

            let _ = store::record_request(
                &key_prefix,
                &requested_model,
                &endpoint_name,
                i32::from(final_outcome.0),
                final_outcome.1,
                i64::try_from(final_outcome.2.input_tokens).ok(),
                i64::try_from(final_outcome.2.output_tokens).ok(),
                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            )
            .await;
            Ok(())
        })
        .content_type("text/event-stream");

        let mut response = attach_dropped_header(body_stream.into_response(), &dropped_for_header);
        response.headers_mut().insert(
            laravel::http::header::CACHE_CONTROL,
            laravel::http::HeaderValue::from_static("no-cache"),
        );
        return response;
    }

    // Non-streaming path
    let upstream_resp = match pool
        .send_json(
            endpoint_id,
            exit_name.as_deref(),
            &*exit_dialer,
            &upstream_url,
            &upstream_headers,
            converted.body,
        )
        .await
    {
        Ok(resp) => resp,
        Err(error) => {
            let _ = store::record_request(
                &key_prefix,
                &requested_model,
                &endpoint_name,
                502,
                "error",
                None,
                None,
                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            )
            .await;
            return client_error_response(error);
        }
    };

    let status = upstream_resp.status();
    if !upstream_resp.successful() {
        let body = upstream_resp.bytes().clone();
        let upstream_ct = upstream_resp.header("content-type").map(str::to_owned);
        let _ = store::record_request(
            &key_prefix,
            &requested_model,
            &endpoint_name,
            i32::from(status.as_u16()),
            "error",
            None,
            None,
            i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
        )
        .await;

        let mut resp = Response::new(laravel::axum::body::Body::from(body)).with_status(status);
        if let Some(ct) = upstream_ct
            && let Ok(val) = laravel::http::HeaderValue::from_str(&ct)
        {
            resp.headers_mut().insert(laravel::http::header::CONTENT_TYPE, val);
        }
        return resp;
    }

    let converted_resp = match convert_response(endpoint_shape, client_shape, upstream_resp.bytes(), &requested_model) {
        Ok(resp) => resp,
        Err(error) => {
            let _ = store::record_request(
                &key_prefix,
                &requested_model,
                &endpoint_name,
                502,
                "error",
                None,
                None,
                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            )
            .await;
            return json_error(StatusCode::BAD_GATEWAY, "upstream_conversion_error", error.to_string());
        }
    };

    let mut all_dropped = converted.dropped;
    all_dropped.extend(converted_resp.dropped);

    let _ = store::record_request(
        &key_prefix,
        &requested_model,
        &endpoint_name,
        200,
        "ok",
        i64::try_from(converted_resp.usage.input_tokens).ok(),
        i64::try_from(converted_resp.usage.output_tokens).ok(),
        i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
    )
    .await;

    let mut response = Response::new(laravel::axum::body::Body::from(converted_resp.body));
    response.headers_mut().insert(
        laravel::http::header::CONTENT_TYPE,
        laravel::http::HeaderValue::from_static("application/json"),
    );
    attach_dropped_header(response, &all_dropped)
}

async fn record_pre_commit_error(
    key_prefix: &str,
    requested_model: &str,
    endpoint_name: &str,
    err: PreCommitError,
    started: Instant,
) -> Response {
    let _ = store::record_request(
        key_prefix,
        requested_model,
        endpoint_name,
        i32::from(err.status_code),
        "error",
        i64::try_from(err.usage.input_tokens).ok(),
        i64::try_from(err.usage.output_tokens).ok(),
        i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
    )
    .await;

    let status = StatusCode::from_u16(err.status_code).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut resp = Response::new(laravel::axum::body::Body::from(err.body)).with_status(status);
    resp.headers_mut().insert(
        laravel::http::header::CONTENT_TYPE,
        laravel::http::HeaderValue::from_static("application/json"),
    );
    resp
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

mod handlers {
    use super::*;

    async fn is_unlocked_owner(secret_store: &dyn SecretStore, request: &Request) -> bool {
        let session_auth = request.extension::<laravel::session::Session>().is_some()
            && request.authenticated().await.unwrap_or(false);
        secret_store.is_owner_session(session_auth)
    }

    fn query_param(request: &Request, key: &str) -> Option<String> {
        request
            .uri()
            .query()
            .and_then(|q| {
                q.split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v)
            })
            .filter(|v| !v.trim().is_empty())
            .map(str::to_owned)
    }

    pub async fn list_endpoints(secret_store: Inject<dyn SecretStore>, request: Request) -> laravel::Result<Response> {
        let is_owner = is_unlocked_owner(&*secret_store, &request).await;
        let client_namespace = query_param(&request, "client_namespace");

        let endpoints: Vec<EndpointRecord> = store::list_endpoints()
            .await?
            .into_iter()
            .filter(|ep| is_owner || !ep.owner_owned)
            .filter(|ep| {
                client_namespace
                    .as_deref()
                    .is_none_or(|ns| ep.client_namespace.as_deref() == Some(ns))
            })
            .collect();
        Ok(Json(json!({ "data": endpoints })).into_response())
    }

    /// The error a handler answers when the caller is not the unlocked Owner.
    fn owner_only(action: &str) -> Response {
        json_error(
            StatusCode::FORBIDDEN,
            "permission_error",
            format!("only the unlocked Owner may {action} an Owner Endpoint"),
        )
    }

    pub async fn create_endpoint(secret_store: Inject<dyn SecretStore>, request: Request) -> laravel::Result<Response> {
        let Some(bytes) = request.content() else {
            return Ok(json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "request body must be JSON",
            ));
        };
        let payload: CreateEndpointPayload = match serde_json::from_slice(bytes) {
            Ok(payload) => payload,
            Err(error) => {
                return Ok(json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    format!("invalid JSON payload: {error}"),
                ));
            }
        };

        if let Err(error) = validate_endpoint_name(&payload.name) {
            return Ok(naming_error_response(error));
        }

        let Some(shape) = Shape::parse(&payload.shape) else {
            return Ok(json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("invalid shape `{}`: expected `openai` or `anthropic`", payload.shape),
            ));
        };

        let is_owner = is_unlocked_owner(&*secret_store, &request).await;
        if payload.owner_owned == Some(true) && !is_owner {
            return Ok(owner_only("create"));
        }
        let owner_owned = payload.owner_owned.unwrap_or(is_owner);
        let client_namespace = payload.client_namespace;
        if !owner_owned && client_namespace.as_deref().is_none_or(|ns| ns.trim().is_empty()) {
            return Ok(json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "program-registered Endpoints must specify `client_namespace`",
            ));
        }

        let scope = if owner_owned {
            EndpointScope::Owner
        } else {
            EndpointScope::Program
        };

        if let Err(error) = validate_endpoint_url(&payload.base_url, scope).await {
            return Ok(url_policy_error_response(error));
        }

        // Program-registered Endpoints cannot shadow an existing Owner Endpoint or Model (DESIGN.md §9).
        if !owner_owned {
            let existing = store::list_endpoints().await?;
            if existing.iter().any(|ep| ep.owner_owned && ep.name == payload.name) {
                return Ok(json_error(
                    StatusCode::CONFLICT,
                    "conflict_error",
                    format!(
                        "Endpoint name `{}` belongs to the Owner and cannot be shadowed",
                        payload.name
                    ),
                ));
            }
        }

        let credential = match payload.credential.as_deref().filter(|c| !c.is_empty()) {
            Some(plaintext) => match secret_store.seal(plaintext) {
                Ok(sealed) => Some(sealed),
                Err(error) => return Ok(seam_error_response(error)),
            },
            None => None,
        };

        let models: Vec<NewModel> = payload
            .models
            .unwrap_or_default()
            .into_iter()
            .map(|m| {
                let levels = m.levels.unwrap_or_else(|| seed_levels(&payload.name, &m.model_id));
                NewModel {
                    model_id: m.model_id,
                    levels,
                    enabled: m.enabled.unwrap_or(true),
                }
            })
            .collect();

        let created_name = payload.name.clone();
        let created_base_url = payload.base_url.clone();
        let created_exit = payload.exit_name.clone();
        let created_last4 = credential.as_ref().map(|c| c.last4.clone());
        let created_models = models.clone();

        let id = match store::create_endpoint(NewEndpoint {
            name: payload.name,
            base_url: payload.base_url.clone(),
            shape,
            credential,
            owner_owned,
            client_namespace: client_namespace.clone(),
            exit_name: payload.exit_name.clone(),
            enabled: payload.enabled.unwrap_or(true),
            models,
        })
        .await
        {
            Ok(id) => id,
            Err(error) if laravel::db::is_unique_violation(&error) => {
                return Ok(json_error(
                    StatusCode::CONFLICT,
                    "conflict_error",
                    format!("Endpoint `{created_name}` already exists"),
                ));
            }
            Err(error) => return Err(error),
        };

        let response_models: Vec<ModelRecord> = created_models
            .into_iter()
            .enumerate()
            .map(|(idx, m)| ModelRecord {
                id: idx as i64,
                endpoint_id: id,
                model_id: m.model_id,
                levels: m.levels,
                enabled: m.enabled,
            })
            .collect();

        let record = EndpointRecord {
            id,
            name: created_name,
            base_url: created_base_url,
            shape,
            credential_last4: created_last4,
            owner_owned,
            client_namespace,
            exit_name: created_exit,
            enabled: payload.enabled.unwrap_or(true),
            models: response_models,
        };

        let mut response = Json(json!({ "data": record })).into_response();
        *response.status_mut() = StatusCode::CREATED;
        Ok(response)
    }

    pub async fn delete_endpoint(
        secret_store: Inject<dyn SecretStore>,
        Params(name): Params<String>,
        request: Request,
    ) -> laravel::Result<Response> {
        let Some(existing) = store::find_endpoint_by_name(&name).await? else {
            return Ok(json_error(
                StatusCode::NOT_FOUND,
                "not_found_error",
                format!("Endpoint `{name}` does not exist"),
            ));
        };

        if existing.record.owner_owned && !is_unlocked_owner(&*secret_store, &request).await {
            return Ok(owner_only("delete"));
        }

        let deleted = store::delete_endpoint(&name).await?;
        if !deleted {
            return Ok(json_error(
                StatusCode::NOT_FOUND,
                "not_found_error",
                format!("Endpoint `{name}` does not exist"),
            ));
        }
        Ok(Json(json!({ "deleted": name })).into_response())
    }

    pub async fn list_keys() -> laravel::Result<Response> {
        let keys: Vec<LlmKeyRecord> = store::list_keys().await?;
        Ok(Json(json!({ "data": keys })).into_response())
    }

    pub async fn create_key(request: Request) -> laravel::Result<Response> {
        let Some(bytes) = request.content() else {
            return Ok(json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "request body must be JSON",
            ));
        };
        let payload: CreateKeyPayload = match serde_json::from_slice(bytes) {
            Ok(payload) => payload,
            Err(error) => {
                return Ok(json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    format!("invalid JSON payload: {error}"),
                ));
            }
        };

        let name = payload.name.trim().to_owned();
        if name.is_empty() {
            return Ok(json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "LLM Key `name` must not be empty",
            ));
        }

        let expires_at = match payload.expires_at.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(raw) => match raw.parse::<Timestamp>() {
                Ok(ts) => Some(ts),
                Err(_) => {
                    return Ok(json_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request_error",
                        format!("invalid `expires_at` timestamp `{raw}`: expected RFC 3339"),
                    ));
                }
            },
            None => None,
        };

        let generated = generate_key();
        let plaintext = generated.plaintext.clone();
        let record = store::create_key(NewLlmKey {
            name,
            generated,
            allowed_models: payload.allowed_models,
            expires_at,
        })
        .await?;

        let mut response = Json(json!({
            "data": record,
            "key": plaintext,
        }))
        .into_response();
        *response.status_mut() = StatusCode::CREATED;
        Ok(response)
    }

    pub async fn disable_key(Params(id): Params<i64>) -> laravel::Result<Response> {
        let updated = store::set_key_disabled(id, true).await?;
        if !updated {
            return Ok(json_error(
                StatusCode::NOT_FOUND,
                "not_found_error",
                format!("LLM Key `{id}` does not exist"),
            ));
        }
        Ok(Json(json!({ "id": id, "disabled": true })).into_response())
    }

    pub async fn enable_key(Params(id): Params<i64>) -> laravel::Result<Response> {
        let updated = store::set_key_disabled(id, false).await?;
        if !updated {
            return Ok(json_error(
                StatusCode::NOT_FOUND,
                "not_found_error",
                format!("LLM Key `{id}` does not exist"),
            ));
        }
        Ok(Json(json!({ "id": id, "disabled": false })).into_response())
    }

    pub async fn delete_key(Params(id): Params<i64>) -> laravel::Result<Response> {
        let deleted = store::delete_key(id).await?;
        if !deleted {
            return Ok(json_error(
                StatusCode::NOT_FOUND,
                "not_found_error",
                format!("LLM Key `{id}` does not exist"),
            ));
        }
        Ok(Json(json!({ "deleted": id })).into_response())
    }

    pub async fn list_requests(request: Request) -> laravel::Result<Response> {
        let limit = query_param(&request, "limit")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(100);

        let rows: Vec<TrafficRecord> = store::list_requests(limit).await?;
        Ok(Json(json!({ "data": rows })).into_response())
    }

    pub async fn v1_models(request: Request) -> laravel::Result<Response> {
        let key = match authenticate_v1_request(&request).await {
            Ok(key) => key,
            Err(resp) => return Ok(resp),
        };

        let endpoints = store::list_endpoints().await?;
        let mut visible: Vec<(String, i64, Vec<String>)> = Vec::new();
        for ep in endpoints {
            if !ep.enabled {
                continue;
            }
            for model in ep.models {
                if !model.enabled {
                    continue;
                }
                let bare = resolved_bare_model(&ep.name, &model.model_id);
                if is_model_allowed(key.allowed_models.as_deref(), &bare) {
                    visible.push((bare, model.id, model.levels));
                }
            }
        }

        let is_anthropic = request.header("anthropic-version").is_some();
        if is_anthropic {
            let data: Vec<Value> = visible
                .into_iter()
                .map(|(id, _, _)| {
                    json!({
                        "type": "model",
                        "id": id,
                        "display_name": id,
                        "created_at": "2026-01-01T00:00:00Z",
                    })
                })
                .collect();
            return Ok(Json(json!({
                "data": data,
                "has_more": false,
                "first_id": data.first().and_then(|v| v.get("id")).cloned(),
                "last_id": data.last().and_then(|v| v.get("id")).cloned(),
            }))
            .into_response());
        }

        let data: Vec<Value> = visible
            .into_iter()
            .map(|(id, _, _)| {
                json!({
                    "id": id,
                    "object": "model",
                    "created": 0,
                    "owned_by": "qgateway",
                })
            })
            .collect();
        Ok(Json(json!({ "object": "list", "data": data })).into_response())
    }

    pub async fn v1_chat_completions(
        pool: Inject<ClientPool>,
        secret_store: Inject<dyn SecretStore>,
        exit_dialer: Inject<dyn ExitDialer>,
        request: Request,
    ) -> Response {
        handle_model_call(request, Shape::Openai, pool, secret_store, exit_dialer).await
    }

    pub async fn v1_messages(
        pool: Inject<ClientPool>,
        secret_store: Inject<dyn SecretStore>,
        exit_dialer: Inject<dyn ExitDialer>,
        request: Request,
    ) -> Response {
        handle_model_call(request, Shape::Anthropic, pool, secret_store, exit_dialer).await
    }
}
