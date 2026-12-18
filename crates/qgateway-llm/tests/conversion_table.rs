//! Exhaustive tests for every row of DESIGN.md §9's conversion disposition
//! table, same-shape byte-verbatim passthrough, non-streaming response
//! conversion, SSE parser, and SSE commit state machine.

use qgateway_llm::{DROPPED_HEADER, RelayItem, Shape, SseParser, SseRelay, Usage, convert_response, prepare_request};
use serde_json::{Value, json};

#[test]
fn same_shape_preserves_anthropic_thinking_signature_and_unknown_fields_verbatim() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-opus-4-6",
        "max_tokens": 4096,
        "thinking": { "type": "enabled", "budget_tokens": 2048 },
        "x_vendor_custom_extension": { "nested": [1, 2, 3] },
        "messages": [
            { "role": "user", "content": "What is 6 * 7?" },
            {
                "role": "assistant",
                "content": [
                    {
                        "type": "thinking",
                        "thinking": "6 * 7 = 42",
                        "signature": "EqQBCgIYAhIM_sig_VERBATIM_987654321"
                    },
                    {
                        "type": "redacted_thinking",
                        "data": "opaque_blob_xyz"
                    },
                    {
                        "type": "tool_use",
                        "id": "toolu_01",
                        "name": "calc",
                        "input": { "expr": "6*7" }
                    }
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "toolu_01",
                        "content": "42"
                    }
                ]
            }
        ]
    }))
    .unwrap();

    let converted = prepare_request(Shape::Anthropic, Shape::Anthropic, &raw, "claude-opus-4-6", None).unwrap();

    assert!(converted.dropped.is_empty());
    assert!(converted.dropped_header().is_none());

    let out: Value = serde_json::from_slice(&converted.body).unwrap();
    assert_eq!(out["model"], "claude-opus-4-6");
    assert_eq!(out["x_vendor_custom_extension"], json!({ "nested": [1, 2, 3] }));
    assert_eq!(
        out["messages"][1]["content"][0]["signature"],
        "EqQBCgIYAhIM_sig_VERBATIM_987654321"
    );
    assert_eq!(
        out["messages"][1]["content"][1],
        json!({ "type": "redacted_thinking", "data": "opaque_blob_xyz" })
    );
    assert_eq!(out["messages"][1]["content"][2]["id"], "toolu_01");
}

#[test]
fn same_shape_openai_injects_stream_options_and_preserves_unknown_fields() {
    let raw = serde_json::to_vec(&json!({
        "model": "openai/gpt-5",
        "stream": true,
        "x_custom_flag": true,
        "messages": [{ "role": "user", "content": "hi" }]
    }))
    .unwrap();

    let converted = prepare_request(Shape::Openai, Shape::Openai, &raw, "gpt-5", None).unwrap();
    assert!(!converted.client_requested_usage);
    assert!(converted.dropped.is_empty());

    let out: Value = serde_json::from_slice(&converted.body).unwrap();
    assert_eq!(out["model"], "gpt-5");
    assert_eq!(out["x_custom_flag"], true);
    assert_eq!(out["stream_options"]["include_usage"], true);

    // When client explicitly asked for include_usage, remember it.
    let raw_with_usage = serde_json::to_vec(&json!({
        "model": "openai/gpt-5",
        "stream": true,
        "stream_options": { "include_usage": true },
        "messages": [{ "role": "user", "content": "hi" }]
    }))
    .unwrap();
    let converted_usage = prepare_request(Shape::Openai, Shape::Openai, &raw_with_usage, "gpt-5", None).unwrap();
    assert!(converted_usage.client_requested_usage);
}

#[test]
fn row_max_tokens_absent_on_anthropic_returns_400_naming_max_tokens() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "messages": [{ "role": "user", "content": "Hello" }]
    }))
    .unwrap();

    let err = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap_err();

    assert_eq!(err.field_name(), Some("max_tokens"));
    assert!(err.to_string().contains("max_tokens"));
}

