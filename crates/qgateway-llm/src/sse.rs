//! SSE parser, streaming commit state machine, cross-shape stream translation,
//! mid-stream error detection, and usage normalization (DESIGN.md §9).

use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{Value, json};

use crate::convert::{Shape, Usage, format_dropped};

/// One parsed Server-Sent Event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental SSE parser handling multi-line `data:`, `event:`, comments,
/// `\r\n`/`\n`/`\r` endings, and arbitrary chunk splits across UTF-8/line
/// boundaries.
#[derive(Debug, Default)]
pub struct SseParser {
    line_buf: Vec<u8>,
    after_cr: bool,
    event_name: Option<String>,
    data_lines: Vec<String>,
}

impl SseParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        let mut events = Vec::new();
        for &byte in chunk {
            match byte {
                b'\n' if self.after_cr => {
                    self.after_cr = false;
                }
                b'\n' | b'\r' => {
                    self.after_cr = byte == b'\r';
                    let line = std::mem::take(&mut self.line_buf);
                    if let Some(event) = self.process_line(&line) {
                        events.push(event);
                    }
                }
                _ => {
                    self.after_cr = false;
                    self.line_buf.push(byte);
                }
            }
        }
        events
    }

    pub fn finish(&mut self) -> Option<SseEvent> {
        if !self.line_buf.is_empty() {
            let line = std::mem::take(&mut self.line_buf);
            let _ = self.process_line(&line);
        }
        self.dispatch()
    }

    fn process_line(&mut self, line: &[u8]) -> Option<SseEvent> {
        if line.is_empty() {
            return self.dispatch();
        }
        // Comment / keepalive line starting with `:`
        if line.starts_with(b":") {
            return None;
        }

        let text = String::from_utf8_lossy(line);
        let (field, value) = match text.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (text.as_ref(), ""),
        };

        match field {
            "event" => self.event_name = Some(value.to_owned()),
            "data" => self.data_lines.push(value.to_owned()),
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        let event = self.event_name.take();
        if self.data_lines.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut self.data_lines).join("\n");
        Some(SseEvent { event, data })
    }
}

/// Terminal outcome of a streaming relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOutcome {
    pub status_code: u16,
    pub outcome: &'static str,
    pub committed: bool,
    pub usage: Usage,
}

/// Error returned before the stream commits to the Endpoint (passed through as
/// an HTTP error status rather than an SSE body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreCommitError {
    pub status_code: u16,
    pub body: Bytes,
    pub usage: Usage,
}

/// Events produced by [`SseRelay`] for the downstream HTTP response body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayItem {
    Chunk(Bytes),
    Done(StreamOutcome),
    FailedPreCommit(PreCommitError),
}

#[derive(Debug, Clone)]
struct OpenAiToolCallState {
    anthropic_index: usize,
}

/// Stateful SSE relay implementing:
/// - Commit rule: commits on first content delta (non-empty text, tool call, or
///   thinking delta — NOT on role-only / empty / `message_start` chunks).
/// - Pre-commit upstream error frame (`{"error":...}` or `event: error`) ->
///   returned as [`RelayItem::FailedPreCommit`] so HTTP status reflects the error.
/// - Post-commit upstream error frame or connection drop -> emits client
///   Shape's SSE error event, closes WITHOUT `[DONE]`, records outcome `"partial"`.
/// - Usage normalization for both Anthropic and OpenAI (swallowing injected
///   OpenAI trailing usage-only chunks unless client requested `include_usage`).
#[derive(Debug)]
pub struct SseRelay {
    source_shape: Shape,
    client_shape: Shape,
    requested_model: String,
    client_requested_usage: bool,
    dropped: Vec<String>,

    parser: SseParser,
    committed: bool,
    finished: bool,
    pre_commit_buffer: Vec<Bytes>,
    usage: Usage,
    anthropic_input_tokens: u64,
    saw_openai_usage_chunk: bool,
    openai_to_anthropic_tail_emitted: bool,
    anthropic_to_openai_usage_emitted: bool,

