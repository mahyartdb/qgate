//! The OpenAI Responses shape on `/v1/responses`.
//!
//! No Endpoint speaks Responses: every Endpoint speaks OpenAI chat completions
//! or Anthropic messages. So a Responses request is translated into an OpenAI
//! chat request and handed to the routing, failover and relay path the other
//! two shapes use, and the answer is translated back, as JSON or as the
//! Responses event stream.
//!
//! `previous_response_id` is refused: continuing a response needs its input
//! items stored, and Qgateway stores no prompt (PRODUCT.md). A Program that
//! needs a conversation sends the whole input each time.

use std::collections::{BTreeMap, btree_map};

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use laravel::axum::body::Body;
use laravel::http::{HeaderValue, Response, StatusCode, header};
use serde_json::{Map, Value, json};

use crate::convert::{DROPPED_HEADER, format_dropped};
use crate::sse::SseParser;

/// What a client is told when it asks to continue an earlier response.
pub const PREVIOUS_RESPONSE_UNSUPPORTED: &str =
    "previous_response_id is not supported: Qgateway does not store input items; send the full input each time.";

/// The fields of a Responses request that have no chat equivalent. They are
/// accepted and not forwarded, and reported in `x-qgateway-dropped`.
const FIELDS_WITHOUT_CHAT_EQUIVALENT: &[&str] = &[
    "background",
    "background_options",
    "context_management",
    "conversation",
    "include",
    "max_tool_calls",
    "parallel_tool_calls",
    "prompt_cache_key",
    "prompt_cache_options",
    "prompt_cache_retention",
    "safety_identifier",
    "service_tier",
    "store",
    "truncation",
    "user",
];

/// The fields of a Responses request this module translates itself.
const TRANSLATED_FIELDS: &[&str] = &[
    "model",
    "input",
    "instructions",
    "max_output_tokens",
    "temperature",
    "top_p",
    "text",
    "reasoning",
    "tools",
    "tool_choice",
    "stream",
    "previous_response_id",
];