#[test]
fn row_thinking_blocks_and_signature_dropped_cross_shape_and_reported_in_header() {
    // Anthropic -> OpenAI: thinking + signature dropped, reported in x-qgateway-dropped.
    let raw = serde_json::to_vec(&json!({
        "model": "openai/gpt-5",
        "max_tokens": 1024,
        "messages": [
            {
                "role": "assistant",
                "content": [
                    {
                        "type": "thinking",
                        "thinking": "secret thoughts",
                        "signature": "sig_abc123"
                    },
                    { "type": "text", "text": "The answer is 42." }
                ]
            }
        ]
    }))
    .unwrap();

    let converted = prepare_request(Shape::Anthropic, Shape::Openai, &raw, "gpt-5", None).unwrap();
    assert_eq!(converted.dropped_header().as_deref(), Some("thinking"));

    let out: Value = serde_json::from_slice(&converted.body).unwrap();
    let serialized = out.to_string();
    assert!(!serialized.contains("secret thoughts"));
    assert!(!serialized.contains("sig_abc123"));
    assert_eq!(out["messages"][0]["content"], "The answer is 42.");
}

#[test]
fn row_tool_choice_required_without_tools_returns_400_naming_tool_choice() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 512,
        "tool_choice": "required",
        "messages": [{ "role": "user", "content": "Call a tool" }]
    }))
    .unwrap();

    let err = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap_err();

    assert_eq!(err.field_name(), Some("tool_choice"));
    assert!(err.to_string().contains("tool_choice"));

    // Also check Anthropic `{"type":"any"}` -> OpenAI with no tools.
    let raw_a = serde_json::to_vec(&json!({
        "model": "openai/gpt-5",
        "max_tokens": 512,
        "tool_choice": { "type": "any" },
        "messages": [{ "role": "user", "content": "Call a tool" }]
    }))
    .unwrap();
    let err_a = prepare_request(Shape::Anthropic, Shape::Openai, &raw_a, "gpt-5", None).unwrap_err();
    assert_eq!(err_a.field_name(), Some("tool_choice"));
}

#[test]
fn row_parallel_tool_calls_translated_with_order_preserved() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 1024,
        "tools": [{
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "Fetch weather",
                "parameters": {
                    "type": "object",
                    "properties": { "city": { "type": "string" } }
                }
            }
        }],
        "messages": [
            { "role": "user", "content": "Check Tokyo, Paris, and Lima" },
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    { "id": "call_1", "type": "function", "function": { "name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}" } },
                    { "id": "call_2", "type": "function", "function": { "name": "get_weather", "arguments": "{\"city\":\"Paris\"}" } },
                    { "id": "call_3", "type": "function", "function": { "name": "get_weather", "arguments": "{\"city\":\"Lima\"}" } }
                ]
            },
            { "role": "tool", "tool_call_id": "call_1", "content": "Sunny" },
            { "role": "tool", "tool_call_id": "call_2", "content": "Rainy" },
            { "role": "tool", "tool_call_id": "call_3", "content": "Cloudy" }
        ]
    }))
    .unwrap();

    let converted = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap();

    let out: Value = serde_json::from_slice(&converted.body).unwrap();
    let assistant_blocks = out["messages"][1]["content"].as_array().unwrap();
    assert_eq!(assistant_blocks.len(), 3);
    assert_eq!(assistant_blocks[0]["id"], "call_1");
    assert_eq!(assistant_blocks[0]["input"]["city"], "Tokyo");
    assert_eq!(assistant_blocks[1]["id"], "call_2");
    assert_eq!(assistant_blocks[1]["input"]["city"], "Paris");
    assert_eq!(assistant_blocks[2]["id"], "call_3");
    assert_eq!(assistant_blocks[2]["input"]["city"], "Lima");

    // Consecutive OpenAI tool messages merged into one Anthropic user message in order.
    let tool_results = out["messages"][2]["content"].as_array().unwrap();
    assert_eq!(tool_results.len(), 3);
    assert_eq!(tool_results[0]["tool_use_id"], "call_1");
    assert_eq!(tool_results[1]["tool_use_id"], "call_2");
    assert_eq!(tool_results[2]["tool_use_id"], "call_3");
}

