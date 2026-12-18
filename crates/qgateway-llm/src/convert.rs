//! Request and response conversion between OpenAI Chat Completions and
//! Anthropic Messages shapes (DESIGN.md §9).
//!
//! Same-shape requests pass raw JSON body bytes through untouched (updating only
//! `model` to the upstream Model id, and injecting `stream_options.include_usage`
//! for OpenAI streaming) so Anthropic thinking blocks with `signature` and
//! unknown fields survive verbatim.
//!
//! Cross-shape conversion implements every row of DESIGN.md §9's disposition
//! table: fields that cannot be represented safely return a 400 naming the
//! field, and any dropped field is reported in `x-qgateway-dropped` (never
//! dropped silently).

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;

/// Response header listing fields dropped during cross-shape conversion.
pub const DROPPED_HEADER: &str = "x-qgateway-dropped";

/// The wire Shape spoken by an Endpoint or incoming `/v1` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Openai,
    Anthropic,
}

impl Shape {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai" => Some(Self::Openai),
            "anthropic" => Some(Self::Anthropic),
            _ => None,
        }
    }
}

/// Normalized token counts across both Shapes (DESIGN.md §9).
///
/// `input_tokens` is always total prompt tokens: on Anthropic responses this is
/// `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    /// Merge Anthropic's prompt breakdown into normalized `input_tokens`.
    pub const fn from_anthropic(
        input_tokens: u64,
        cache_read_input_tokens: u64,
        cache_creation_input_tokens: u64,
        output_tokens: u64,
    ) -> Self {
        Self {
            input_tokens: input_tokens
                .saturating_add(cache_read_input_tokens)
                .saturating_add(cache_creation_input_tokens),
            output_tokens,
        }
    }
}

/// Error returned when a request or response cannot be converted cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConversionError {
    #[error("invalid JSON payload: {0}")]
    InvalidJson(String),

    #[error("invalid field `{field}`: {reason}")]
    InvalidField { field: &'static str, reason: String },
}

impl ConversionError {
    pub const fn field_name(&self) -> Option<&'static str> {
        match self {
            Self::InvalidJson(_) => None,
            Self::InvalidField { field, .. } => Some(field),
        }
    }
}

/// Result of preparing an upstream request body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertedRequest {
    pub body: Bytes,
    pub dropped: Vec<String>,
    pub client_requested_usage: bool,
}

impl ConvertedRequest {
    /// Formatted value for `x-qgateway-dropped`, or `None` if nothing was dropped.
    pub fn dropped_header(&self) -> Option<String> {
        format_dropped(&self.dropped)
    }
}

/// Result of converting a non-streaming response body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertedResponse {
    pub body: Bytes,
    pub usage: Usage,
    pub dropped: Vec<String>,
}

impl ConvertedResponse {
    pub fn dropped_header(&self) -> Option<String> {
        format_dropped(&self.dropped)
    }
}

/// Format a deduplicated, order-preserving comma-separated list for `x-qgateway-dropped`.
pub fn format_dropped(fields: &[String]) -> Option<String> {
    let mut unique: Vec<&str> = Vec::new();
    for field in fields {
        if !unique.contains(&field.as_str()) {
            unique.push(field.as_str());
        }
    }
    if unique.is_empty() {
        None
    } else {
        Some(unique.join(", "))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq)]
