//! OpenAI SSE & Ollama NDJSON Stream Line Parser (`ai::sse_parse`).
//!
//! - **What this file owns**: `ParsedStreamChunk`, `parse_sse_or_ndjson_line`, and
//!   `parse_sse_or_ndjson_events` for incremental streaming responses.
//! - **Explicitly does NOT touch**: Performs no network I/O or secret redaction (handled by
//!   `streaming` via `sanitize::sanitize_ai_error_text`).

use serde_json::Value;

use super::sanitize::sanitize_single_line_text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedStreamChunk {
    Delta(String),
    ReasoningDelta(String),
    Done,
    Error(String),
    Ignore,
}

/// Parse a single line from an OpenAI-compatible SSE (`data: {...}`) or Ollama NDJSON stream.
pub fn parse_sse_or_ndjson_line(raw_line: &str) -> ParsedStreamChunk {
    let mut events = parse_sse_or_ndjson_events(raw_line);
    if let Some(pos) = events
        .iter()
        .position(|ev| matches!(ev, ParsedStreamChunk::Delta(_)))
    {
        events.swap_remove(pos)
    } else {
        events
            .into_iter()
            .next()
            .unwrap_or(ParsedStreamChunk::Ignore)
    }
}

/// Parse a single SSE/NDJSON line into 0..=2 ordered events (emitting `ReasoningDelta` before
/// `Delta` when both `reasoning_content` and `content` arrive in the same chunk).
pub(super) fn parse_sse_or_ndjson_events(raw_line: &str) -> Vec<ParsedStreamChunk> {
    let line = raw_line.trim();
    if line.is_empty()
        || line.starts_with(':')
        || line.starts_with("event:")
        || line.starts_with("id:")
    {
        return Vec::new();
    }

    let json_slice = if let Some(after_data) = line.strip_prefix("data:") {
        let payload = after_data.trim();
        if payload == "[DONE]" {
            return vec![ParsedStreamChunk::Done];
        }
        payload
    } else if line.starts_with('{') {
        line
    } else {
        return Vec::new();
    };

    let Ok(val) = serde_json::from_str::<Value>(json_slice) else {
        return Vec::new();
    };

    // 1. Provider error object `{"error": {"message": "..."}}` or `{"error": "..."}`
    if let Some(err_val) = val.get("error") {
        let raw_msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err_val.as_str())
            .unwrap_or("upstream AI provider returned an error");
        let clean = sanitize_single_line_text(raw_msg, 512);
        let msg = if clean.is_empty() {
            "upstream AI provider returned an error".to_string()
        } else {
            clean
        };
        return vec![ParsedStreamChunk::Error(msg)];
    }

    let mut out = Vec::new();

    // 2. OpenAI-compatible SSE `choices[0].delta.{reasoning_content, content}`
    if let Some(choice0) = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(delta) = choice0.get("delta") {
            if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str)
                && !reasoning.is_empty()
            {
                out.push(ParsedStreamChunk::ReasoningDelta(reasoning.to_string()));
            }
            if let Some(content) = delta.get("content").and_then(Value::as_str)
                && !content.is_empty()
            {
                out.push(ParsedStreamChunk::Delta(content.to_string()));
            }
        }
        // Non-streaming fallback if upstream returned `choices[0].message.content`
        if out.is_empty()
            && let Some(content) = choice0
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                && !content.is_empty()
        {
            out.push(ParsedStreamChunk::Delta(content.to_string()));
        }
        return out;
    }

    // 3. Native Ollama NDJSON `{"message":{"content":"..."},"done":false}`
    if let Some(content) = val
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        && !content.is_empty()
    {
        out.push(ParsedStreamChunk::Delta(content.to_string()));
        return out;
    }
    if val.get("done").and_then(Value::as_bool) == Some(true) {
        out.push(ParsedStreamChunk::Done);
    }

    out
}
