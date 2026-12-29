//! Pure-Rust Async SSE & NDJSON Token Streamer with Cancellation (`ai::streaming`).
//!
//! - **What this file owns**: `AiStreamEvent`, `AiCancelHandle`, endpoint URL resolution, and
//!   bounded `reqwest` + `rustls` streaming task with immediate cancel/drop abort.
//! - **Safety boundaries**: Caps single SSE line at `1 MiB`, content and reasoning at
//!   one 512 KiB message each, raw stream bytes at `32 MiB`, error body at `8 KiB`, refuses redirects and validates DNS via
//!   `build_ai_http_client`, and strips Bidi/control chars + secrets from every error message.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{mpsc, watch};

use super::config::{AiChatMessage, AiConnectionSettings, AiError};
use super::sanitize::sanitize_ai_error_text;
use super::security::{build_ai_http_client, validate_and_classify_endpoint};
use super::sse_parse::{ParsedStreamChunk, parse_sse_or_ndjson_events};

const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
// Every completed reply must fit a single durable chat record. Reasoning
// has a separate allowance and is never persisted in that record.
use crate::db::MAX_AI_MESSAGE_BYTES;
const MAX_RAW_STREAM_BYTES: usize = 32 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiStreamEvent {
    /// Incremental assistant content delta.
    Delta(String),
    /// Incremental reasoning/thinking delta (e.g. DeepSeek-R1 `reasoning_content`).
    ReasoningDelta(String),
    /// Stream completed cleanly with the concatenated assistant reply.
    Done { full_text: String },
    /// A partial reply remains visible. Do not persist it as a completed turn.
    LimitReached,
    /// Sanitized error message (any secret tokens and Bidi/control chars stripped).
    Error(String),
}

/// Handle capable of cancelling an in-flight AI streaming request immediately.
#[derive(Clone, Debug)]
pub struct AiCancelHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
}

impl Default for AiCancelHandle {
    fn default() -> Self {
        let (cancel_tx, _rx) = watch::channel(false);
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_tx,
        }
    }
}

impl AiCancelHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_tx.send_replace(true);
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

pub(super) fn resolve_chat_completions_url(
    settings: &AiConnectionSettings,
) -> Result<(String, bool, bool), AiError> {
    let (base, is_loopback) = validate_and_classify_endpoint(&settings.endpoint)?;
    // Determine whether to hit native Ollama `/api/chat` vs OpenAI `/chat/completions`:
    // - If `provider == "ollama"` AND base does NOT end with `/v1`, use `<base>/api/chat`.
    // - Otherwise use `<base>/chat/completions`.
    let use_native_ollama = settings.provider == "ollama" && !base.ends_with("/v1");
    if use_native_ollama {
        let full = if base.ends_with("/api/chat") {
            base
        } else {
            format!("{base}/api/chat")
        };
        Ok((full, is_loopback, true))
    } else {
        let full = if base.ends_with("/chat/completions") {
            base
        } else {
            format!("{base}/chat/completions")
        };
        Ok((full, is_loopback, false))
    }
}

enum LineOutcome {
    Continue,
    Done,
    Stop,
}

async fn send_ev_cancellable(
    tx: &mpsc::Sender<AiStreamEvent>,
    cancel_rx: &mut watch::Receiver<bool>,
    ev: AiStreamEvent,
) -> bool {
    tokio::select! {
        biased;
        _ = wait_for_cancel(cancel_rx) => false,
        res = tx.send(ev) => res.is_ok(),
    }
}