enum ContentBlock {
    Text(String),
    ImageBase64 {
        media_type: String,
        data: String,
    },
    Thinking {
        thinking: String,
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct CanonicalMessage {
    role: Role,
    content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, PartialEq)]
struct CanonicalTool {
    name: String,
    description: Option<String>,
    parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CanonicalToolChoice {
    Auto,
    None,
    Required,
    Tool(String),
}

#[derive(Debug, Clone)]
struct CanonicalRequest {
    model: String,
    system: Vec<String>,
    messages: Vec<CanonicalMessage>,
    max_tokens: Option<u64>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    stop: Vec<String>,
    stream: bool,
    client_requested_usage: bool,
    tools: Vec<CanonicalTool>,
    tool_choice: Option<CanonicalToolChoice>,
    thinking_budget_tokens: Option<u64>,
    thinking_effort: Option<String>,
    dropped_openai_fields: Vec<String>,
    dropped_anthropic_fields: Vec<String>,
}

const OPENAI_FIELDS_WITHOUT_ANTHROPIC_EQUIVALENT: &[&str] = &[
    "presence_penalty",
    "frequency_penalty",
    "logit_bias",
    "logprobs",
    "top_logprobs",
    "seed",
    "user",
    "parallel_tool_calls",
    "service_tier",
    "store",
    "metadata",
    "modalities",
    "audio",
    "prediction",
    "reasoning_effort",
];

const ANTHROPIC_FIELDS_WITHOUT_OPENAI_EQUIVALENT: &[&str] = &[
    "top_k",
    "metadata",
    "cache_control",
    "container",
    "service_tier",
    "thinking",
];

/// Prepare an incoming `/v1` JSON request body for `endpoint_shape`.
///
/// - When `request_shape == endpoint_shape`, the raw JSON object is preserved
///   with all thinking blocks, `signature` fields, and unknown fields intact;
///   only `model` is replaced with `upstream_model` (and `stream_options` is
///   augmented on OpenAI streaming).
/// - When `request_shape != endpoint_shape`, the request passes through the
///   canonical internal representation and every row of DESIGN.md §9's
///   disposition table is enforced.
pub fn prepare_request(
    request_shape: Shape,
    endpoint_shape: Shape,
    raw_body: &[u8],
    upstream_model: &str,
    level: Option<&str>,
) -> Result<ConvertedRequest, ConversionError> {
    if request_shape == endpoint_shape {
        return prepare_same_shape(request_shape, raw_body, upstream_model);
    }

    let mut canonical = match request_shape {
        Shape::Openai => openai_to_canonical(raw_body)?,
        Shape::Anthropic => anthropic_to_canonical(raw_body)?,
    };
    canonical.model = upstream_model.to_owned();

    if let Some(level) = level {
        apply_level(&mut canonical, level);
    }

    let mut dropped = canonical_dropped_fields(&canonical, endpoint_shape);
    if canonical
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .any(|b| matches!(b, ContentBlock::Thinking { .. }))
        && !dropped.iter().any(|d| d == "thinking")
    {
        dropped.push("thinking".to_owned());
    }

    // Cross-shape validation invariants (DESIGN.md §9).
    if canonical.tool_choice == Some(CanonicalToolChoice::Required) && canonical.tools.is_empty() {
        return Err(ConversionError::InvalidField {
            field: "tool_choice",
            reason: "tool_choice `required` requires at least one tool".to_owned(),
        });
    }

    let body = match endpoint_shape {
        Shape::Anthropic => canonical_to_anthropic(&canonical)?,
        Shape::Openai => canonical_to_openai(&canonical)?,
    };

    Ok(ConvertedRequest {
        body: Bytes::from(body),
        dropped,
        client_requested_usage: canonical.client_requested_usage,
    })
}

fn prepare_same_shape(
    shape: Shape,
    raw_body: &[u8],
    upstream_model: &str,
) -> Result<ConvertedRequest, ConversionError> {
    let mut root: Value =
        serde_json::from_slice(raw_body).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    let Some(obj) = root.as_object_mut() else {
        return Err(ConversionError::InvalidJson(
            "request body must be a JSON object".to_owned(),
        ));
    };

    obj.insert("model".to_owned(), Value::String(upstream_model.to_owned()));

    let stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let mut client_requested_usage = false;

    if shape == Shape::Openai && stream {
        client_requested_usage = obj
            .get("stream_options")
            .and_then(Value::as_object)
            .and_then(|opts| opts.get("include_usage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let stream_options = obj
            .entry("stream_options".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !stream_options.is_object() {
            *stream_options = Value::Object(Map::new());
        }
        if let Some(map) = stream_options.as_object_mut() {
            map.insert("include_usage".to_owned(), Value::Bool(true));
        }
    }

    let bytes = serde_json::to_vec(&root).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    Ok(ConvertedRequest {
        body: Bytes::from(bytes),
        dropped: Vec::new(),
        client_requested_usage,
    })
}

fn apply_level(canonical: &mut CanonicalRequest, level: &str) {
    if level == "none" {
        return;
    }
    canonical.thinking_effort = Some(level.to_owned());
    let budget = match level {
        "minimal" => 512,
        "low" => 1024,
        "medium" => 4096,
        "high" => 8192,
        "xhigh" | "max" => 16384,
        _ => 4096,
    };
    canonical.thinking_budget_tokens = Some(budget);
}

fn canonical_dropped_fields(canonical: &CanonicalRequest, target: Shape) -> Vec<String> {
    let mut dropped = Vec::new();
    match target {
        Shape::Anthropic => dropped.extend(canonical.dropped_openai_fields.iter().cloned()),
        Shape::Openai => dropped.extend(canonical.dropped_anthropic_fields.iter().cloned()),
    }
    dropped
}

fn push_unique(target: &mut Vec<String>, field: &str) {
    if !target.iter().any(|existing| existing == field) {
        target.push(field.to_owned());
    }
}

// ---------------------------------------------------------------------------
// OpenAI Chat Completions -> Canonical
// ---------------------------------------------------------------------------

fn openai_to_canonical(raw_body: &[u8]) -> Result<CanonicalRequest, ConversionError> {
    let root: Value =
        serde_json::from_slice(raw_body).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    let Some(obj) = root.as_object() else {
        return Err(ConversionError::InvalidJson(
            "request body must be a JSON object".to_owned(),
        ));
    };

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| ConversionError::InvalidField {
            field: "model",
            reason: "missing string `model`".to_owned(),
        })?
        .to_owned();

    // Row: `n > 1` -> 400 naming `n`
    if let Some(n_val) = obj.get("n")
        && !n_val.is_null()
    {
        let n = n_val.as_u64().ok_or_else(|| ConversionError::InvalidField {
            field: "n",
            reason: "`n` must be a positive integer".to_owned(),
        })?;
        if n == 0 {
            return Err(ConversionError::InvalidField {
                field: "n",
                reason: "`n` must be at least 1".to_owned(),
            });
        }
        if n > 1 {
            return Err(ConversionError::InvalidField {
                field: "n",
                reason: "`n > 1` is not supported across shapes".to_owned(),
            });
        }
    }

    // Row: `temperature > 1.0` on Anthropic -> 400 naming `temperature` (never clamped)
    let temperature = parse_optional_f64(obj, "temperature")?;
    if let Some(temp) = temperature
        && (temp < 0.0 || temp > 1.0)
    {
        return Err(ConversionError::InvalidField {
            field: "temperature",
            reason: format!("temperature `{temp}` is outside Anthropic's allowed range [0.0, 1.0]"),
        });
    }

    let top_p = parse_optional_f64(obj, "top_p")?;

    // `max_completion_tokens` (modern OpenAI) or `max_tokens`
    let max_completion = parse_optional_u64(obj, "max_completion_tokens")?;
    let max_tokens = parse_optional_u64(obj, "max_tokens")?.or(max_completion);

    // Row: `stop` (string or array) -> Anthropic `stop_sequences` array; empty string omits
    let stop = parse_openai_stop(obj.get("stop"))?;

    let stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let client_requested_usage = obj
        .get("stream_options")
        .and_then(Value::as_object)
        .and_then(|opts| opts.get("include_usage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // Row: `response_format` on Anthropic -> 400 naming `response_format`
    if let Some(rf) = obj.get("response_format")
        && !rf.is_null()
    {
        let rf_type = rf
            .as_object()
            .and_then(|m| m.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if rf_type != "text" {
            return Err(ConversionError::InvalidField {
                field: "response_format",
                reason: format!("`response_format` (`{rf_type}`) has no Anthropic equivalent"),
            });
        }
    }

    // Tools & tool_choice
    let tools = parse_openai_tools(obj.get("tools"))?;
    let tool_choice = parse_openai_tool_choice(obj.get("tool_choice"))?;

    // Messages: hoist leading system only; 400 naming `messages` if mid-conversation
    let raw_messages = obj
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| ConversionError::InvalidField {
            field: "messages",
            reason: "`messages` must be an array".to_owned(),
        })?;

    let mut system = Vec::new();
    let mut messages = Vec::with_capacity(raw_messages.len());
    let mut seen_non_system = false;

    for raw_msg in raw_messages {
        let Some(msg_obj) = raw_msg.as_object() else {
            return Err(ConversionError::InvalidField {
                field: "messages",
                reason: "each message must be a JSON object".to_owned(),
            });
        };
        let role_str = msg_obj.get("role").and_then(Value::as_str).unwrap_or_default();

        match role_str {
            "system" | "developer" => {
                if seen_non_system {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: "mid-conversation system prompt is not supported on Anthropic".to_owned(),
                    });
                }
                extract_openai_text_into(msg_obj.get("content"), &mut system)?;
            }
            "user" => {
                seen_non_system = true;
                let blocks = parse_openai_user_content(msg_obj.get("content"))?;
                messages.push(CanonicalMessage {
                    role: Role::User,
                    content: blocks,
                });
            }
            "assistant" => {
                seen_non_system = true;
                let blocks = parse_openai_assistant_message(msg_obj)?;
                messages.push(CanonicalMessage {
                    role: Role::Assistant,
                    content: blocks,
                });
            }
            "tool" => {
                seen_non_system = true;
                let tool_call_id = msg_obj
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ConversionError::InvalidField {
                        field: "messages",
                        reason: "tool message is missing `tool_call_id`".to_owned(),
                    })?
                    .to_owned();
                let content = extract_openai_tool_result_text(msg_obj.get("content"))?;
                let block = ContentBlock::ToolResult {
                    tool_use_id: tool_call_id,
                    content,
                    is_error: false,
                };
                // Anthropic requires consecutive tool_result blocks inside one user message.
                if let Some(last) = messages.last_mut()
                    && last.role == Role::User
                    && last
                        .content
                        .iter()
                        .all(|b| matches!(b, ContentBlock::ToolResult { .. }))
                {
                    last.content.push(block);
                } else {
                    messages.push(CanonicalMessage {
                        role: Role::User,
                        content: vec![block],
                    });
                }
            }
            other => {
                return Err(ConversionError::InvalidField {
                    field: "messages",
                    reason: format!("unsupported message role `{other}`"),
                });
            }
        }
    }

    let mut dropped_openai_fields = Vec::new();
    for &field in OPENAI_FIELDS_WITHOUT_ANTHROPIC_EQUIVALENT {
        if let Some(val) = obj.get(field)
            && !val.is_null()
        {
            push_unique(&mut dropped_openai_fields, field);
        }
    }
    if max_completion.is_some() && obj.get("max_tokens").is_some() {
        push_unique(&mut dropped_openai_fields, "max_completion_tokens");
    }
    for key in obj.keys() {
        if !is_known_openai_field(key) {
            push_unique(&mut dropped_openai_fields, key);
        }
    }

    Ok(CanonicalRequest {
        model,
        system,
        messages,
        max_tokens,
        temperature,
        top_p,
        stop,
        stream,
        client_requested_usage,
        tools,
        tool_choice,
        thinking_budget_tokens: None,
        thinking_effort: None,
        dropped_openai_fields,
        dropped_anthropic_fields: Vec::new(),
    })
}

fn is_known_openai_field(key: &str) -> bool {
    matches!(
        key,
        "model"
            | "messages"
            | "max_tokens"
            | "max_completion_tokens"
            | "temperature"
            | "top_p"
            | "stop"
            | "stream"
            | "stream_options"
            | "n"
            | "tools"
            | "tool_choice"
            | "response_format"
    ) || OPENAI_FIELDS_WITHOUT_ANTHROPIC_EQUIVALENT.contains(&key)
}

fn parse_optional_f64(obj: &Map<String, Value>, field: &'static str) -> Result<Option<f64>, ConversionError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().map(Some).ok_or_else(|| ConversionError::InvalidField {
            field,
            reason: format!("`{field}` must be a number"),
        }),
    }
}