    // Cross-shape OpenAI -> Anthropic state
    openai_msg_id: String,
    openai_input_tokens: u64,
    openai_block_open: bool,
    openai_block_index: usize,
    openai_tool_calls: BTreeMap<usize, OpenAiToolCallState>,
    openai_finish_reason: Option<String>,

    // Cross-shape Anthropic -> OpenAI state
    anthropic_msg_id: String,
    anthropic_next_tool_index: usize,
    anthropic_tool_indices: BTreeMap<usize, usize>,
    anthropic_finish_reason: Option<String>,
}

impl SseRelay {
    pub fn new(
        source_shape: Shape,
        client_shape: Shape,
        requested_model: impl Into<String>,
        client_requested_usage: bool,
        dropped: Vec<String>,
    ) -> Self {
        Self {
            source_shape,
            client_shape,
            requested_model: requested_model.into(),
            client_requested_usage,
            dropped,
            parser: SseParser::default(),
            committed: false,
            finished: false,
            pre_commit_buffer: Vec::new(),
            usage: Usage::default(),
            anthropic_input_tokens: 0,
            saw_openai_usage_chunk: false,
            openai_to_anthropic_tail_emitted: false,
            anthropic_to_openai_usage_emitted: false,
            openai_msg_id: "msg_stream".to_owned(),
            openai_input_tokens: 0,
            openai_block_open: false,
            openai_block_index: 0,
            openai_tool_calls: BTreeMap::new(),
            openai_finish_reason: None,
            anthropic_msg_id: "chatcmpl-stream".to_owned(),
            anthropic_next_tool_index: 0,
            anthropic_tool_indices: BTreeMap::new(),
            anthropic_finish_reason: None,
        }
    }