/// Translate a Responses request body into an OpenAI chat completions body.
/// Returns the request's fields that are not forwarded, for the
/// `x-qgateway-dropped` header.
pub fn to_chat_request(raw_body: &[u8]) -> Result<(Vec<u8>, Vec<String>), Response> {
    let root: Value = match serde_json::from_slice(raw_body) {
        Ok(value) => value,
        Err(error) => return Err(bad_request(format!("invalid JSON body: {error}"))),
    };
    let Some(obj) = root.as_object() else {
        return Err(bad_request("request body must be a JSON object"));
    };

    if present(obj.get("previous_response_id")) {
        return Err(bad_request(PREVIOUS_RESPONSE_UNSUPPORTED));
    }

    let Some(model) = obj.get("model").and_then(Value::as_str) else {
        return Err(bad_request("missing required string field `model`"));
    };

    let mut chat = Map::new();
    chat.insert("model".to_owned(), json!(model));

    let mut messages: Vec<Value> = Vec::new();

    if let Some(instructions) = obj.get("instructions").filter(|value| present(Some(value))) {
        let Value::String(text) = instructions else {
            return Err(bad_request("instructions: `instructions` must be a string"));
        };
        messages.push(json!({ "role": "system", "content": text }));
    }

    match obj.get("input") {
        Some(Value::String(text)) => messages.push(json!({ "role": "user", "content": text })),
        Some(Value::Array(items)) => {
            for item in items {
                messages.push(input_item_to_chat_message(item)?);
            }
        }
        _ => {
            return Err(bad_request(
                "input: `input` must be a string or an array of input items",
            ));
        }
    }
    if messages.is_empty() {
        return Err(bad_request(
            "input: `input` must hold at least one message when `instructions` is absent",
        ));
    }
    chat.insert("messages".to_owned(), Value::Array(messages));

    if let Some(value) = obj.get("max_output_tokens").filter(|value| present(Some(value))) {
        let Some(tokens) = value.as_u64().filter(|tokens| *tokens > 0) else {
            return Err(bad_request(
                "max_output_tokens: `max_output_tokens` must be a positive integer",
            ));
        };
        chat.insert("max_tokens".to_owned(), json!(tokens));
    }
    copy_number(obj, &mut chat, "temperature")?;
    copy_number(obj, &mut chat, "top_p")?;

    if let Some(format) = obj
        .get("text")
        .and_then(Value::as_object)
        .and_then(|text| text.get("format"))
        .filter(|format| present(Some(format)))
    {
        chat.insert("response_format".to_owned(), format.clone());
    }
    if let Some(effort) = obj
        .get("reasoning")
        .and_then(Value::as_object)
        .and_then(|reasoning| reasoning.get("effort"))
        .and_then(Value::as_str)
    {
        chat.insert("reasoning_effort".to_owned(), json!(effort));
    }

    if let Some(tools) = obj.get("tools").filter(|value| present(Some(value))) {
        chat.insert("tools".to_owned(), Value::Array(chat_tools(tools)?));
    }
    if let Some(choice) = obj.get("tool_choice").filter(|value| present(Some(value))) {
        chat.insert("tool_choice".to_owned(), chat_tool_choice(choice)?);
    }
    if obj.get("stream").and_then(Value::as_bool) == Some(true) {
        chat.insert("stream".to_owned(), json!(true));
        // Qgateway, not the client, wants the usage chunk: the Responses
        // stream carries usage in `response.completed`, so the chunk is
        // consumed here and never forwarded as a chat frame.
        chat.insert("stream_options".to_owned(), json!({ "include_usage": true }));
    }

    // A field nobody translates is refused, never dropped: the client asked
    // for something on purpose and must learn it was not used.
    let mut dropped = Vec::new();
    for (key, value) in obj {
        if present(Some(value)) && !TRANSLATED_FIELDS.contains(&key.as_str()) {
            if FIELDS_WITHOUT_CHAT_EQUIVALENT.contains(&key.as_str()) {
                dropped.push(key.clone());
            } else {
                return Err(bad_request(format!(
                    "{key}: `{key}` has no OpenAI chat equivalent and is not supported"
                )));
            }
        }
    }
    // Inside `reasoning` and `text`, only `effort` and `format` are translated;
    // the rest is reported under its own name.
    for (parent, translated) in [("reasoning", "effort"), ("text", "format")] {
        if let Some(nested) = obj.get(parent).and_then(Value::as_object) {
            dropped.extend(
                nested
                    .iter()
                    .filter(|(key, value)| key.as_str() != translated && present(Some(value)))
                    .map(|(key, _)| format!("{parent}.{key}")),
            );
        }
    }

    let body = serde_json::to_vec(&Value::Object(chat)).unwrap_or_default();
    Ok((body, dropped))
}

fn present(value: Option<&Value>) -> bool {
    value.is_some_and(|value| !value.is_null())
}

fn copy_number(from: &Map<String, Value>, to: &mut Map<String, Value>, field: &str) -> Result<(), Response> {
    match from.get(field).filter(|value| present(Some(value))) {
        None => Ok(()),
        Some(value) if value.is_number() => {
            to.insert(field.to_owned(), value.clone());
            Ok(())
        }
        Some(_) => Err(bad_request(format!("{field}: `{field}` must be a number"))),
    }
}

/// Responses tools are flat (`{ "type": "function", "name", "parameters" }`);
/// chat nests them under `function`. Only `function` tools have a chat
/// equivalent: the rest are tools OpenAI's own API runs, no Endpoint.
fn chat_tools(tools: &Value) -> Result<Vec<Value>, Response> {
    let Some(tools) = tools.as_array() else {
        return Err(bad_request("tools: `tools` must be an array"));
    };
    let mut out = Vec::with_capacity(tools.len());
    for tool in tools {
        let kind = tool.get("type").and_then(Value::as_str).unwrap_or_default();
        if kind != "function" {
            return Err(bad_request(format!(
                "tools: tool type `{kind}` has no OpenAI chat equivalent and is not supported"
            )));
        }
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            return Err(bad_request("tools: a function tool must carry a `name`"));
        };
        let mut function = Map::new();
        function.insert("name".to_owned(), json!(name));
        if let Some(description) = tool.get("description").filter(|value| present(Some(value))) {
            function.insert("description".to_owned(), description.clone());
        }
        function.insert(
            "parameters".to_owned(),
            tool.get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object" })),
        );
        out.push(json!({ "type": "function", "function": Value::Object(function) }));
    }
    Ok(out)
}