fn parse_optional_u64(obj: &Map<String, Value>, field: &'static str) -> Result<Option<u64>, ConversionError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| ConversionError::InvalidField {
            field,
            reason: format!("`{field}` must be a non-negative integer"),
        }),
    }
}

fn parse_openai_stop(value: Option<&Value>) -> Result<Vec<String>, ConversionError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => {
            if s.is_empty() {
                Ok(Vec::new())
            } else {
                Ok(vec![s.clone()])
            }
        }
        Some(Value::Array(items)) => {
            let mut sequences = Vec::with_capacity(items.len());
            for item in items {
                let s = item.as_str().ok_or_else(|| ConversionError::InvalidField {
                    field: "stop",
                    reason: "`stop` array entries must be strings".to_owned(),
                })?;
                if !s.is_empty() {
                    sequences.push(s.to_owned());
                }
            }
            Ok(sequences)
        }
        Some(_) => Err(ConversionError::InvalidField {
            field: "stop",
            reason: "`stop` must be a string or array of strings".to_owned(),
        }),
    }
}

fn parse_openai_tools(value: Option<&Value>) -> Result<Vec<CanonicalTool>, ConversionError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = value.as_array() else {
        return Err(ConversionError::InvalidField {
            field: "tools",
            reason: "`tools` must be an array".to_owned(),
        });
    };

    let mut tools = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err(ConversionError::InvalidField {
                field: "tools",
                reason: "each tool entry must be an object".to_owned(),
            });
        };
        let Some(func) = obj.get("function").and_then(Value::as_object) else {
            return Err(ConversionError::InvalidField {
                field: "tools",
                reason: "each tool must carry a `function` object".to_owned(),
            });
        };
        let name = func
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ConversionError::InvalidField {
                field: "tools",
                reason: "tool function is missing `name`".to_owned(),
            })?
            .to_owned();
        let description = func.get("description").and_then(Value::as_str).map(str::to_owned);
        let parameters = func
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));

        tools.push(CanonicalTool {
            name,
            description,
            parameters,
        });
    }

    Ok(tools)
}

fn parse_openai_tool_choice(value: Option<&Value>) -> Result<Option<CanonicalToolChoice>, ConversionError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => match s.as_str() {
            "auto" => Ok(Some(CanonicalToolChoice::Auto)),
            "none" => Ok(Some(CanonicalToolChoice::None)),
            "required" => Ok(Some(CanonicalToolChoice::Required)),
            other => Err(ConversionError::InvalidField {
                field: "tool_choice",
                reason: format!("unsupported `tool_choice` value `{other}`"),
            }),
        },
        Some(Value::Object(obj)) => {
            if let Some(func) = obj.get("function").and_then(Value::as_object)
                && let Some(name) = func.get("name").and_then(Value::as_str)
            {
                return Ok(Some(CanonicalToolChoice::Tool(name.to_owned())));
            }
            if let Some(name) = obj.get("name").and_then(Value::as_str) {
                return Ok(Some(CanonicalToolChoice::Tool(name.to_owned())));
            }
            Err(ConversionError::InvalidField {
                field: "tool_choice",
                reason: "named `tool_choice` object must specify a function name".to_owned(),
            })
        }
        Some(_) => Err(ConversionError::InvalidField {
            field: "tool_choice",
            reason: "`tool_choice` must be a string or object".to_owned(),
        }),
    }
}