#[test]
fn row_stop_string_translated_and_empty_string_omits() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "stop": "END",
        "messages": [{ "role": "user", "content": "hi" }]
    }))
    .unwrap();
    let converted = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap();
    let out: Value = serde_json::from_slice(&converted.body).unwrap();
    assert_eq!(out["stop_sequences"], json!(["END"]));

    // Empty string omits `stop_sequences`.
    let raw_empty = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "stop": "",
        "messages": [{ "role": "user", "content": "hi" }]
    }))
    .unwrap();
    let converted_empty =
        prepare_request(Shape::Openai, Shape::Anthropic, &raw_empty, "claude-sonnet-4-6", None).unwrap();
    let out_empty: Value = serde_json::from_slice(&converted_empty.body).unwrap();
    assert!(out_empty.get("stop_sequences").is_none());
}

#[test]
fn row_temperature_above_one_returns_400_never_clamped() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "temperature": 1.5,
        "messages": [{ "role": "user", "content": "hi" }]
    }))
    .unwrap();

    let err = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap_err();
    assert_eq!(err.field_name(), Some("temperature"));
    assert!(err.to_string().contains("temperature"));
}

#[test]
fn row_response_format_on_anthropic_returns_400() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "response_format": { "type": "json_object" },
        "messages": [{ "role": "user", "content": "Return JSON" }]
    }))
    .unwrap();

    let err = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap_err();
    assert_eq!(err.field_name(), Some("response_format"));
}

#[test]
fn row_image_url_returns_400_telling_client_to_inline_base64_and_accepts_data_uri() {
    let raw_url = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "Describe this" },
                { "type": "image_url", "image_url": { "url": "https://example.com/cat.png" } }
            ]
        }]
    }))
    .unwrap();

    let err = prepare_request(Shape::Openai, Shape::Anthropic, &raw_url, "claude-sonnet-4-6", None).unwrap_err();
    assert_eq!(err.field_name(), Some("image_url"));
    assert!(
        err.to_string().contains("base64"),
        "expected error to instruct client to inline base64, got: {err}"
    );

    // Inline base64 data URI translates cleanly into Anthropic base64 image source.
    let raw_b64 = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "Describe this" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw0KGgo=" } }
            ]
        }]
    }))
    .unwrap();

    let converted = prepare_request(Shape::Openai, Shape::Anthropic, &raw_b64, "claude-sonnet-4-6", None).unwrap();
    let out: Value = serde_json::from_slice(&converted.body).unwrap();
    assert_eq!(out["messages"][0]["content"][1]["type"], "image");
    assert_eq!(out["messages"][0]["content"][1]["source"]["type"], "base64");
    assert_eq!(out["messages"][0]["content"][1]["source"]["media_type"], "image/png");
    assert_eq!(out["messages"][0]["content"][1]["source"]["data"], "iVBORw0KGgo=");
}

#[test]
fn row_system_prompt_hoists_leading_only_and_rejects_mid_conversation() {
    // Leading system (and developer) messages hoist into top-level `system`.
    let raw_ok = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "messages": [
            { "role": "system", "content": "Be concise." },
            { "role": "developer", "content": "Speak plainly." },
            { "role": "user", "content": "Hello" }
        ]
    }))
    .unwrap();
    let converted = prepare_request(Shape::Openai, Shape::Anthropic, &raw_ok, "claude-sonnet-4-6", None).unwrap();
    let out: Value = serde_json::from_slice(&converted.body).unwrap();
    assert_eq!(out["system"], "Be concise.\n\nSpeak plainly.");
    assert_eq!(out["messages"].as_array().unwrap().len(), 1);

    // Mid-conversation system prompt returns 400 naming `messages`.
    let raw_mid = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "messages": [
            { "role": "user", "content": "Hello" },
            { "role": "system", "content": "Injected mid-turn instruction" },
            { "role": "user", "content": "Follow up" }
        ]
    }))
    .unwrap();
    let err = prepare_request(Shape::Openai, Shape::Anthropic, &raw_mid, "claude-sonnet-4-6", None).unwrap_err();
    assert_eq!(err.field_name(), Some("messages"));
}