/// Responses `tool_choice` is `"auto" | "none" | "required"` or a named
/// `{ "type": "function", "name" }`: the chat form, narrowed to a function.
fn chat_tool_choice(choice: &Value) -> Result<Value, Response> {
    match choice {
        Value::String(word) if matches!(word.as_str(), "auto" | "none" | "required") => Ok(json!(word)),
        Value::Object(obj) if obj.get("type").and_then(Value::as_str) == Some("function") => {
            match obj.get("name").and_then(Value::as_str) {
                Some(name) => Ok(json!({ "type": "function", "function": { "name": name } })),
                None => Err(bad_request("tool_choice: a `function` tool_choice must carry a `name`")),
            }
        }
        _ => Err(bad_request(
            "tool_choice: `tool_choice` must be `auto`, `none`, `required` or a named `function`",
        )),
    }
}

/// One Responses input item as one chat message. A message item keeps its
/// role (`developer` is chat's word for it too); its text parts are joined,
/// and an inline image becomes chat's `image_url` part, so the Endpoint's
/// own shape decides what to do with the URL.
fn input_item_to_chat_message(item: &Value) -> Result<Value, Response> {
    let Some(item) = item.as_object() else {
        return Err(bad_request(
            "input: `input` must be a string or an array of input items",
        ));
    };
    match item.get("type").and_then(Value::as_str) {
        None | Some("message") => {}
        Some(other) => {
            return Err(bad_request(format!(
                "input: input item type `{other}` is not supported; send the item's content as a message"
            )));
        }
    }

    let role = match item.get("role").and_then(Value::as_str) {
        Some(role) if matches!(role, "user" | "assistant" | "system" | "developer") => role,
        _ => return Err(bad_request("input: a message item must carry a `role`")),
    };
    let Some(content) = item.get("content").filter(|value| present(Some(value))) else {
        return Err(bad_request("input: a message item must carry a `content`"));
    };
    let content = match content {
        Value::String(text) => Value::String(text.clone()),
        Value::Array(parts) => {
            let mut out: Vec<Value> = Vec::with_capacity(parts.len());
            let mut has_image = false;
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str);
                match kind {
                    Some("input_text" | "output_text") => out.push(json!({
                        "type": "text",
                        "text": part.get("text").and_then(Value::as_str).unwrap_or_default(),
                    })),
                    Some("input_image") => {
                        let Some(url) = part.get("image_url").and_then(Value::as_str) else {
                            return Err(bad_request(
                                "input: `input_image` must carry an `image_url`; Qgateway stores no files, so `file_id` is not supported",
                            ));
                        };
                        has_image = true;
                        out.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                    }
                    Some(other) => {
                        return Err(bad_request(format!(
                            "input: content part type `{other}` is not supported"
                        )));
                    }
                    None => return Err(bad_request("input: each content part must carry a `type`")),
                }
            }
            if has_image {
                Value::Array(out)
            } else {
                let text: String = out
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect();
                Value::String(text)
            }
        }
        _ => {
            return Err(bad_request(
                "input: message `content` must be a string or an array of content parts",
            ));
        }
    };

    Ok(json!({ "role": role, "content": content }))
}

fn bad_request(message: impl Into<String>) -> Response {
    json_error(StatusCode::BAD_REQUEST, "invalid_request_error", message)
}

fn bad_gateway(message: impl Into<String>) -> Response {
    json_error(StatusCode::BAD_GATEWAY, "upstream_conversion_error", message)
}