fn extract_openai_text_into(content: Option<&Value>, target: &mut Vec<String>) -> Result<(), ConversionError> {
    match content {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) => {
            target.push(s.clone());
            Ok(())
        }
        Some(Value::Array(parts)) => {
            for part in parts {
                let Some(obj) = part.as_object() else {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: "system message content parts must be objects".to_owned(),
                    });
                };
                let kind = obj.get("type").and_then(Value::as_str).unwrap_or_default();
                if kind != "text" {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: format!("system message content part `{kind}` is not supported"),
                    });
                }
                if let Some(text) = obj.get("text").and_then(Value::as_str) {
                    target.push(text.to_owned());
                }
            }
            Ok(())
        }
        Some(_) => Err(ConversionError::InvalidField {
            field: "messages",
            reason: "system message `content` must be a string or text-part array".to_owned(),
        }),
    }
}

fn parse_openai_user_content(content: Option<&Value>) -> Result<Vec<ContentBlock>, ConversionError> {
    match content {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => Ok(vec![ContentBlock::Text(s.clone())]),
        Some(Value::Array(parts)) => {
            let mut blocks = Vec::with_capacity(parts.len());
            for part in parts {
                let Some(obj) = part.as_object() else {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: "user content parts must be JSON objects".to_owned(),
                    });
                };
                let kind = obj.get("type").and_then(Value::as_str).unwrap_or_default();
                match kind {
                    "text" => {
                        let text = obj.get("text").and_then(Value::as_str).unwrap_or_default();
                        blocks.push(ContentBlock::Text(text.to_owned()));
                    }
                    "image_url" => {
                        // Row: image `url` -> 400 telling client to inline base64 (SSRF protection).
                        let url = obj
                            .get("image_url")
                            .and_then(Value::as_object)
                            .and_then(|img| img.get("url"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| ConversionError::InvalidField {
                                field: "image_url",
                                reason: "image_url must carry a `url` string".to_owned(),
                            })?;
                        blocks.push(parse_image_url_as_base64(url)?);
                    }
                    other => {
                        return Err(ConversionError::InvalidField {
                            field: "messages",
                            reason: format!("unsupported user content part type `{other}`"),
                        });
                    }
                }
            }
            Ok(blocks)
        }
        Some(_) => Err(ConversionError::InvalidField {
            field: "messages",
            reason: "user message `content` must be a string or content-part array".to_owned(),
        }),
    }
}

fn parse_image_url_as_base64(url: &str) -> Result<ContentBlock, ConversionError> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Err(ConversionError::InvalidField {
            field: "image_url",
            reason: "remote image URLs are not allowed; inline the image as a base64 data URI (`data:<media-type>;base64,...`)".to_owned(),
        });
    }

    let Some(rest) = url.strip_prefix("data:") else {
        return Err(ConversionError::InvalidField {
            field: "image_url",
            reason: "image URL must be a base64 data URI (`data:<media-type>;base64,...`)".to_owned(),
        });
    };
    let Some((meta, data)) = rest.split_once(',') else {
        return Err(ConversionError::InvalidField {
            field: "image_url",
            reason: "malformed base64 data URI".to_owned(),
        });
    };
    let Some(media_type) = meta.strip_suffix(";base64") else {
        return Err(ConversionError::InvalidField {
            field: "image_url",
            reason: "image data URI must use `;base64` encoding".to_owned(),
        });
    };
    if media_type.is_empty() || data.is_empty() {
        return Err(ConversionError::InvalidField {
            field: "image_url",
            reason: "image data URI must include media type and base64 data".to_owned(),
        });
    }

    Ok(ContentBlock::ImageBase64 {
        media_type: media_type.to_owned(),
        data: data.to_owned(),
    })
}

fn parse_openai_assistant_message(msg_obj: &Map<String, Value>) -> Result<Vec<ContentBlock>, ConversionError> {
    let mut blocks = Vec::new();

    match msg_obj.get("content") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if !s.is_empty() => blocks.push(ContentBlock::Text(s.clone())),
        Some(Value::String(_)) => {}
        Some(Value::Array(parts)) => {
            for part in parts {
                let Some(obj) = part.as_object() else {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: "assistant content parts must be JSON objects".to_owned(),
                    });
                };
                let kind = obj.get("type").and_then(Value::as_str).unwrap_or_default();
                if kind != "text" {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: format!("unsupported assistant content part type `{kind}`"),
                    });
                }
                if let Some(text) = obj.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    blocks.push(ContentBlock::Text(text.to_owned()));
                }
            }
        }
        Some(_) => {
            return Err(ConversionError::InvalidField {
                field: "messages",
                reason: "assistant `content` must be a string or content-part array".to_owned(),
            });
        }
    }

    // Row: parallel `tool_calls` -> translated, order preserved.
    if let Some(tool_calls) = msg_obj.get("tool_calls") {
        let Some(arr) = tool_calls.as_array() else {
            return Err(ConversionError::InvalidField {
                field: "tool_calls",
                reason: "assistant `tool_calls` must be an array".to_owned(),
            });
        };
        for call in arr {
            let Some(call_obj) = call.as_object() else {
                return Err(ConversionError::InvalidField {
                    field: "tool_calls",
                    reason: "each entry in `tool_calls` must be an object".to_owned(),
                });
            };
            let id = call_obj
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| ConversionError::InvalidField {
                    field: "tool_calls",
                    reason: "tool call is missing `id`".to_owned(),
                })?
                .to_owned();
            let Some(func) = call_obj.get("function").and_then(Value::as_object) else {
                return Err(ConversionError::InvalidField {
                    field: "tool_calls",
                    reason: "tool call is missing `function`".to_owned(),
                });
            };
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| ConversionError::InvalidField {
                    field: "tool_calls",
                    reason: "tool call function is missing `name`".to_owned(),
                })?
                .to_owned();
            let input = match func.get("arguments") {
                Some(Value::String(raw_args)) => {
                    serde_json::from_str(raw_args).map_err(|error| ConversionError::InvalidField {
                        field: "tool_calls",
                        reason: format!("tool call `arguments` is not valid JSON: {error}"),
                    })?
                }
                Some(Value::Object(map)) => Value::Object(map.clone()),
                None | Some(Value::Null) => json!({}),
                Some(_) => {
                    return Err(ConversionError::InvalidField {
                        field: "tool_calls",
                        reason: "tool call `arguments` must be a JSON string or object".to_owned(),
                    });
                }
            };

            blocks.push(ContentBlock::ToolUse { id, name, input });
        }
    }

    Ok(blocks)
}

fn extract_openai_tool_result_text(content: Option<&Value>) -> Result<String, ConversionError> {
    match content {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if let Some(text) = part.as_object().and_then(|o| o.get("text")).and_then(Value::as_str) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(text);
                }
            }
            Ok(out)
        }
        Some(other) => Ok(other.to_string()),
    }
}