async fn dispatch_stream_line(
    raw_line: &[u8],
    tx: &mpsc::Sender<AiStreamEvent>,
    cancel_rx: &mut watch::Receiver<bool>,
    full_text: &mut String,
    reasoning_bytes: &mut usize,
    api_key: Option<&str>,
) -> LineOutcome {
    let text_line = String::from_utf8_lossy(raw_line);
    for parsed in parse_sse_or_ndjson_events(&text_line) {
        match parsed {
            ParsedStreamChunk::Delta(delta) => {
                let remaining = MAX_AI_MESSAGE_BYTES.saturating_sub(full_text.len());
                if delta.len() > remaining {
                    let end = delta.floor_char_boundary(remaining);
                    if end > 0
                        && !send_ev_cancellable(
                            tx,
                            cancel_rx,
                            AiStreamEvent::Delta(delta[..end].to_owned()),
                        )
                        .await
                    {
                        return LineOutcome::Stop;
                    }
                    let _ = send_ev_cancellable(tx, cancel_rx, AiStreamEvent::LimitReached).await;
                    return LineOutcome::Stop;
                }
                full_text.push_str(&delta);
                if !send_ev_cancellable(tx, cancel_rx, AiStreamEvent::Delta(delta)).await {
                    return LineOutcome::Stop;
                }
            }
            ParsedStreamChunk::ReasoningDelta(r_delta) => {
                let next = reasoning_bytes.saturating_add(r_delta.len());
                if next > MAX_AI_MESSAGE_BYTES {
                    let _ = send_ev_cancellable(tx, cancel_rx, AiStreamEvent::LimitReached).await;
                    return LineOutcome::Stop;
                }
                *reasoning_bytes = next;
                if !send_ev_cancellable(tx, cancel_rx, AiStreamEvent::ReasoningDelta(r_delta)).await
                {
                    return LineOutcome::Stop;
                }
            }
            ParsedStreamChunk::Done => {
                let _ = send_ev_cancellable(
                    tx,
                    cancel_rx,
                    AiStreamEvent::Done {
                        full_text: full_text.clone(),
                    },
                )
                .await;
                return LineOutcome::Done;
            }
            ParsedStreamChunk::Error(err_msg) => {
                let clean = sanitize_ai_error_text(&err_msg, api_key);
                let _ = send_ev_cancellable(tx, cancel_rx, AiStreamEvent::Error(clean)).await;
                return LineOutcome::Stop;
            }
            ParsedStreamChunk::Ignore => {}
        }
    }
    LineOutcome::Continue
}

/// Stream a multi-turn chat completion asynchronously using pure-Rust `reqwest` + `rustls`
/// over a `tokio::sync::mpsc` channel, returning `(receiver, cancel_handle)`.
pub fn stream_chat_completion(
    settings: &AiConnectionSettings,
    messages: Vec<AiChatMessage>,
) -> Result<(mpsc::Receiver<AiStreamEvent>, AiCancelHandle), AiError> {
    let cancel = AiCancelHandle::default();
    let rx = stream_chat_with_cancel(settings, messages, cancel.clone())?;
    Ok((rx, cancel))
}