#[test]
fn row_n_greater_than_one_returns_400_naming_n() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "n": 2,
        "messages": [{ "role": "user", "content": "hi" }]
    }))
    .unwrap();

    let err = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap_err();
    assert_eq!(err.field_name(), Some("n"));
}

#[test]
fn untranslatable_openai_fields_are_reported_in_x_qgateway_dropped() {
    let raw = serde_json::to_vec(&json!({
        "model": "anthropic/claude-sonnet-4-6",
        "max_tokens": 256,
        "presence_penalty": 0.5,
        "seed": 42,
        "x_unknown_custom": "abc",
        "messages": [{ "role": "user", "content": "hi" }]
    }))
    .unwrap();

    let converted = prepare_request(Shape::Openai, Shape::Anthropic, &raw, "claude-sonnet-4-6", None).unwrap();
    let header = converted.dropped_header().expect("dropped header must be set");
    assert_eq!(DROPPED_HEADER, "x-qgateway-dropped");
    assert!(header.contains("presence_penalty"));
    assert!(header.contains("seed"));
    assert!(header.contains("x_unknown_custom"));
}

#[test]
fn non_streaming_response_conversion_normalizes_usage_and_tool_calls() {
    // Anthropic -> OpenAI: cache_read + cache_creation merged into prompt_tokens, thinking dropped & reported.
    let anth_resp = serde_json::to_vec(&json!({
        "id": "msg_01ABC",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4-6",
        "content": [
            { "type": "thinking", "thinking": "pondering", "signature": "sig_1" },
            { "type": "text", "text": "Checking weather." },
            { "type": "tool_use", "id": "toolu_1", "name": "weather", "input": { "city": "Oslo" } },
            { "type": "tool_use", "id": "toolu_2", "name": "weather", "input": { "city": "Bern" } }
        ],
        "stop_reason": "tool_use",
        "usage": {
            "input_tokens": 100,
            "cache_read_input_tokens": 250,
            "cache_creation_input_tokens": 50,
            "output_tokens": 75
        }
    }))
    .unwrap();

    let converted = convert_response(
        Shape::Anthropic,
        Shape::Openai,
        &anth_resp,
        "anthropic/claude-sonnet-4-6",
    )
    .unwrap();
    assert_eq!(
        converted.usage,
        Usage {
            input_tokens: 400,
            output_tokens: 75
        }
    );
    assert_eq!(converted.dropped_header().as_deref(), Some("thinking"));

    let oai: Value = serde_json::from_slice(&converted.body).unwrap();
    assert_eq!(oai["object"], "chat.completion");
    assert_eq!(oai["usage"]["prompt_tokens"], 400);
    assert_eq!(oai["usage"]["completion_tokens"], 75);
    assert_eq!(oai["usage"]["total_tokens"], 475);
    assert_eq!(oai["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(oai["choices"][0]["message"]["content"], "Checking weather.");
    assert_eq!(oai["choices"][0]["message"]["tool_calls"][0]["id"], "toolu_1");
    assert_eq!(oai["choices"][0]["message"]["tool_calls"][1]["id"], "toolu_2");

    // OpenAI -> Anthropic
    let oai_resp = serde_json::to_vec(&json!({
        "id": "chatcmpl-99",
        "object": "chat.completion",
        "model": "gpt-5",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "Hello back!",
                "tool_calls": [
                    { "id": "call_a", "type": "function", "function": { "name": "ping", "arguments": "{\"x\":1}" } }
                ]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 33, "completion_tokens": 12, "total_tokens": 45 }
    }))
    .unwrap();

    let converted_a = convert_response(Shape::Openai, Shape::Anthropic, &oai_resp, "openai/gpt-5").unwrap();
    assert_eq!(
        converted_a.usage,
        Usage {
            input_tokens: 33,
            output_tokens: 12
        }
    );
    let anth: Value = serde_json::from_slice(&converted_a.body).unwrap();
    assert_eq!(anth["type"], "message");
    assert_eq!(anth["stop_reason"], "tool_use");
    assert_eq!(anth["usage"]["input_tokens"], 33);
    assert_eq!(anth["usage"]["output_tokens"], 12);
    assert_eq!(anth["content"][0]["text"], "Hello back!");
    assert_eq!(anth["content"][1]["type"], "tool_use");
    assert_eq!(anth["content"][1]["input"]["x"], 1);
}

#[test]
fn sse_parser_handles_comments_multiline_data_crlf_and_utf8_chunk_splits() {
    // Split a multi-byte UTF-8 character (`€` = E2 82 AC) and CRLF across chunks.
    let full = ": keepalive comment\r\n\
         event: content_block_delta\r\n\
         data: {\"text\":\"10€\",\r\n\
         data:  \"ok\":true}\r\n\
         \r\n\
         data: [DONE]\n\n";
    let bytes = full.as_bytes();
    let mut parser = SseParser::default();
    let mut events = Vec::new();
    // Feed 3 bytes at a time to stress every boundary.
    for chunk in bytes.chunks(3) {
        events.extend(parser.feed(chunk));
    }
    if let Some(last) = parser.finish() {
        events.push(last);
    }

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event.as_deref(), Some("content_block_delta"));
    assert_eq!(events[0].data, "{\"text\":\"10€\",\n \"ok\":true}");
    assert_eq!(events[1].event, None);
    assert_eq!(events[1].data, "[DONE]");
}