// ---------------------------------------------------------------------------
// Anthropic Messages -> Canonical
// ---------------------------------------------------------------------------

fn anthropic_to_canonical(raw_body: &[u8]) -> Result<CanonicalRequest, ConversionError> {
    let root: Value =
        serde_json::from_slice(raw_body).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    let Some(obj) = root.as_object() else {
        return Err(ConversionError::InvalidJson(
            "request body must be a JSON object".to_owned(),
        ));
    };

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| ConversionError::InvalidField {
            field: "model",
            reason: "missing string `model`".to_owned(),
        })?
        .to_owned();

    let max_tokens = parse_optional_u64(obj, "max_tokens")?;
    let temperature = parse_optional_f64(obj, "temperature")?;
    let top_p = parse_optional_f64(obj, "top_p")?;
    let stop = parse_openai_stop(obj.get("stop_sequences"))?;
    let stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);

    let mut system = Vec::new();
    match obj.get("system") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => system.push(s.clone()),
        Some(Value::Array(blocks)) => {
            for block in blocks {
                if let Some(text) = block.as_object().and_then(|b| b.get("text")).and_then(Value::as_str) {
                    system.push(text.to_owned());
                }
            }
        }
        Some(_) => {
            return Err(ConversionError::InvalidField {
                field: "system",
                reason: "`system` must be a string or content-block array".to_owned(),
            });
        }
    }

    let mut messages = Vec::new();
    if let Some(raw_messages) = obj.get("messages").and_then(Value::as_array) {
        for raw_msg in raw_messages {
            let Some(msg_obj) = raw_msg.as_object() else {
                return Err(ConversionError::InvalidField {
                    field: "messages",
                    reason: "each message must be a JSON object".to_owned(),
                });
            };
            let role_str = msg_obj.get("role").and_then(Value::as_str).unwrap_or_default();
            let role = match role_str {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                other => {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: format!("unsupported Anthropic message role `{other}`"),
                    });
                }
            };
            let blocks = parse_anthropic_content(msg_obj.get("content"))?;
            messages.push(CanonicalMessage { role, content: blocks });
        }
    }

    let tools = parse_anthropic_tools(obj.get("tools"))?;
    let tool_choice = parse_anthropic_tool_choice(obj.get("tool_choice"))?;

    let mut dropped_anthropic_fields = Vec::new();
    for &field in ANTHROPIC_FIELDS_WITHOUT_OPENAI_EQUIVALENT {
        if let Some(val) = obj.get(field)
            && !val.is_null()
        {
            push_unique(&mut dropped_anthropic_fields, field);
        }
    }
    for key in obj.keys() {
        if !is_known_anthropic_field(key) {
            push_unique(&mut dropped_anthropic_fields, key);
        }
    }

    Ok(CanonicalRequest {
        model,
        system,
        messages,
        max_tokens,
        temperature,
        top_p,
        stop,
        stream,
        client_requested_usage: false,
        tools,
        tool_choice,
        thinking_budget_tokens: None,
        thinking_effort: None,
        dropped_openai_fields: Vec::new(),
        dropped_anthropic_fields,
    })
}

fn is_known_anthropic_field(key: &str) -> bool {
    matches!(
        key,
        "model"
            | "system"
            | "messages"
            | "max_tokens"
            | "temperature"
            | "top_p"
            | "stop_sequences"
            | "stream"
            | "tools"
            | "tool_choice"
    ) || ANTHROPIC_FIELDS_WITHOUT_OPENAI_EQUIVALENT.contains(&key)
}

fn parse_anthropic_tools(value: Option<&Value>) -> Result<Vec<CanonicalTool>, ConversionError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = value.as_array() else {
        return Err(ConversionError::InvalidField {
            field: "tools",
            reason: "`tools` must be an array".to_owned(),
        });
    };

    let mut tools = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err(ConversionError::InvalidField {
                field: "tools",
                reason: "each tool must be an object".to_owned(),
            });
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ConversionError::InvalidField {
                field: "tools",
                reason: "tool is missing `name`".to_owned(),
            })?
            .to_owned();
        let description = obj.get("description").and_then(Value::as_str).map(str::to_owned);
        let parameters = obj
            .get("input_schema")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));

        tools.push(CanonicalTool {
            name,
            description,
            parameters,
        });
    }

    Ok(tools)
}

fn parse_anthropic_tool_choice(value: Option<&Value>) -> Result<Option<CanonicalToolChoice>, ConversionError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(obj)) => {
            let kind = obj.get("type").and_then(Value::as_str).unwrap_or_default();
            match kind {
                "auto" => Ok(Some(CanonicalToolChoice::Auto)),
                "none" => Ok(Some(CanonicalToolChoice::None)),
                "any" => Ok(Some(CanonicalToolChoice::Required)),
                "tool" => {
                    let name =
                        obj.get("name")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ConversionError::InvalidField {
                                field: "tool_choice",
                                reason: "tool_choice `tool` requires `name`".to_owned(),
                            })?;
                    Ok(Some(CanonicalToolChoice::Tool(name.to_owned())))
                }
                other => Err(ConversionError::InvalidField {
                    field: "tool_choice",
                    reason: format!("unsupported Anthropic `tool_choice.type` `{other}`"),
                }),
            }
        }
        Some(_) => Err(ConversionError::InvalidField {
            field: "tool_choice",
            reason: "Anthropic `tool_choice` must be an object".to_owned(),
        }),
    }
}