fn json_error(status: StatusCode, error_type: &str, message: impl Into<String>) -> Response {
    let body = json!({
        "error": { "type": error_type, "message": message.into() }
    });
    let mut response = Response::new(Body::from(body.to_string())).with_status(status);
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// A random id with OpenAI's prefix for the kind of object, as the API issues
/// them (`resp_...`, `msg_...`): 24 bytes of OS randomness in hex.
fn random_id(prefix: &str) -> String {
    let mut bytes = [0_u8; 24];
    getrandom::fill(&mut bytes).expect("operating system randomness source is available");
    format!("{prefix}{}", hex::encode(bytes))
}

/// The `usage` object of a Responses answer, in the API's own shape.
fn responses_usage(input_tokens: u64, output_tokens: u64) -> Value {
    json!({
        "input_tokens": input_tokens,
        "input_tokens_details": { "cached_tokens": 0, "cache_write_tokens": 0 },
        "output_tokens": output_tokens,
        "output_tokens_details": { "reasoning_tokens": 0 },
        "total_tokens": input_tokens.saturating_add(output_tokens),
    })
}

/// The `usage` a chat answer reports, in the Responses shape. The relay has
/// already normalised `prompt_tokens` to include cache reads and writes when
/// the Endpoint was Anthropic.
fn usage_of(chat: &Value) -> Value {
    let prompt = chat
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let completion = chat
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    responses_usage(prompt, completion)
}

/// One output text part, as the API returns it.
fn output_text(text: &str) -> Value {
    json!({ "type": "output_text", "text": text, "annotations": [], "logprobs": [] })
}

/// The `response` object the API answers with. A `length` finish is
/// `incomplete`, as the API reports an answer cut off by `max_output_tokens`.
fn response_object(
    id: &str,
    requested_model: &str,
    created_at: i64,
    output: Vec<Value>,
    usage: Value,
    finish_reason: Option<&str>,
) -> Value {
    let in_progress = usage.is_null();
    let (status, incomplete_details) = match finish_reason {
        Some("length") => ("incomplete", json!({ "reason": "max_output_tokens" })),
        _ if in_progress => ("in_progress", Value::Null),
        _ => ("completed", Value::Null),
    };
    json!({
        "id": id,
        "object": "response",
        "created_at": created_at,
        "status": status,
        "error": null,
        "incomplete_details": incomplete_details,
        "instructions": null,
        "max_output_tokens": null,
        "model": requested_model,
        "output": output,
        "parallel_tool_calls": true,
        "previous_response_id": null,
        "store": false,
        "temperature": 1.0,
        "tool_choice": "auto",
        "tools": [],
        "top_p": 1.0,
        "truncation": "disabled",
        "usage": usage,
        "user": null,
        "metadata": {},
    })
}

/// The `output` items of a chat completion: its tool calls become
/// `function_call` items in order, then one assistant message carrying the
/// text. The message is always present, even with neither.
fn output_items(chat: &Value) -> Result<Vec<Value>, String> {
    let Some(choice) = chat
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Err("the Endpoint's answer carries no choice".to_owned());
    };
    let message = choice.get("message");

    let mut output: Vec<Value> = Vec::new();
    if let Some(tool_calls) = message.and_then(|m| m.get("tool_calls")).and_then(Value::as_array) {
        for call in tool_calls {
            let call_id = call.get("id").and_then(Value::as_str).unwrap_or("call_0");
            output.push(json!({
                "type": "function_call",
                "id": format!("fc_{call_id}"),
                "call_id": call_id,
                "name": call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default(),
                "arguments": call.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}"),
                "status": "completed",
            }));
        }
    }

    let text = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let refusal = message
        .and_then(|m| m.get("refusal"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut content = Vec::new();
    if !refusal.is_empty() {
        content.push(json!({ "type": "refusal", "refusal": refusal }));
    }
    if !text.is_empty() || refusal.is_empty() {
        content.push(output_text(text));
    }
    output.push(json!({
        "id": random_id("msg_"),
        "type": "message",
        "status": "completed",
        "role": "assistant",
        "content": content,
    }));
    Ok(output)
}

/// Translate the answer of the chat-shaped call back into the Responses shape.
/// `requested_model` is the name the client asked for; the answer echoes it.
/// `dropped` names the request's fields this shape did not forward; they join
/// the relay's own list on `x-qgateway-dropped`.
pub async fn from_chat_response(response: Response, requested_model: &str, dropped: Vec<String>) -> Response {
    // An error, or any answer but a 200, is already the client's to read as
    // is: what was not forwarded only describes an answer that was given.
    if response.status() != StatusCode::OK {
        return response;
    }
    let response = add_dropped(response, dropped);

    let is_event_stream = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));

    if is_event_stream {
        return from_chat_stream(response, requested_model).await;
    }

    let http_response = response.into_http();
    let (mut parts, body) = http_response.into_parts();
    let bytes = collect(body).await;

    let completed = serde_json::from_slice::<Value>(&bytes)
        .map_err(|error| format!("the Endpoint's answer is not a JSON object: {error}"))
        .and_then(|chat| {
            let finish_reason = chat
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Ok(response_object(
                &random_id("resp_"),
                requested_model,
                laravel::now().timestamp().as_second(),
                output_items(&chat)?,
                usage_of(&chat),
                finish_reason.as_deref(),
            ))
        });
    let completed = match completed {
        Ok(completed) => completed,
        Err(message) => return bad_gateway(message),
    };
    parts.headers.remove(header::CONTENT_LENGTH);

    let mut response = Response::from_http(laravel::axum::http::Response::from_parts(
        parts,
        Body::from(completed.to_string()),
    ));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// Join `dropped` to whatever `x-qgateway-dropped` the relay already set.
