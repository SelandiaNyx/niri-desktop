//! Pure-Rust Async SSE & NDJSON Token Streamer with Cancellation (`ai::streaming`).
//!
//! - **What this file owns**: `AiStreamEvent`, `AiCancelHandle`, OpenAI SSE / Ollama NDJSON
//!   line parsers, endpoint URL resolution, and bounded `reqwest` + `rustls` streaming task.
//! - **Safety boundaries**: Caps single SSE line size at `1 MiB`, total response at `16 MiB`,
//!   error body at `8 KiB`, and redacts secrets from every surfaced error message.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::config::{AiChatMessage, AiConnectionSettings, AiError};
use super::security::{redact_ai_secrets, validate_and_classify_endpoint};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiStreamEvent {
    /// Incremental assistant content delta.
    Delta(String),
    /// Incremental reasoning/thinking delta (e.g. DeepSeek-R1 `reasoning_content`).
    ReasoningDelta(String),
    /// Stream completed cleanly with the concatenated assistant reply.
    Done { full_text: String },
    /// Sanitized error message (any secret tokens redacted).
    Error(String),
}

/// Handle capable of cancelling an in-flight AI streaming request immediately.
#[derive(Clone)]
pub struct AiCancelHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
}

impl AiCancelHandle {
    fn new() -> Self {
        let (cancel_tx, _rx) = watch::channel(false);
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_tx,
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.cancel_tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }
}

async fn wait_for_cancel(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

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
        let msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err_val.as_str())
            .unwrap_or("upstream AI provider returned an error");
        return vec![ParsedStreamChunk::Error(msg.to_string())];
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

fn resolve_chat_completions_url(settings: &AiConnectionSettings) -> Result<(String, bool), AiError> {
    let (base, _is_loopback) = validate_and_classify_endpoint(&settings.endpoint)?;
    // Determine whether to hit native Ollama `/api/chat` vs OpenAI `/chat/completions`:
    // - If `provider == "ollama"` AND base does NOT end with `/v1`, use `<base>/api/chat` (native Ollama).
    // - If base ends with `/v1` or `/openai` or `provider != "ollama"`, use `<base>/chat/completions`.
    let use_native_ollama = settings.provider == "ollama" && !base.ends_with("/v1");
    if use_native_ollama {
        let full = if base.ends_with("/api/chat") {
            base
        } else {
            format!("{base}/api/chat")
        };
        Ok((full, true))
    } else {
        let full = if base.ends_with("/chat/completions") {
            base
        } else {
            format!("{base}/chat/completions")
        };
        Ok((full, false))
    }
}