fn parse_anthropic_content(content: Option<&Value>) -> Result<Vec<ContentBlock>, ConversionError> {
    match content {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => Ok(vec![ContentBlock::Text(s.clone())]),
        Some(Value::Array(parts)) => {
            let mut blocks = Vec::with_capacity(parts.len());
            for part in parts {
                let Some(obj) = part.as_object() else {
                    return Err(ConversionError::InvalidField {
                        field: "messages",
                        reason: "content blocks must be JSON objects".to_owned(),
                    });
                };
                let kind = obj.get("type").and_then(Value::as_str).unwrap_or_default();
                match kind {
                    "text" => {
                        let text = obj.get("text").and_then(Value::as_str).unwrap_or_default();
                        blocks.push(ContentBlock::Text(text.to_owned()));
                    }
                    "thinking" => {
                        let thinking = obj
                            .get("thinking")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let signature = obj.get("signature").and_then(Value::as_str).map(str::to_owned);
                        blocks.push(ContentBlock::Thinking { thinking, signature });
                    }
                    "tool_use" => {
                        let id = obj
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ConversionError::InvalidField {
                                field: "messages",
                                reason: "`tool_use` block is missing `id`".to_owned(),
                            })?
                            .to_owned();
                        let name = obj
                            .get("name")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ConversionError::InvalidField {
                                field: "messages",
                                reason: "`tool_use` block is missing `name`".to_owned(),
                            })?
                            .to_owned();
                        let input = obj.get("input").cloned().unwrap_or_else(|| json!({}));
                        blocks.push(ContentBlock::ToolUse { id, name, input });
                    }
                    "tool_result" => {
                        let tool_use_id = obj
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ConversionError::InvalidField {
                                field: "messages",
                                reason: "`tool_result` block is missing `tool_use_id`".to_owned(),
                            })?
                            .to_owned();
                        let content = extract_openai_tool_result_text(obj.get("content"))?;
                        let is_error = obj.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        blocks.push(ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        });
                    }
                    "image" => {
                        let source = obj.get("source").and_then(Value::as_object).ok_or_else(|| {
                            ConversionError::InvalidField {
                                field: "image",
                                reason: "image block is missing `source`".to_owned(),
                            }
                        })?;
                        let source_type = source.get("type").and_then(Value::as_str).unwrap_or_default();
                        if source_type != "base64" {
                            return Err(ConversionError::InvalidField {
                                field: "image",
                                reason: "remote image URLs are not supported; inline the image as base64".to_owned(),
                            });
                        }
                        let media_type = source
                            .get("media_type")
                            .and_then(Value::as_str)
                            .unwrap_or("image/png")
                            .to_owned();
                        let data = source
                            .get("data")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ConversionError::InvalidField {
                                field: "image",
                                reason: "base64 image block is missing `data`".to_owned(),
                            })?
                            .to_owned();
                        blocks.push(ContentBlock::ImageBase64 { media_type, data });
                    }
                    other => {
                        return Err(ConversionError::InvalidField {
                            field: "messages",
                            reason: format!("unsupported Anthropic content block type `{other}`"),
                        });
                    }
                }
            }
            Ok(blocks)
        }
        Some(_) => Err(ConversionError::InvalidField {
            field: "messages",
            reason: "message `content` must be a string or content-block array".to_owned(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Canonical -> Anthropic Messages
// ---------------------------------------------------------------------------

fn canonical_to_anthropic(canonical: &CanonicalRequest) -> Result<Vec<u8>, ConversionError> {
    // Row: `max_tokens` absent on Anthropic -> 400, never defaulted
    let max_tokens = canonical.max_tokens.ok_or_else(|| ConversionError::InvalidField {
        field: "max_tokens",
        reason: "`max_tokens` is required for Anthropic Endpoints and is never defaulted".to_owned(),
    })?;

    // Row: `temperature > 1.0` -> 400, never clamped
    if let Some(temp) = canonical.temperature
        && (temp < 0.0 || temp > 1.0)
    {
        return Err(ConversionError::InvalidField {
            field: "temperature",
            reason: format!("temperature `{temp}` is outside Anthropic's allowed range [0.0, 1.0]"),
        });
    }

    // Row: `tool_choice: required` with no tools -> 400 naming `tool_choice`
    if canonical.tool_choice == Some(CanonicalToolChoice::Required) && canonical.tools.is_empty() {
        return Err(ConversionError::InvalidField {
            field: "tool_choice",
            reason: "tool_choice `required` requires at least one tool".to_owned(),
        });
    }

    let mut out = Map::new();
    out.insert("model".to_owned(), Value::String(canonical.model.clone()));
    out.insert("max_tokens".to_owned(), json!(max_tokens));

    if !canonical.system.is_empty() {
        out.insert("system".to_owned(), Value::String(canonical.system.join("\n\n")));
    }

    let mut messages = Vec::with_capacity(canonical.messages.len());
    for msg in &canonical.messages {
        let role = match msg.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let content = serialize_anthropic_blocks(&msg.content);
        messages.push(json!({ "role": role, "content": content }));
    }
    out.insert("messages".to_owned(), Value::Array(messages));

    if !canonical.stop.is_empty() {
        out.insert("stop_sequences".to_owned(), json!(canonical.stop));
    }
    if canonical.stream {
        out.insert("stream".to_owned(), Value::Bool(true));
    }
    if let Some(temp) = canonical.temperature {
        out.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(top_p) = canonical.top_p {
        out.insert("top_p".to_owned(), json!(top_p));
    }
    if !canonical.tools.is_empty() {
        let tools: Vec<Value> = canonical
            .tools
            .iter()
            .map(|tool| {
                let mut obj = Map::new();
                obj.insert("name".to_owned(), Value::String(tool.name.clone()));
                if let Some(desc) = &tool.description {
                    obj.insert("description".to_owned(), Value::String(desc.clone()));
                }
                obj.insert("input_schema".to_owned(), tool.parameters.clone());
                Value::Object(obj)
            })
            .collect();
        out.insert("tools".to_owned(), Value::Array(tools));
    }
    if let Some(choice) = &canonical.tool_choice {
        let value = match choice {
            CanonicalToolChoice::Auto => json!({ "type": "auto" }),
            CanonicalToolChoice::None => json!({ "type": "none" }),
            CanonicalToolChoice::Required => json!({ "type": "any" }),
            CanonicalToolChoice::Tool(name) => json!({ "type": "tool", "name": name }),
        };
        out.insert("tool_choice".to_owned(), value);
    }
    if let Some(budget) = canonical.thinking_budget_tokens {
        out.insert(
            "thinking".to_owned(),
            json!({ "type": "enabled", "budget_tokens": budget }),
        );
    }

    serde_json::to_vec(&Value::Object(out)).map_err(|error| ConversionError::InvalidJson(error.to_string()))
}

fn serialize_anthropic_blocks(blocks: &[ContentBlock]) -> Vec<Value> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            ContentBlock::Text(text) => out.push(json!({ "type": "text", "text": text })),
            ContentBlock::ImageBase64 { media_type, data } => out.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": media_type,
                    "data": data,
                }
            })),
            // Thinking blocks + signature are dropped cross-shape and reported in x-qgateway-dropped.
            ContentBlock::Thinking { .. } => {}
            ContentBlock::ToolUse { id, name, input } => out.push(json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": input,
            })),
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                let mut obj = Map::new();
                obj.insert("type".to_owned(), Value::String("tool_result".to_owned()));
                obj.insert("tool_use_id".to_owned(), Value::String(tool_use_id.clone()));
                obj.insert("content".to_owned(), Value::String(content.clone()));
                if *is_error {
                    obj.insert("is_error".to_owned(), Value::Bool(true));
                }
                out.push(Value::Object(obj));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Canonical -> OpenAI Chat Completions
// ---------------------------------------------------------------------------