fn add_dropped(mut response: Response, dropped: Vec<String>) -> Response {
    if dropped.is_empty() {
        return response;
    }
    let mut all = dropped;
    all.extend(
        response
            .headers()
            .get(DROPPED_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|field| !field.is_empty())
            .map(str::to_owned),
    );
    match format_dropped(&all).and_then(|dropped| HeaderValue::from_str(&dropped).ok()) {
        Some(value) => {
            response.headers_mut().insert(DROPPED_HEADER, value);
        }
        None => {
            response.headers_mut().remove(DROPPED_HEADER);
        }
    }
    response
}

async fn collect(body: Body) -> Bytes {
    let mut stream = body.into_data_stream();
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => out.extend_from_slice(&chunk),
            Err(_) => break,
        }
    }
    Bytes::from(out)
}

/// Translate the chat SSE stream into the Responses event stream as it is
/// relayed. The commit rule, the usage normalisation and the post-commit
/// error frame stay the relay's own (DESIGN.md §9); only the event names and
/// payloads change here.
async fn from_chat_stream(response: Response, requested_model: &str) -> Response {
    let http_response = response.into_http();
    let (mut parts, body) = http_response.into_parts();
    // A translated stream has no known length; a stale one would cut it short.
    parts.headers.remove(header::CONTENT_LENGTH);

    let translating = TranslatingStream {
        body: body.into_data_stream(),
        mapper: ChatStreamToResponses::new(requested_model, laravel::now().timestamp().as_second()),
    };
    let events = stream::unfold(translating, |mut state| async move {
        loop {
            if state.mapper.is_finished() {
                return None;
            }
            match state.body.next().await {
                Some(Ok(chunk)) => {
                    let out = state.mapper.feed(&chunk);
                    if !out.is_empty() {
                        return Some((Ok::<_, std::convert::Infallible>(Bytes::from(out)), state));
                    }
                }
                // The relay has already written its error event for a dropped
                // upstream; there is nothing further to translate.
                Some(Err(_)) | None => {
                    let tail = state.mapper.finish();
                    return (!tail.is_empty()).then(|| (Ok(Bytes::from(tail)), state));
                }
            }
        }
    });

    let mut response = Response::from_http(laravel::axum::http::Response::from_parts(
        parts,
        Body::from_stream(events),
    ));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response
}

/// The chat body being read and the mapper turning it into Responses events,
/// moved together as the state of the translated stream.
struct TranslatingStream {
    body: laravel::axum::body::BodyDataStream,
    mapper: ChatStreamToResponses,
}

/// One pass of chat SSE chunks into Responses events, holding the state the
/// events refer to: the ids, the output items, the usage and the sequence.
#[derive(Debug)]
pub struct ChatStreamToResponses {
    requested_model: String,
    created_at: i64,
    response_id: String,
    sequence: u64,
    parser: SseParser,
    /// The function calls so far, keyed by chat's `tool_calls[].index`.
    tool_calls: BTreeMap<usize, ToolCall>,
    message: Message,
    finish_reason: Option<String>,
    usage: Value,
    /// Whether `response.created` and the opening events have been sent.
    opened: bool,
    /// Set once `response.completed` or the `error` event has been sent.
    finished: bool,
}

/// One function call being streamed.
#[derive(Debug)]
struct ToolCall {
    item_id: String,
    call_id: String,
    name: String,
    arguments: String,
}

/// The one assistant message, opened on the first text delta.
#[derive(Debug)]
struct Message {
    id: String,
    opened: bool,
    text: String,
}