/// Accept a cancellation handle already held by the caller. A queued send
/// can be cancelled before the worker has even scheduled the HTTP task.
pub fn stream_chat_with_cancel(
    settings: &AiConnectionSettings,
    messages: Vec<AiChatMessage>,
    cancel_handle: AiCancelHandle,
) -> Result<mpsc::Receiver<AiStreamEvent>, AiError> {
    if cancel_handle.is_cancelled() {
        let (_, rx) = mpsc::channel(1);
        return Ok(rx);
    }
    let model = settings.model.trim();
    if !AiConnectionSettings::valid_model(model) {
        return Err(AiError::InvalidConfig(
            "model name is empty, too long, or contains control/Bidi characters".into(),
        ));
    }
    if messages.is_empty() {
        return Err(AiError::InvalidConfig(
            "messages array must contain at least one message".into(),
        ));
    }

    let (target_url, is_loopback, _is_ollama_native) = resolve_chat_completions_url(settings)?;
    let api_key = settings.resolve_api_key()?;
    let request_json = serde_json::to_string(&json!({
        "model": model,
        "messages": messages,
        "stream": true,
    }))?;

    let task_cancel = cancel_handle.clone();
    let mut cancel_rx = cancel_handle.subscribe();
    let (tx, rx) = mpsc::channel(128);

    tokio::spawn(async move {
        use futures_util::StreamExt;

        if task_cancel.is_cancelled() {
            return;
        }
        let parsed_url =
            match crate::http_client::validate_http_url_scheme(&target_url, !is_loopback) {
                Ok(u) => u,
                Err(err) => {
                    let clean = sanitize_ai_error_text(&err, api_key.as_deref());
                    let _ = tx.send(AiStreamEvent::Error(clean)).await;
                    return;
                }
            };
        let client = match build_ai_http_client(is_loopback) {
            Ok(c) => c,
            Err(err) => {
                let clean = sanitize_ai_error_text(&err.to_string(), api_key.as_deref());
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
            _ = tx.closed() => return,
            res = req.send() => res,
        } {
            Ok(r) => r,
            Err(err) => {
                let clean = sanitize_ai_error_text(&err.to_string(), api_key.as_deref());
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
                _ = tx.closed() => return,
                item = err_stream.next() => item,
            } {
                if let Ok(c) = chunk_res {
                    let take = MAX_ERROR_BODY_BYTES
                        .saturating_sub(err_buf.len())
                        .min(c.len());
                    err_buf.extend_from_slice(&c[..take]);
                    if err_buf.len() >= MAX_ERROR_BODY_BYTES {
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
            let clean = sanitize_ai_error_text(&raw_msg, api_key.as_deref());
            let _ = tx.send(AiStreamEvent::Error(clean)).await;
            return;
        }

        let mut byte_stream = resp.bytes_stream();
        let mut pending_buf: Vec<u8> = Vec::with_capacity(1024);
        let mut full_text = String::new();
        let mut reasoning_bytes = 0usize;
        let mut total_raw_bytes = 0usize;
        let mut done_emitted = false;

        'outer: while let Some(chunk_res) = tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel_rx) => return,
            _ = tx.closed() => return,
            item = byte_stream.next() => item,
        } {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(err) => {
                    let clean = sanitize_ai_error_text(&err.to_string(), api_key.as_deref());
                    let _ = tx.send(AiStreamEvent::Error(clean)).await;
                    return;
                }
            };
            let next_raw = total_raw_bytes.saturating_add(chunk.len());
            if next_raw > MAX_RAW_STREAM_BYTES {
                let _ = tx
                    .send(AiStreamEvent::Error(
                        "AI raw stream exceeded 32 MiB safety limit".into(),
                    ))
                    .await;
                return;
            }
            total_raw_bytes = next_raw;

            let incoming_before_nl = chunk
                .iter()
                .position(|&b| b == b'\n')
                .unwrap_or(chunk.len());
            if pending_buf.len().saturating_add(incoming_before_nl) > MAX_SSE_LINE_BYTES {
                let _ = tx
                    .send(AiStreamEvent::Error(
                        "AI stream line exceeded 1 MiB safety limit".into(),
                    ))
                    .await;
                return;
            }
            pending_buf.extend_from_slice(&chunk);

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
                match dispatch_stream_line(
                    &raw_line,
                    &tx,
                    &mut cancel_rx,
                    &mut full_text,
                    &mut reasoning_bytes,
                    api_key.as_deref(),
                )
                .await
                {
                    LineOutcome::Continue => {}
                    LineOutcome::Done => {
                        done_emitted = true;
                        break 'outer;
                    }
                    LineOutcome::Stop => return,
                }
            }
            if pending_buf.len() > MAX_SSE_LINE_BYTES {
                let _ = tx
                    .send(AiStreamEvent::Error(
                        "AI stream line exceeded 1 MiB safety limit".into(),
                    ))
                    .await;
                return;
            }
        }

        if task_cancel.is_cancelled() {
            return;
        }
        if !done_emitted && !pending_buf.is_empty() {
            match dispatch_stream_line(
                &pending_buf,
                &tx,
                &mut cancel_rx,
                &mut full_text,
                &mut reasoning_bytes,
                api_key.as_deref(),
            )
            .await
            {
                LineOutcome::Continue => {}
                LineOutcome::Done => done_emitted = true,
                LineOutcome::Stop => return,
            }
        }
        if !done_emitted {
            let _ =
                send_ev_cancellable(&tx, &mut cancel_rx, AiStreamEvent::Done { full_text }).await;
        }
    });

    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn oversize_delta_retains_only_valid_utf8_and_never_emits_done() {
        let (tx, mut rx) = mpsc::channel(4);
        let cancel = AiCancelHandle::default();
        let mut text = "a".repeat(MAX_AI_MESSAGE_BYTES - 3);
        let mut reasoning = 0;
        let event = r#"data: {"choices":[{"delta":{"content":"猫猫"}}]}"#;
        let result = dispatch_stream_line(
            event.as_bytes(),
            &tx,
            &mut cancel.subscribe(),
            &mut text,
            &mut reasoning,
            None,
        )
        .await;
        assert!(matches!(result, LineOutcome::Stop));
        assert_eq!(rx.try_recv().unwrap(), AiStreamEvent::Delta("猫".into()));
        assert_eq!(rx.try_recv().unwrap(), AiStreamEvent::LimitReached);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn cancellation_before_scheduling_skips_profile_and_transport() {
        let cancel = AiCancelHandle::default();
        cancel.cancel();
        assert!(*cancel.subscribe().borrow());
        let mut rx =
            stream_chat_with_cancel(&AiConnectionSettings::default(), vec![], cancel).unwrap();
        assert!(rx.recv().await.is_none());
        let msg = AiChatMessage {
            role: "user".into(),
            content: "private-draft".into(),
        };
        assert!(!format!("{msg:?}").contains("private-draft"));
    }
}