fn canonical_to_openai(canonical: &CanonicalRequest) -> Result<Vec<u8>, ConversionError> {
    let mut out = Map::new();
    out.insert("model".to_owned(), Value::String(canonical.model.clone()));

    let mut messages = Vec::new();
    if !canonical.system.is_empty() {
        messages.push(json!({
            "role": "system",
            "content": canonical.system.join("\n\n"),
        }));
    }

    for msg in &canonical.messages {
        serialize_openai_message(msg.role, &msg.content, &mut messages);
    }
    out.insert("messages".to_owned(), Value::Array(messages));

    if let Some(max_tokens) = canonical.max_tokens {
        out.insert("max_tokens".to_owned(), json!(max_tokens));
    }
    if let Some(temp) = canonical.temperature {
        out.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(top_p) = canonical.top_p {
        out.insert("top_p".to_owned(), json!(top_p));
    }
    if !canonical.stop.is_empty() {
        out.insert("stop".to_owned(), json!(canonical.stop));
    }
    if canonical.stream {
        out.insert("stream".to_owned(), Value::Bool(true));
        out.insert("stream_options".to_owned(), json!({ "include_usage": true }));
    }
    if !canonical.tools.is_empty() {
        let tools: Vec<Value> = canonical
            .tools
            .iter()
            .map(|tool| {
                let mut func = Map::new();
                func.insert("name".to_owned(), Value::String(tool.name.clone()));
                if let Some(desc) = &tool.description {
                    func.insert("description".to_owned(), Value::String(desc.clone()));
                }
                func.insert("parameters".to_owned(), tool.parameters.clone());
                json!({ "type": "function", "function": Value::Object(func) })
            })
            .collect();
        out.insert("tools".to_owned(), Value::Array(tools));
    }
    if let Some(choice) = &canonical.tool_choice {
        let value = match choice {
            CanonicalToolChoice::Auto => Value::String("auto".to_owned()),
            CanonicalToolChoice::None => Value::String("none".to_owned()),
            CanonicalToolChoice::Required => Value::String("required".to_owned()),
            CanonicalToolChoice::Tool(name) => json!({ "type": "function", "function": { "name": name } }),
        };
        out.insert("tool_choice".to_owned(), value);
    }
    if let Some(effort) = &canonical.thinking_effort {
        out.insert("reasoning_effort".to_owned(), Value::String(effort.clone()));
    }

    serde_json::to_vec(&Value::Object(out)).map_err(|error| ConversionError::InvalidJson(error.to_string()))
}

fn serialize_openai_message(role: Role, blocks: &[ContentBlock], out: &mut Vec<Value>) {
    if blocks.len() == 1
        && let ContentBlock::ToolResult {
            tool_use_id, content, ..
        } = &blocks[0]
    {
        out.push(json!({
            "role": "tool",
            "tool_call_id": tool_use_id,
            "content": content,
        }));
        return;
    }

    let role_str = match role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };

    let mut text_parts: Vec<Value> = Vec::new();
    let mut has_image = false;
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut tool_results: Vec<Value> = Vec::new();

    for block in blocks {
        match block {
            ContentBlock::Text(text) => {
                text_parts.push(json!({ "type": "text", "text": text }));
            }
            ContentBlock::ImageBase64 { media_type, data } => {
                has_image = true;
                text_parts.push(json!({
                    "type": "image_url",
                    "image_url": {
                        "url": format!("data:{media_type};base64,{data}"),
                    }
                }));
            }
            // Thinking blocks + signature are dropped cross-shape and reported in x-qgateway-dropped.
            ContentBlock::Thinking { .. } => {}
            ContentBlock::ToolUse { id, name, input } => {
                let arguments = serde_json::to_string(input).unwrap_or_else(|_| "{}".to_owned());
                tool_calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": arguments,
                    }
                }));
            }
            ContentBlock::ToolResult {
                tool_use_id, content, ..
            } => {
                tool_results.push(json!({
                    "role": "tool",
                    "tool_call_id": tool_use_id,
                    "content": content,
                }));
            }
        }
    }

    if has_image {
        let mut msg = Map::new();
        msg.insert("role".to_owned(), Value::String(role_str.to_owned()));
        msg.insert("content".to_owned(), Value::Array(text_parts));
        if !tool_calls.is_empty() {
            msg.insert("tool_calls".to_owned(), Value::Array(tool_calls));
        }
        out.push(Value::Object(msg));
    } else {
        let joined_text: String = text_parts
            .iter()
            .filter_map(|v| v.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("");
        if !joined_text.is_empty() || tool_calls.is_empty() {
            let mut msg = Map::new();
            msg.insert("role".to_owned(), Value::String(role_str.to_owned()));
            msg.insert("content".to_owned(), Value::String(joined_text));
            if !tool_calls.is_empty() {
                msg.insert("tool_calls".to_owned(), Value::Array(tool_calls));
            }
            out.push(Value::Object(msg));
        } else {
            out.push(json!({
                "role": role_str,
                "content": Value::Null,
                "tool_calls": tool_calls,
            }));
        }
    }

    out.extend(tool_results);
}

// ---------------------------------------------------------------------------
// Non-streaming Response Conversion
// ---------------------------------------------------------------------------

/// Convert a non-streaming response body between Shapes (or pass through
/// untouched when `source_shape == client_shape`, while still normalizing usage).
pub fn convert_response(
    source_shape: Shape,
    client_shape: Shape,
    raw_body: &[u8],
    requested_model: &str,
) -> Result<ConvertedResponse, ConversionError> {
    if source_shape == client_shape {
        let usage = extract_same_shape_usage(source_shape, raw_body);
        return Ok(ConvertedResponse {
            body: Bytes::copy_from_slice(raw_body),
            usage,
            dropped: Vec::new(),
        });
    }

    match (source_shape, client_shape) {
        (Shape::Anthropic, Shape::Openai) => anthropic_response_to_openai(raw_body, requested_model),
        (Shape::Openai, Shape::Anthropic) => openai_response_to_anthropic(raw_body, requested_model),
        (same, _) => Ok(ConvertedResponse {
            body: Bytes::copy_from_slice(raw_body),
            usage: extract_same_shape_usage(same, raw_body),
            dropped: Vec::new(),
        }),
    }
}