#[test]
fn sse_relay_commits_only_on_content_delta_and_normalizes_usage_and_errors() {
    // 1. Role-only first chunk followed by pre-commit error frame -> FailedPreCommit, NOT committed!
    let mut relay = SseRelay::new(Shape::Openai, Shape::Openai, "openai/gpt-5", false, vec![]);
    let pre_items = relay.feed(
        b"data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n\
          data: {\"error\":{\"type\":\"rate_limit_error\",\"status\":429,\"message\":\"slow down\"}}\n\n",
    );
    assert!(!relay.is_committed());
    assert!(matches!(
        pre_items.as_slice(),
        [RelayItem::FailedPreCommit(err)] if err.status_code == 429
    ));

    // 2. Post-commit mid-stream error -> emits client error frame, NO [DONE], outcome "partial".
    let mut relay = SseRelay::new(Shape::Openai, Shape::Anthropic, "openai/gpt-5", false, vec![]);
    let role_only = relay.feed(
        b"data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
    );
    assert!(role_only.is_empty());
    assert!(!relay.is_committed());

    let committed_items =
        relay.feed(b"data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}}]}\n\n");
    assert!(relay.is_committed());
    let combined: String = committed_items
        .iter()
        .filter_map(|i| match i {
            RelayItem::Chunk(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        })
        .collect();
    assert!(combined.contains("event: message_start"));
    assert!(combined.contains("text_delta"));
    assert!(combined.contains("Hello"));

    let err_items = relay.feed(b"data: {\"error\":{\"type\":\"server_error\",\"message\":\"upstream exploded\"}}\n\n");
    assert!(matches!(
        err_items.last(),
        Some(RelayItem::Done(outcome)) if outcome.outcome == "partial" && outcome.committed
    ));
    let err_text: String = err_items
        .iter()
        .filter_map(|i| match i {
            RelayItem::Chunk(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        })
        .collect();
    assert!(err_text.contains("event: error"));
    assert!(err_text.contains("upstream exploded"));
    assert!(!err_text.contains("[DONE]"));

    // 3. OpenAI trailing usage-only chunk swallowed when client did not ask, recorded in usage.
    let mut oai_relay = SseRelay::new(Shape::Openai, Shape::Openai, "openai/gpt-5", false, vec![]);
    let _ = oai_relay.feed(b"data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi\"}}]}\n\n");
    let usage_items = oai_relay
        .feed(b"data: {\"id\":\"1\",\"choices\":[],\"usage\":{\"prompt_tokens\":123,\"completion_tokens\":45}}\n\n");
    assert!(usage_items.is_empty(), "injected usage-only chunk must be swallowed");
    assert_eq!(
        oai_relay.usage(),
        Usage {
            input_tokens: 123,
            output_tokens: 45
        }
    );
}