/// Stream a multi-turn chat completion asynchronously using pure-Rust `reqwest` + `rustls`
/// over a `tokio::sync::mpsc` channel, returning `(receiver, cancel_handle)`.
pub fn stream_chat_completion(
    settings: &AiConnectionSettings,
    messages: Vec<AiChatMessage>,
) -> Result<(mpsc::Receiver<AiStreamEvent>, AiCancelHandle), AiError> {
    let model = settings.model.trim();
    if model.is_empty() || model.chars().any(char::is_control) {
        return Err(AiError::InvalidConfig("model name must not be empty".into()));
    }
    if messages.is_empty() {
        return Err(AiError::InvalidConfig(
            "messages array must contain at least one message".into(),
        ));
    }

    let (target_url, _is_ollama_native) = resolve_chat_completions_url(settings)?;
    let api_key = settings.resolve_api_key()?;
    let request_json = serde_json::to_string(&json!({
        "model": model,
        "messages": messages,
        "stream": true,
    }))?;

    let cancel_handle = AiCancelHandle::new();
    let task_cancel = cancel_handle.clone();
    let mut cancel_rx = cancel_handle.subscribe();
    let (tx, rx) = mpsc::channel(128);

    tokio::spawn(async move {
        use futures_util::StreamExt;

        if task_cancel.is_cancelled() {
            return;
        }
        let parsed_url = match crate::http_client::validate_http_url_scheme(&target_url, false) {
            Ok(u) => u,
            Err(err) => {
                let clean = redact_ai_secrets(&err, api_key.as_deref());
                let _ = tx.send(AiStreamEvent::Error(clean)).await;
                return;
            }
        };
        let client = match crate::http_client::build_http_client(
            false,
            Duration::from_secs(15),
            Some(Duration::from_secs(120)),
        ) {
            Ok(c) => c,
            Err(err) => {
                let clean = redact_ai_secrets(&err.to_string(), api_key.as_deref());
                let _ = tx.send(AiStreamEvent::Error(clean)).await;
                return;
            }
        };

        let mut req = client
            .post(parsed_url)
            .header("Content-Type", "application/json")
            .body(request_json);
        if let Some(ref key) = api_key
            && !key.trim().is_empty()
        {
            req = req.header("Authorization", format!("Bearer {key}"));
        }

        let resp = match tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel_rx) => return,
            res = req.send() => res,
        } {
            Ok(r) => r,
            Err(err) => {
                let clean = redact_ai_secrets(&err.to_string(), api_key.as_deref());
                let _ = tx.send(AiStreamEvent::Error(clean)).await;
                return;
            }
        };

        if !resp.status().is_success() {
            let status_code = resp.status().as_u16();
            let mut err_buf = Vec::new();
            let mut err_stream = resp.bytes_stream();
            while let Some(chunk_res) = tokio::select! {
                biased;
                _ = wait_for_cancel(&mut cancel_rx) => return,
                item = err_stream.next() => item,
            } {
                if let Ok(c) = chunk_res {
                    let take = (8192_usize).saturating_sub(err_buf.len()).min(c.len());
                    err_buf.extend_from_slice(&c[..take]);
                    if err_buf.len() >= 8192 {
                        break;
                    }
                } else {
                    break;
                }
            }
            let body_txt = String::from_utf8_lossy(&err_buf);
            let raw_msg = if body_txt.trim().is_empty() {
                format!("HTTP {status_code}")
            } else {
                format!("HTTP {status_code}: {}", body_txt.trim())
            };
            let clean = redact_ai_secrets(&raw_msg, api_key.as_deref());
            let _ = tx.send(AiStreamEvent::Error(clean)).await;
            return;
        }

        const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
        const MAX_RESPONSE_TEXT_BYTES: usize = 16 * 1024 * 1024;

        let mut byte_stream = resp.bytes_stream();
        let mut pending_buf: Vec<u8> = Vec::with_capacity(1024);
        let mut full_text = String::new();
        let mut done_emitted = false;

        'outer: while let Some(chunk_res) = tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel_rx) => return,
            item = byte_stream.next() => item,
        } {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(err) => {
                    let clean = redact_ai_secrets(&err.to_string(), api_key.as_deref());
                    let _ = tx.send(AiStreamEvent::Error(clean)).await;
                    return;
                }
            };
            pending_buf.extend_from_slice(&chunk);
            if pending_buf.len() > MAX_SSE_LINE_BYTES && !pending_buf.contains(&b'\n') {
                let _ = tx
                    .send(AiStreamEvent::Error(
                        "AI stream line exceeded 1 MiB safety limit".into(),
                    ))
                    .await;
                return;
            }

            while let Some(nl_pos) = pending_buf.iter().position(|&b| b == b'\n') {
                let raw_line: Vec<u8> = pending_buf.drain(..=nl_pos).collect();
                if raw_line.len() > MAX_SSE_LINE_BYTES {
                    let _ = tx
                        .send(AiStreamEvent::Error(
                            "AI stream line exceeded 1 MiB safety limit".into(),
                        ))
                        .await;
                    return;
                }
                let text_line = String::from_utf8_lossy(&raw_line);
                for parsed in parse_sse_or_ndjson_events(&text_line) {
                    match parsed {
                        ParsedStreamChunk::Delta(delta) => {
                            if full_text.len().saturating_add(delta.len()) > MAX_RESPONSE_TEXT_BYTES
                            {
                                let _ = tx
                                    .send(AiStreamEvent::Error(
                                        "AI response exceeded 16 MiB safety limit".into(),
                                    ))
                                    .await;
                                return;
                            }
                            full_text.push_str(&delta);
                            let send_ok = tokio::select! {
                                biased;
                                _ = wait_for_cancel(&mut cancel_rx) => return,
                                res = tx.send(AiStreamEvent::Delta(delta)) => res.is_ok(),
                            };
                            if !send_ok {
                                return;
                            }
                        }
                        ParsedStreamChunk::ReasoningDelta(r_delta) => {
                            let send_ok = tokio::select! {
                                biased;
                                _ = wait_for_cancel(&mut cancel_rx) => return,
                                res = tx.send(AiStreamEvent::ReasoningDelta(r_delta)) => res.is_ok(),
                            };
                            if !send_ok {
                                return;
                            }
                        }
                        ParsedStreamChunk::Done => {
                            done_emitted = true;
                            let _ = tx
                                .send(AiStreamEvent::Done {
                                    full_text: full_text.clone(),
                                })
                                .await;
                            break 'outer;
                        }
                        ParsedStreamChunk::Error(err_msg) => {
                            let clean = redact_ai_secrets(&err_msg, api_key.as_deref());
                            let _ = tx.send(AiStreamEvent::Error(clean)).await;
                            return;
                        }
                        ParsedStreamChunk::Ignore => {}
                    }
                }
            }
        }

        if task_cancel.is_cancelled() {
            return;
        }
        if !done_emitted && !pending_buf.is_empty() {
            let text_line = String::from_utf8_lossy(&pending_buf);
            for parsed in parse_sse_or_ndjson_events(&text_line) {
                match parsed {
                    ParsedStreamChunk::Delta(delta) => {
                        full_text.push_str(&delta);
                        let _ = tx.send(AiStreamEvent::Delta(delta)).await;
                    }
                    ParsedStreamChunk::ReasoningDelta(r_delta) => {
                        let _ = tx.send(AiStreamEvent::ReasoningDelta(r_delta)).await;
                    }
                    ParsedStreamChunk::Done => {
                        done_emitted = true;
                        let _ = tx
                            .send(AiStreamEvent::Done {
                                full_text: full_text.clone(),
                            })
                            .await;
                        break;
                    }
                    ParsedStreamChunk::Error(err_msg) => {
                        let clean = redact_ai_secrets(&err_msg, api_key.as_deref());
                        let _ = tx.send(AiStreamEvent::Error(clean)).await;
                        return;
                    }
                    ParsedStreamChunk::Ignore => {}
                }
            }
        }
        if !done_emitted {
            let _ = tx.send(AiStreamEvent::Done { full_text }).await;
        }
    });

    Ok((rx, cancel_handle))
}