    pub fn is_committed(&self) -> bool {
        self.committed
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn usage(&self) -> Usage {
        self.usage
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<RelayItem> {
        if self.finished {
            return Vec::new();
        }
        let events = self.parser.feed(chunk);
        self.process_events(events)
    }

    /// Signal that the upstream byte stream ended cleanly (EOF).
    pub fn finish_eof(&mut self) -> Vec<RelayItem> {
        if self.finished {
            return Vec::new();
        }
        let trailing = self.parser.finish();
        let mut items = self.process_events(trailing.into_iter().collect());
        if self.finished {
            return items;
        }

        if !self.committed {
            self.finished = true;
            items.push(RelayItem::FailedPreCommit(PreCommitError {
                status_code: 502,
                body: Bytes::from(
                    json!({
                        "error": {
                            "type": "upstream_error",
                            "message": "upstream stream closed before sending any content"
                        }
                    })
                    .to_string(),
                ),
                usage: self.usage,
            }));
            return items;
        }

        // Cross-shape clean closing frames if upstream closed without explicit terminal frame
        let mut closing = Vec::new();
        match (self.source_shape, self.client_shape) {
            (Shape::Openai, Shape::Openai) => {
                if !self.client_requested_usage {
                    closing.extend_from_slice(b"data: [DONE]\n\n");
                }
            }
            (Shape::Anthropic, Shape::Anthropic) => {}
            (Shape::Anthropic, Shape::Openai) => {
                if !self.client_requested_usage {
                    if let Some(chunk) = self.build_anthropic_to_openai_usage_chunk() {
                        closing.extend_from_slice(&chunk);
                    }
                    closing.extend_from_slice(b"data: [DONE]\n\n");
                }
            }
            (Shape::Openai, Shape::Anthropic) => {
                closing.extend_from_slice(&self.build_openai_to_anthropic_tail());
            }
        }

        if !closing.is_empty() {
            items.push(RelayItem::Chunk(Bytes::from(closing)));
        }
        self.finished = true;
        items.push(RelayItem::Done(StreamOutcome {
            status_code: 200,
            outcome: "ok",
            committed: true,
            usage: self.usage,
        }));
        items
    }

    /// Signal an upstream transport error / per-chunk idle timeout / premature disconnect.
    pub fn fail_transport(&mut self, message: &str) -> Vec<RelayItem> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;

        if !self.committed {
            return vec![RelayItem::FailedPreCommit(PreCommitError {
                status_code: 502,
                body: Bytes::from(
                    json!({
                        "error": {
                            "type": "upstream_error",
                            "message": message,
                        }
                    })
                    .to_string(),
                ),
                usage: self.usage,
            })];
        }

        let frame = encode_client_error_event(self.client_shape, "upstream_error", message);
        vec![
            RelayItem::Chunk(frame),
            RelayItem::Done(StreamOutcome {
                status_code: 200,
                outcome: "partial",
                committed: true,
                usage: self.usage,
            }),
        ]
    }

    fn process_events(&mut self, events: Vec<SseEvent>) -> Vec<RelayItem> {
        let mut items = Vec::new();
        for event in events {
            if self.finished {
                break;
            }
            self.process_one_event(event, &mut items);
        }
        items
    }

    fn process_one_event(&mut self, event: SseEvent, items: &mut Vec<RelayItem>) {
        let trimmed = event.data.trim();
        if trimmed == "[DONE]" {
            if !self.committed {
                self.finished = true;
                items.push(RelayItem::FailedPreCommit(PreCommitError {
                    status_code: 502,
                    body: Bytes::from(
                        json!({
                            "error": {
                                "type": "upstream_error",
                                "message": "upstream stream ended before sending content"
                            }
                        })
                        .to_string(),
                    ),
                    usage: self.usage,
                }));
                return;
            }

            let mut closing = Vec::new();
            match (self.source_shape, self.client_shape) {
                (Shape::Openai, Shape::Openai) => {
                    if !self.client_requested_usage {
                        closing.extend_from_slice(b"data: [DONE]\n\n");
                    }
                }
                (Shape::Anthropic, Shape::Openai) => {
                    if !self.client_requested_usage
                        && let Some(chunk) = self.build_anthropic_to_openai_usage_chunk()
                    {
                        closing.extend_from_slice(&chunk);
                    }
                    closing.extend_from_slice(b"data: [DONE]\n\n");
                }
                (Shape::Openai, Shape::Anthropic) => {
                    closing.extend_from_slice(&self.build_openai_to_anthropic_tail());
                }
                (Shape::Anthropic, Shape::Anthropic) => {}
            }
            if !closing.is_empty() {
                items.push(RelayItem::Chunk(Bytes::from(closing)));
            }
            self.finished = true;
            items.push(RelayItem::Done(StreamOutcome {
                status_code: 200,
                outcome: "ok",
                committed: true,
                usage: self.usage,
            }));
            return;
        }

        let parsed: Value = match serde_json::from_str(&event.data) {
            Ok(value) => value,
            Err(_) => {
                // Ignore unparseable keepalive/garbage lines; never fold them into assistant text.
                return;
            }
        };

        // Detect explicit mid-stream error frames (`event: error` or `{"error": ...}`).
        if is_error_event(&event, &parsed) {
            let (err_type, err_msg) = extract_error_details(&parsed);
            self.finished = true;
            if !self.committed {
                let status = extract_error_status(&parsed).unwrap_or(502);
                items.push(RelayItem::FailedPreCommit(PreCommitError {
                    status_code: status,
                    body: Bytes::from(event.data.into_bytes()),
                    usage: self.usage,
                }));
            } else {
                let frame = encode_client_error_event(self.client_shape, &err_type, &err_msg);
                items.push(RelayItem::Chunk(frame));
                items.push(RelayItem::Done(StreamOutcome {
                    status_code: 200,
                    outcome: "partial",
                    committed: true,
                    usage: self.usage,
                }));
            }
            return;
        }

        match (self.source_shape, self.client_shape) {
            (Shape::Openai, Shape::Openai) => self.relay_openai_to_openai(&event, &parsed, items),
            (Shape::Anthropic, Shape::Anthropic) => self.relay_anthropic_to_anthropic(&event, &parsed, items),
            (Shape::Anthropic, Shape::Openai) => self.relay_anthropic_to_openai(&parsed, items),
            (Shape::Openai, Shape::Anthropic) => self.relay_openai_to_anthropic(&parsed, items),
        }
    }

    fn relay_openai_to_openai(&mut self, event: &SseEvent, parsed: &Value, items: &mut Vec<RelayItem>) {
        let mut is_usage_only = false;
        if let Some(usage_obj) = parsed.get("usage").and_then(Value::as_object) {
            let prompt = usage_obj.get("prompt_tokens").and_then(Value::as_u64);
            let completion = usage_obj.get("completion_tokens").and_then(Value::as_u64);
            if prompt.is_some() || completion.is_some() {
                self.usage.input_tokens = prompt.unwrap_or(self.usage.input_tokens);
                self.usage.output_tokens = completion.unwrap_or(self.usage.output_tokens);
                self.saw_openai_usage_chunk = true;
            }
            let empty_choices = parsed
                .get("choices")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty);
            if empty_choices {
                is_usage_only = true;
            }
        }

        let has_content_delta = openai_chunk_has_content_delta(parsed);
        if !self.committed {
            if !has_content_delta {
                if self.pre_commit_buffer.len() < 64 {
                    self.pre_commit_buffer
                        .push(encode_sse_event(event.event.as_deref(), &event.data));
                }
                return;
            }
            self.committed = true;
            let buffered = std::mem::take(&mut self.pre_commit_buffer);
            for chunk in buffered {
                items.push(RelayItem::Chunk(chunk));
            }
        }

        // Swallow injected trailing usage-only chunk unless client originally asked for it.
        if is_usage_only && !self.client_requested_usage {
            return;
        }

        items.push(RelayItem::Chunk(encode_sse_event(event.event.as_deref(), &event.data)));
    }