impl ChatStreamToResponses {
    pub fn new(requested_model: &str, created_at: i64) -> Self {
        Self {
            requested_model: requested_model.to_owned(),
            created_at,
            response_id: random_id("resp_"),
            sequence: 0,
            parser: SseParser::default(),
            tool_calls: BTreeMap::new(),
            message: Message {
                id: random_id("msg_"),
                opened: false,
                text: String::new(),
            },
            finish_reason: None,
            usage: responses_usage(0, 0),
            opened: false,
            finished: false,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Feed one chunk of chat SSE; return the Responses events it produced.
    /// One chunk may produce nothing, or several events.
    pub fn feed(&mut self, chunk: &[u8]) -> String {
        if self.finished {
            return String::new();
        }
        self.parser
            .feed(chunk)
            .into_iter()
            .map(|event| self.translate(event.data.trim()))
            .collect()
    }

    /// The chat stream ended without `[DONE]`: close what was opened, with
    /// what arrived. Nothing opened means nothing arrived, so nothing closes.
    pub fn finish(&mut self) -> String {
        self.finished = true;
        if self.message.opened || !self.tool_calls.is_empty() {
            self.completed()
        } else {
            String::new()
        }
    }

    /// `output_index` of the message: after every function call.
    fn message_index(&self) -> usize {
        self.tool_calls.len()
    }

    fn translate(&mut self, data: &str) -> String {
        let parsed: Value = match serde_json::from_str(data) {
            // Keepalive and unparseable lines carry nothing to translate.
            Ok(value) => value,
            Err(_) => return String::new(),
        };

        // The relay's post-commit error frame, in chat shape: the Responses
        // stream ends with its own `error` event, and nothing after it.
        if let Some(error) = parsed.get("error").filter(|error| !error.is_null()) {
            self.finished = true;
            return self.emit(json!({
                "type": "error",
                "code": error.get("type").and_then(Value::as_str).unwrap_or("upstream_error"),
                "message": error.get("message").and_then(Value::as_str).unwrap_or("upstream stream error"),
                "param": null,
            }));
        }

        if data == "[DONE]" {
            return self.completed();
        }

        // The trailing usage-only chunk, let through because Qgateway itself
        // asked the Endpoint for `include_usage`.
        let prompt = parsed.pointer("/usage/prompt_tokens").and_then(Value::as_u64);
        let completion = parsed.pointer("/usage/completion_tokens").and_then(Value::as_u64);
        if let Some(prompt) = prompt {
            self.usage = responses_usage(prompt, completion.unwrap_or(0));
        }
        if let Some(reason) = parsed.pointer("/choices/0/finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_owned());
        }

        let mut out = String::new();
        if let Some(calls) = parsed.pointer("/choices/0/delta/tool_calls").and_then(Value::as_array) {
            for call in calls {
                out.push_str(&self.tool_call_delta(call));
            }
        }
        if let Some(text) = parsed.pointer("/choices/0/delta/content").and_then(Value::as_str)
            && !text.is_empty()
        {
            out.push_str(&self.text_delta(text));
        }
        out
    }

    fn tool_call_delta(&mut self, call: &Value) -> String {
        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let delta = call
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .filter(|delta| !delta.is_empty())
            .map(str::to_owned);

        let mut out = String::new();
        if let btree_map::Entry::Vacant(entry) = self.tool_calls.entry(index) {
            let call_id = call.get("id").and_then(Value::as_str).unwrap_or("call_0").to_owned();
            entry.insert(ToolCall {
                item_id: format!("fc_{call_id}"),
                call_id,
                name: call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                arguments: String::new(),
            });
            let item = self.tool_call_item(index, "in_progress");
            out.push_str(&self.open_then(json!({
                "type": "response.output_item.added",
                "output_index": index,
                "item": item,
            })));
        }
        // The frame that opens a call may already carry its first arguments.
        let Some(delta) = delta else {
            return out;
        };
        let call = self.tool_calls.get_mut(&index).expect("inserted above");
        call.arguments.push_str(&delta);
        let item_id = call.item_id.clone();
        out.push_str(&self.emit(json!({
            "type": "response.function_call_arguments.delta",
            "item_id": item_id,
            "output_index": index,
            "delta": delta,
        })));
        out
    }

    fn text_delta(&mut self, text: &str) -> String {
        let mut out = String::new();
        if !self.message.opened {
            self.message.opened = true;
            out.push_str(&self.open_then(json!({
                "type": "response.output_item.added",
                "output_index": self.message_index(),
                "item": self.message_item("in_progress"),
            })));
            out.push_str(&self.emit(json!({
                "type": "response.content_part.added",
                "item_id": self.message.id,
                "output_index": self.message_index(),
                "content_index": 0,
                "part": output_text(""),
            })));
        }
        self.message.text.push_str(text);
        out.push_str(&self.emit(json!({
            "type": "response.output_text.delta",
            "item_id": self.message.id,
            "output_index": self.message_index(),
            "content_index": 0,
            "delta": text,
            "logprobs": [],
        })));
        out
    }

    /// The response's opening events, sent once, then `item_event`: the first
    /// event that adds an output item.
    fn open_then(&mut self, item_event: Value) -> String {
        let mut out = String::new();
        if !self.opened {
            self.opened = true;
            let in_progress = self.response_object("in_progress", Vec::new());
            out.push_str(&self.emit(json!({ "type": "response.created", "response": in_progress.clone() })));
            out.push_str(&self.emit(json!({ "type": "response.in_progress", "response": in_progress })));
        }
        out.push_str(&self.emit(item_event));
        out
    }

    /// The closing events of a finished answer, as the API sends them.
    fn completed(&mut self) -> String {
        self.finished = true;
        let status = if self.finish_reason.as_deref() == Some("length") {
            "incomplete"
        } else {
            "completed"
        };
        let mut out = String::new();
        let calls: Vec<(usize, String, String)> = self
            .tool_calls
            .iter()
            .map(|(&index, call)| (index, call.item_id.clone(), call.arguments.clone()))
            .collect();
        for (index, item_id, arguments) in calls {
            out.push_str(&self.emit(json!({
                "type": "response.function_call_arguments.done",
                "item_id": item_id,
                "output_index": index,
                "arguments": arguments,
            })));
            out.push_str(&self.emit(json!({
                "type": "response.output_item.done",
                "output_index": index,
                "item": self.tool_call_item(index, status),
            })));
        }
        if self.message.opened {
            out.push_str(&self.emit(json!({
                "type": "response.output_text.done",
                "item_id": self.message.id,
                "output_index": self.message_index(),
                "content_index": 0,
                "text": self.message.text,
                "logprobs": [],
            })));
            out.push_str(&self.emit(json!({
                "type": "response.content_part.done",
                "item_id": self.message.id,
                "output_index": self.message_index(),
                "content_index": 0,
                "part": output_text(&self.message.text),
            })));
            out.push_str(&self.emit(json!({
                "type": "response.output_item.done",
                "output_index": self.message_index(),
                "item": self.message_item(status),
            })));
        }
        let output = self.output_items(status);
        out.push_str(&self.emit(json!({
            "type": "response.completed",
            "response": self.response_object(status, output),
        })));
        out
    }

    /// Every output item, in output order.
    fn output_items(&self, status: &str) -> Vec<Value> {
        let mut output: Vec<Value> = (0..self.tool_calls.len())
            .map(|index| self.tool_call_item(index, status))
            .collect();
        if self.message.opened {
            output.push(self.message_item(status));
        }
        output
    }

    fn tool_call_item(&self, index: usize, status: &str) -> Value {
        let call = &self.tool_calls[&index];
        json!({
            "type": "function_call",
            "id": call.item_id,
            "call_id": call.call_id,
            "name": call.name,
            "arguments": if status == "in_progress" { "" } else { call.arguments.as_str() },
            "status": status,
        })
    }

    fn message_item(&self, status: &str) -> Value {
        let content = if status == "in_progress" {
            json!([])
        } else {
            json!([output_text(&self.message.text)])
        };
        json!({
            "id": self.message.id,
            "type": "message",
            "status": status,
            "role": "assistant",
            "content": content,
        })
    }

    fn response_object(&self, status: &str, output: Vec<Value>) -> Value {
        let in_progress = status == "in_progress";
        response_object(
            &self.response_id,
            &self.requested_model,
            self.created_at,
            output,
            if in_progress { Value::Null } else { self.usage.clone() },
            if in_progress {
                None
            } else {
                self.finish_reason.as_deref()
            },
        )
    }

    /// One event as it goes on the wire, with the next sequence number.
    fn emit(&mut self, mut event: Value) -> String {
        let name = event["type"].as_str().unwrap_or_default().to_owned();
        if let Some(map) = event.as_object_mut() {
            map.insert("sequence_number".to_owned(), json!(self.sequence));
        }
        self.sequence += 1;
        format!("event: {name}\ndata: {event}\n\n")
    }
}