fn extract_same_shape_usage(shape: Shape, raw_body: &[u8]) -> Usage {
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(raw_body) else {
        return Usage::default();
    };
    let Some(usage_obj) = obj.get("usage").and_then(Value::as_object) else {
        return Usage::default();
    };

    match shape {
        Shape::Anthropic => {
            let input = usage_obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
            let cache_read = usage_obj
                .get("cache_read_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cache_create = usage_obj
                .get("cache_creation_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let output = usage_obj.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
            Usage::from_anthropic(input, cache_read, cache_create, output)
        }
        Shape::Openai => {
            let input = usage_obj.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            let output = usage_obj.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0);
            Usage {
                input_tokens: input,
                output_tokens: output,
            }
        }
    }
}

fn map_anthropic_stop_to_openai(stop_reason: Option<&str>) -> &'static str {
    match stop_reason {
        Some("end_turn") | Some("stop_sequence") => "stop",
        Some("max_tokens") => "length",
        Some("tool_use") => "tool_calls",
        _ => "stop",
    }
}

fn map_openai_finish_to_anthropic(finish_reason: Option<&str>) -> &'static str {
    match finish_reason {
        Some("length") => "max_tokens",
        Some("tool_calls") => "tool_use",
        _ => "end_turn",
    }
}

fn anthropic_response_to_openai(raw_body: &[u8], requested_model: &str) -> Result<ConvertedResponse, ConversionError> {
    let root: Value =
        serde_json::from_slice(raw_body).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    let Some(obj) = root.as_object() else {
        return Err(ConversionError::InvalidJson(
            "upstream response is not a JSON object".to_owned(),
        ));
    };

    let id = obj.get("id").and_then(Value::as_str).unwrap_or("msg_converted");
    let model = obj.get("model").and_then(Value::as_str).unwrap_or(requested_model);
    let stop_reason = obj.get("stop_reason").and_then(Value::as_str);

    let usage = obj
        .get("usage")
        .and_then(Value::as_object)
        .map_or_else(Usage::default, |u| {
            Usage::from_anthropic(
                u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                u.get("cache_read_input_tokens").and_then(Value::as_u64).unwrap_or(0),
                u.get("cache_creation_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
            )
        });

    let mut text = String::new();
    let mut tool_calls = Vec::new();
    let mut dropped = Vec::new();

    if let Some(content) = obj.get("content").and_then(Value::as_array) {
        for block in content {
            let Some(block_obj) = block.as_object() else {
                continue;
            };
            match block_obj.get("type").and_then(Value::as_str).unwrap_or_default() {
                "text" => {
                    if let Some(part) = block_obj.get("text").and_then(Value::as_str) {
                        text.push_str(part);
                    }
                }
                "thinking" => {
                    push_unique(&mut dropped, "thinking");
                }
                "tool_use" => {
                    let call_id = block_obj.get("id").and_then(Value::as_str).unwrap_or("call_0");
                    let name = block_obj.get("name").and_then(Value::as_str).unwrap_or_default();
                    let arguments = block_obj
                        .get("input")
                        .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".to_owned()))
                        .unwrap_or_else(|| "{}".to_owned());
                    tool_calls.push(json!({
                        "id": call_id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": arguments,
                        }
                    }));
                }
                other => {
                    push_unique(&mut dropped, other);
                }
            }
        }
    }

    let mut message = Map::new();
    message.insert("role".to_owned(), Value::String("assistant".to_owned()));
    message.insert(
        "content".to_owned(),
        if text.is_empty() && !tool_calls.is_empty() {
            Value::Null
        } else {
            Value::String(text)
        },
    );
    if !tool_calls.is_empty() {
        message.insert("tool_calls".to_owned(), Value::Array(tool_calls));
    }

    let openai_id = if id.starts_with("chatcmpl-") {
        id.to_owned()
    } else {
        format!("chatcmpl-{id}")
    };

    let response = json!({
        "id": openai_id,
        "object": "chat.completion",
        "created": 0,
        "model": model,
        "choices": [{
            "index": 0,
            "message": Value::Object(message),
            "finish_reason": map_anthropic_stop_to_openai(stop_reason),
        }],
        "usage": {
            "prompt_tokens": usage.input_tokens,
            "completion_tokens": usage.output_tokens,
            "total_tokens": usage.input_tokens.saturating_add(usage.output_tokens),
        }
    });

    let body = serde_json::to_vec(&response).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    Ok(ConvertedResponse {
        body: Bytes::from(body),
        usage,
        dropped,
    })
}

fn openai_response_to_anthropic(raw_body: &[u8], requested_model: &str) -> Result<ConvertedResponse, ConversionError> {
    let root: Value =
        serde_json::from_slice(raw_body).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    let Some(obj) = root.as_object() else {
        return Err(ConversionError::InvalidJson(
            "upstream response is not a JSON object".to_owned(),
        ));
    };

    let raw_id = obj.get("id").and_then(Value::as_str).unwrap_or("msg_converted");
    let id = raw_id.strip_prefix("chatcmpl-").unwrap_or(raw_id);
    let model = obj.get("model").and_then(Value::as_str).unwrap_or(requested_model);

    let usage = obj
        .get("usage")
        .and_then(Value::as_object)
        .map_or_else(Usage::default, |u| {
            let input = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            let output = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0);
            Usage {
                input_tokens: input,
                output_tokens: output,
            }
        });

    let choice = obj
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object);

    let finish_reason = choice.and_then(|c| c.get("finish_reason")).and_then(Value::as_str);
    let message = choice.and_then(|c| c.get("message")).and_then(Value::as_object);

    let mut content = Vec::new();
    if let Some(msg) = message {
        if let Some(text) = msg.get("content").and_then(Value::as_str)
            && !text.is_empty()
        {
            content.push(json!({ "type": "text", "text": text }));
        }
        if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
            for call in tool_calls {
                let Some(call_obj) = call.as_object() else {
                    continue;
                };
                let call_id = call_obj.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
                let Some(func) = call_obj.get("function").and_then(Value::as_object) else {
                    continue;
                };
                let name = func.get("name").and_then(Value::as_str).unwrap_or_default();
                let input: Value = match func.get("arguments") {
                    Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
                    Some(Value::Object(m)) => Value::Object(m.clone()),
                    _ => json!({}),
                };
                content.push(json!({
                    "type": "tool_use",
                    "id": call_id,
                    "name": name,
                    "input": input,
                }));
            }
        }
    }

    let msg_id = if id.starts_with("msg_") {
        id.to_owned()
    } else {
        format!("msg_{id}")
    };

    let response = json!({
        "id": msg_id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": map_openai_finish_to_anthropic(finish_reason),
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": usage.input_tokens,
            "output_tokens": usage.output_tokens,
        }
    });

    let body = serde_json::to_vec(&response).map_err(|error| ConversionError::InvalidJson(error.to_string()))?;
    Ok(ConvertedResponse {
        body: Bytes::from(body),
        usage,
        dropped: Vec::new(),
    })
}