    fn relay_anthropic_to_anthropic(&mut self, event: &SseEvent, parsed: &Value, items: &mut Vec<RelayItem>) {
        self.capture_anthropic_usage_and_meta(parsed);

        let has_content_delta = anthropic_event_has_content_delta(parsed);
        if !self.committed {
            let is_ping =
                event.event.as_deref() == Some("ping") || parsed.get("type").and_then(Value::as_str) == Some("ping");
            if !has_content_delta {
                if !is_ping && self.pre_commit_buffer.len() < 64 {
                    self.pre_commit_buffer
                        .push(encode_sse_event(event.event.as_deref(), &event.data));
                }
                return;
            }
            self.committed = true;
            let buffered = std::mem::take(&mut self.pre_commit_buffer);
            for chunk in buffered {
                items.push(RelayItem::Chunk(chunk));
            }
        }

        items.push(RelayItem::Chunk(encode_sse_event(event.event.as_deref(), &event.data)));
    }

    fn relay_anthropic_to_openai(&mut self, parsed: &Value, items: &mut Vec<RelayItem>) {
        self.capture_anthropic_usage_and_meta(parsed);

        let event_type = parsed.get("type").and_then(Value::as_str).unwrap_or_default();
        let has_content_delta = anthropic_event_has_content_delta(parsed);

        if !self.committed {
            if !has_content_delta {
                return;
            }
            self.committed = true;
            // Emit leading OpenAI assistant role chunk upon commit.
            let role_chunk = json!({
                "id": self.anthropic_msg_id,
                "object": "chat.completion.chunk",
                "created": 0,
                "model": self.requested_model,
                "choices": [{
                    "index": 0,
                    "delta": { "role": "assistant", "content": "" },
                    "finish_reason": Value::Null,
                }]
            });
            items.push(RelayItem::Chunk(Bytes::from(format!("data: {role_chunk}\n\n"))));
        }

        let mut emitted = String::new();
        match event_type {
            "content_block_start" => {
                let idx = parsed.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(block) = parsed.get("content_block").and_then(Value::as_object)
                    && block.get("type").and_then(Value::as_str) == Some("tool_use")
                {
                    let tool_index = self.anthropic_next_tool_index;
                    self.anthropic_next_tool_index += 1;
                    self.anthropic_tool_indices.insert(idx, tool_index);
                    let id = block.get("id").and_then(Value::as_str).unwrap_or("call_0");
                    let name = block.get("name").and_then(Value::as_str).unwrap_or_default();
                    let chunk = json!({
                        "id": self.anthropic_msg_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.requested_model,
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "tool_calls": [{
                                    "index": tool_index,
                                    "id": id,
                                    "type": "function",
                                    "function": { "name": name, "arguments": "" }
                                }]
                            },
                            "finish_reason": Value::Null,
                        }]
                    });
                    emitted.push_str(&format!("data: {chunk}\n\n"));
                }
            }
            "content_block_delta" => {
                let idx = parsed.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = parsed.get("delta").and_then(Value::as_object) {
                    match delta.get("type").and_then(Value::as_str).unwrap_or_default() {
                        "text_delta" => {
                            if let Some(text) = delta.get("text").and_then(Value::as_str)
                                && !text.is_empty()
                            {
                                let chunk = json!({
                                    "id": self.anthropic_msg_id,
                                    "object": "chat.completion.chunk",
                                    "created": 0,
                                    "model": self.requested_model,
                                    "choices": [{
                                        "index": 0,
                                        "delta": { "content": text },
                                        "finish_reason": Value::Null,
                                    }]
                                });
                                emitted.push_str(&format!("data: {chunk}\n\n"));
                            }
                        }
                        "input_json_delta" => {
                            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                                let tool_index = *self.anthropic_tool_indices.get(&idx).unwrap_or(&idx);
                                let chunk = json!({
                                    "id": self.anthropic_msg_id,
                                    "object": "chat.completion.chunk",
                                    "created": 0,
                                    "model": self.requested_model,
                                    "choices": [{
                                        "index": 0,
                                        "delta": {
                                            "tool_calls": [{
                                                "index": tool_index,
                                                "function": { "arguments": partial }
                                            }]
                                        },
                                        "finish_reason": Value::Null,
                                    }]
                                });
                                emitted.push_str(&format!("data: {chunk}\n\n"));
                            }
                        }
                        "thinking_delta" | "signature_delta" => {
                            // Dropped cross-shape; reported via x-qgateway-dropped.
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(stop_reason) = parsed
                    .get("delta")
                    .and_then(Value::as_object)
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.anthropic_finish_reason = Some(stop_reason.to_owned());
                    let finish = map_stop_reason(stop_reason);
                    let chunk = json!({
                        "id": self.anthropic_msg_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.requested_model,
                        "choices": [{
                            "index": 0,
                            "delta": {},
                            "finish_reason": finish,
                        }]
                    });
                    emitted.push_str(&format!("data: {chunk}\n\n"));
                }
            }
            "message_stop" => {
                if !self.client_requested_usage
                    && !self.anthropic_to_openai_usage_emitted
                    && let Some(chunk) = self.build_anthropic_to_openai_usage_chunk()
                {
                    self.anthropic_to_openai_usage_emitted = true;
                    emitted.push_str(std::str::from_utf8(&chunk).unwrap_or_default());
                }
                emitted.push_str("data: [DONE]\n\n");
            }
            _ => {}
        }

        if !emitted.is_empty() {
            items.push(RelayItem::Chunk(Bytes::from(emitted)));
        }

        if event_type == "message_stop" {
            self.finished = true;
            items.push(RelayItem::Done(StreamOutcome {
                status_code: 200,
                outcome: "ok",
                committed: true,
                usage: self.usage,
            }));
        }
    }

    fn relay_openai_to_anthropic(&mut self, parsed: &Value, items: &mut Vec<RelayItem>) {
        if let Some(id) = parsed.get("id").and_then(Value::as_str) {
            let stripped = id.strip_prefix("chatcmpl-").unwrap_or(id);
            self.openai_msg_id = if stripped.starts_with("msg_") {
                stripped.to_owned()
            } else {
                format!("msg_{stripped}")
            };
        }

        if let Some(usage_obj) = parsed.get("usage").and_then(Value::as_object) {
            if let Some(prompt) = usage_obj.get("prompt_tokens").and_then(Value::as_u64) {
                self.openai_input_tokens = prompt;
                self.usage.input_tokens = prompt;
            }
            if let Some(completion) = usage_obj.get("completion_tokens").and_then(Value::as_u64) {
                self.usage.output_tokens = completion;
            }
            self.saw_openai_usage_chunk = true;
        }

        let has_content_delta = openai_chunk_has_content_delta(parsed);
        if !self.committed {
            if !has_content_delta {
                return;
            }
            self.committed = true;
            let msg_start = json!({
                "type": "message_start",
                "message": {
                    "id": self.openai_msg_id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.requested_model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": {
                        "input_tokens": self.openai_input_tokens,
                        "output_tokens": 0,
                    }
                }
            });
            items.push(RelayItem::Chunk(encode_sse_event(
                Some("message_start"),
                &msg_start.to_string(),
            )));
        }

        let mut emitted = String::new();
        let mut is_usage_only = true;

        if let Some(choice) = parsed
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
        {
            if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
                if let Some(text) = delta.get("content").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    is_usage_only = false;
                    if !self.openai_block_open {
                        let start = json!({
                            "type": "content_block_start",
                            "index": self.openai_block_index,
                            "content_block": { "type": "text", "text": "" }
                        });
                        emitted.push_str(&encode_sse_event_str(Some("content_block_start"), &start.to_string()));
                        self.openai_block_open = true;
                    }
                    let delta_ev = json!({
                        "type": "content_block_delta",
                        "index": self.openai_block_index,
                        "delta": { "type": "text_delta", "text": text }
                    });
                    emitted.push_str(&encode_sse_event_str(
                        Some("content_block_delta"),
                        &delta_ev.to_string(),
                    ));
                }

                if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for tc in tool_calls {
                        let Some(tc_obj) = tc.as_object() else {
                            continue;
                        };
                        let tc_idx = tc_obj.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let id_opt = tc_obj.get("id").and_then(Value::as_str);
                        let func = tc_obj.get("function").and_then(Value::as_object);
                        let name_opt = func.and_then(|f| f.get("name")).and_then(Value::as_str);
                        let args_opt = func.and_then(|f| f.get("arguments")).and_then(Value::as_str);

                        if !self.openai_tool_calls.contains_key(&tc_idx) {
                            is_usage_only = false;
                            if self.openai_block_open {
                                let stop = json!({
                                    "type": "content_block_stop",
                                    "index": self.openai_block_index,
                                });
                                emitted.push_str(&encode_sse_event_str(Some("content_block_stop"), &stop.to_string()));
                                self.openai_block_index += 1;
                                self.openai_block_open = false;
                            }
                            let id = id_opt.unwrap_or("call_0").to_owned();
                            let name = name_opt.unwrap_or_default().to_owned();
                            let block_idx = self.openai_block_index;
                            let state = OpenAiToolCallState {
                                anthropic_index: block_idx,
                            };
                            self.openai_tool_calls.insert(tc_idx, state);
                            self.openai_block_index += 1;

                            let start = json!({
                                "type": "content_block_start",
                                "index": block_idx,
                                "content_block": {
                                    "type": "tool_use",
                                    "id": id,
                                    "name": name,
                                    "input": {},
                                }
                            });
                            emitted.push_str(&encode_sse_event_str(Some("content_block_start"), &start.to_string()));
                        }

                        if let Some(args) = args_opt
                            && !args.is_empty()
                        {
                            is_usage_only = false;
                            if let Some(state) = self.openai_tool_calls.get(&tc_idx) {
                                let delta_ev = json!({
                                    "type": "content_block_delta",
                                    "index": state.anthropic_index,
                                    "delta": {
                                        "type": "input_json_delta",
                                        "partial_json": args,
                                    }
                                });
                                emitted.push_str(&encode_sse_event_str(
                                    Some("content_block_delta"),
                                    &delta_ev.to_string(),
                                ));
                            }
                        }
                    }
                }
            }

            if let Some(finish) = choice.get("finish_reason").and_then(Value::as_str) {
                is_usage_only = false;
                self.openai_finish_reason = Some(finish.to_owned());
            }
        }

        if !emitted.is_empty() {
            items.push(RelayItem::Chunk(Bytes::from(emitted)));
        }

        // If this was the trailing usage-only chunk injected by Qgateway, emit Anthropic tail now.
        if is_usage_only && self.saw_openai_usage_chunk {
            let tail = self.build_openai_to_anthropic_tail();
            if !tail.is_empty() {
                items.push(RelayItem::Chunk(tail));
            }
        }
    }

    fn capture_anthropic_usage_and_meta(&mut self, parsed: &Value) {
        let event_type = parsed.get("type").and_then(Value::as_str).unwrap_or_default();
        if event_type == "message_start" {
            if let Some(msg) = parsed.get("message").and_then(Value::as_object) {
                if let Some(id) = msg.get("id").and_then(Value::as_str) {
                    self.anthropic_msg_id = if id.starts_with("chatcmpl-") {
                        id.to_owned()
                    } else {
                        format!("chatcmpl-{id}")
                    };
                }
                if let Some(usage) = msg.get("usage").and_then(Value::as_object) {
                    let input = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_read = usage
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let cache_create = usage
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    self.anthropic_input_tokens = input.saturating_add(cache_read).saturating_add(cache_create);
                    self.usage.input_tokens = self.anthropic_input_tokens;
                    if let Some(output) = usage.get("output_tokens").and_then(Value::as_u64) {
                        self.usage.output_tokens = output;
                    }
                }
            }
        } else if event_type == "message_delta"
            && let Some(usage) = parsed.get("usage").and_then(Value::as_object)
        {
            if let Some(output) = usage.get("output_tokens").and_then(Value::as_u64) {
                self.usage.output_tokens = output;
            }
            if let Some(input) = usage.get("input_tokens").and_then(Value::as_u64) {
                self.anthropic_input_tokens = input;
                self.usage.input_tokens = input;
            }
        }
    }

    fn build_anthropic_to_openai_usage_chunk(&self) -> Option<Bytes> {
        if self.anthropic_to_openai_usage_emitted || (self.usage.input_tokens == 0 && self.usage.output_tokens == 0) {
            return None;
        }
        let chunk = json!({
            "id": self.anthropic_msg_id,
            "object": "chat.completion.chunk",
            "created": 0,
            "model": self.requested_model,
            "choices": [],
            "usage": {
                "prompt_tokens": self.usage.input_tokens,
                "completion_tokens": self.usage.output_tokens,
                "total_tokens": self.usage.input_tokens.saturating_add(self.usage.output_tokens),
            }
        });
        let mut out = String::new();
        if let Some(dropped) = format_dropped(&self.dropped) {
            out.push_str(&format!(": x-qgateway-dropped: {dropped}\n"));
        }
        out.push_str(&format!("data: {chunk}\n\n"));
        Some(Bytes::from(out))
    }

    fn build_openai_to_anthropic_tail(&mut self) -> Bytes {
        if self.openai_to_anthropic_tail_emitted {
            return Bytes::new();
        }
        self.openai_to_anthropic_tail_emitted = true;
        let mut out = String::new();
        if self.openai_block_open {
            let stop = json!({
                "type": "content_block_stop",
                "index": self.openai_block_index,
            });
            out.push_str(&encode_sse_event_str(Some("content_block_stop"), &stop.to_string()));
            self.openai_block_open = false;
            self.openai_block_index += 1;
        }
        for state in self.openai_tool_calls.values() {
            let stop = json!({
                "type": "content_block_stop",
                "index": state.anthropic_index,
            });
            out.push_str(&encode_sse_event_str(Some("content_block_stop"), &stop.to_string()));
        }
        let stop_reason = map_finish_reason(self.openai_finish_reason.as_deref());
        let msg_delta = json!({
            "type": "message_delta",
            "delta": {
                "stop_reason": stop_reason,
                "stop_sequence": Value::Null,
            },
            "usage": {
                "output_tokens": self.usage.output_tokens,
            }
        });
        out.push_str(&encode_sse_event_str(Some("message_delta"), &msg_delta.to_string()));
        let msg_stop = json!({ "type": "message_stop" });
        out.push_str(&encode_sse_event_str(Some("message_stop"), &msg_stop.to_string()));
        Bytes::from(out)
    }
}

fn encode_sse_event_str(event: Option<&str>, data: &str) -> String {
    let mut out = String::new();
    if let Some(name) = event {
        out.push_str("event: ");
        out.push_str(name);
        out.push('\n');
    }
    out.push_str("data: ");
    out.push_str(data);
    out.push_str("\n\n");
    out
}

fn encode_sse_event(event: Option<&str>, data: &str) -> Bytes {
    Bytes::from(encode_sse_event_str(event, data))
}

/// Encode a mid-stream error frame in the client's Shape (DESIGN.md §9).
pub fn encode_client_error_event(client_shape: Shape, error_type: &str, message: &str) -> Bytes {
    match client_shape {
        Shape::Anthropic => {
            let payload = json!({
                "type": "error",
                "error": {
                    "type": error_type,
                    "message": message,
                }
            });
            encode_sse_event(Some("error"), &payload.to_string())
        }
        Shape::Openai => {
            let payload = json!({
                "error": {
                    "type": error_type,
                    "message": message,
                }
            });
            encode_sse_event(None, &payload.to_string())
        }
    }
}

fn is_error_event(event: &SseEvent, parsed: &Value) -> bool {
    if event.event.as_deref() == Some("error") {
        return true;
    }
    let Some(obj) = parsed.as_object() else {
        return false;
    };
    if obj.get("type").and_then(Value::as_str) == Some("error") {
        return true;
    }
    obj.get("error").is_some_and(|v| !v.is_null())
}

fn extract_error_details(parsed: &Value) -> (String, String) {
    let err_obj = parsed.get("error").and_then(Value::as_object);
    let err_type = err_obj
        .and_then(|e| e.get("type").or_else(|| e.get("code")))
        .and_then(Value::as_str)
        .unwrap_or("upstream_error")
        .to_owned();
    let message = err_obj
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| parsed.get("message").and_then(Value::as_str))
        .unwrap_or("upstream stream error")
        .to_owned();
    (err_type, message)
}

fn extract_error_status(parsed: &Value) -> Option<u16> {
    let err_obj = parsed.get("error").and_then(Value::as_object)?;
    let code_val = err_obj.get("status").or_else(|| err_obj.get("code"))?;
    let code = code_val.as_u64()?;
    u16::try_from(code).ok().filter(|c| (400..=599).contains(c))
}

fn openai_chunk_has_content_delta(parsed: &Value) -> bool {
    let Some(choices) = parsed.get("choices").and_then(Value::as_array) else {
        return false;
    };
    for choice in choices {
        let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
            continue;
        };
        if delta
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return true;
        }
        if delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return true;
        }
        if delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
        {
            return true;
        }
        if delta.get("function_call").is_some_and(Value::is_object) {
            return true;
        }
        if delta
            .get("refusal")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return true;
        }
    }
    false
}

fn anthropic_event_has_content_delta(parsed: &Value) -> bool {
    match parsed.get("type").and_then(Value::as_str).unwrap_or_default() {
        "content_block_delta" => {
            let Some(delta) = parsed.get("delta").and_then(Value::as_object) else {
                return false;
            };
            match delta.get("type").and_then(Value::as_str).unwrap_or_default() {
                "text_delta" => delta.get("text").and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
                "thinking_delta" => delta
                    .get("thinking")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                "input_json_delta" => delta
                    .get("partial_json")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                _ => false,
            }
        }
        "content_block_start" => {
            parsed
                .get("content_block")
                .and_then(Value::as_object)
                .and_then(|b| b.get("type"))
                .and_then(Value::as_str)
                == Some("tool_use")
        }
        _ => false,
    }
}

fn map_stop_reason(stop_reason: &str) -> &'static str {
    match stop_reason {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        _ => "stop",
    }
}

fn map_finish_reason(finish_reason: Option<&str>) -> &'static str {
    match finish_reason {
        Some("length") => "max_tokens",
        Some("tool_calls") => "tool_use",
        _ => "end_turn",
    }
}
