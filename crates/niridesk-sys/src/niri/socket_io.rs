//! Bounded Unix socket connect, `peer_cred` UID verification, line framing, and `EventStream` loop.
//!
//! Shared by `socket_rpc.rs` for one-shot JSON RPC calls and the auto-reconnecting `EventStream`.
//! Does NOT interpret Niri command payloads (`socket_rpc.rs`) or event schemas (`event_stream/`).
//! Safety invariant: validates `$NIRI_SOCKET` path shape, verifies connected peer UID matches
//! `effective_uid()`, and bounds every line read without allocating past `max_bytes`.

use std::io;
use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use super::event_stream::{NiriEvent, NiriLiveState, parse_niri_event};
use super::socket_rpc::{NiriClient, unwrap_niri_envelope};
use super::{NiriError, is_valid_niri_socket_path};

pub(super) const NIRI_RPC_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const MAX_NIRI_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_NIRI_EVENT_ACK_BYTES: usize = 64 * 1024;
pub(super) const MAX_NIRI_EVENT_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Result of reading a single newline-delimited frame with a strict byte ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BoundedLineStatus {
    /// Clean EOF with zero bytes read into `buf`.
    Eof,
    /// Full line terminated by `\n` within `max_bytes`.
    Complete,
    /// Non-empty trailing fragment terminated by EOF without `\n`.
    TruncatedEof,
    /// Frame exceeded `max_bytes` before encountering `\n` or EOF.
    TooLong,
}

/// Validate `socket_path`, connect with `timeout`, and verify the connected peer runs as our UID.
pub(super) async fn connect_niri_socket(
    socket_path: &Path,
    timeout: Duration,
) -> Result<UnixStream, NiriError> {
    if !is_valid_niri_socket_path(socket_path) {
        return Err(NiriError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid NIRI_SOCKET path",
        )));
    }
    let stream = tokio::time::timeout(timeout, UnixStream::connect(socket_path))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "NIRI_SOCKET connect timed out"))??;
    // Close the lstat->connect TOCTOU window by verifying the connected peer UID matches euid.
    let peer_uid = stream
        .peer_cred()
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unable to verify NIRI_SOCKET peer uid",
            )
        })?
        .uid();
    let expected_uid = crate::fs_safe::effective_uid();
    if peer_uid != expected_uid {
        return Err(NiriError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("NIRI_SOCKET peer uid {peer_uid} does not match euid {expected_uid}"),
        )));
    }
    Ok(stream)
}

/// Read a single `\n`-delimited frame into `buf`, never allocating past `max_bytes`.
/// Callers should clear `buf` before each invocation.
pub(super) async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<BoundedLineStatus> {
    let mut total = 0_usize;
    loop {
        let (done, used) = {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                return if total == 0 {
                    Ok(BoundedLineStatus::Eof)
                } else {
                    Ok(BoundedLineStatus::TruncatedEof)
                };
            }
            let (found_nl, count) = match available.iter().position(|&b| b == b'\n') {
                Some(pos) => (true, pos + 1),
                None => (false, available.len()),
            };
            if buf.len().saturating_add(count) > max_bytes {
                return Ok(BoundedLineStatus::TooLong);
            }
            buf.extend_from_slice(&available[..count]);
            (found_nl, count)
        };
        reader.consume(used);
        total = total.saturating_add(used);
        if done {
            return Ok(BoundedLineStatus::Complete);
        }
    }
}

/// Open a dedicated `"EventStream"` socket, consume `"Handled"` (with 3s timeout and byte cap).
pub(super) async fn open_event_stream(
    socket_path: &Path,
) -> Result<BufReader<UnixStream>, NiriError> {
    let mut stream = connect_niri_socket(socket_path, NIRI_RPC_TIMEOUT).await?;
    tokio::time::timeout(NIRI_RPC_TIMEOUT, async {
        stream.write_all(b"\"EventStream\"\n").await?;
        stream.flush().await
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "NIRI_SOCKET EventStream write timed out",
        )
    })??;

    let mut reader = BufReader::new(stream);
    let mut ack_bytes = Vec::new();
    let status = tokio::time::timeout(
        NIRI_RPC_TIMEOUT,
        read_line_bounded(&mut reader, &mut ack_bytes, MAX_NIRI_EVENT_ACK_BYTES),
    )
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "NIRI_SOCKET EventStream ack timed out",
        )
    })??;
    match status {
        BoundedLineStatus::Eof => {
            return Err(NiriError::UnexpectedResponse(
                "EOF waiting for EventStream Handled".into(),
            ));
        }
        BoundedLineStatus::TruncatedEof => {
            return Err(NiriError::UnexpectedResponse(
                "incomplete EventStream Handled ack before EOF".into(),
            ));
        }
        BoundedLineStatus::TooLong => {
            return Err(NiriError::UnexpectedResponse(format!(
                "EventStream ack exceeded {MAX_NIRI_EVENT_ACK_BYTES} bytes"
            )));
        }
        BoundedLineStatus::Complete => {}
    }
    let ack = String::from_utf8(ack_bytes)
        .map_err(|_| NiriError::UnexpectedResponse("non-UTF-8 EventStream ack".into()))?;
    let ok = unwrap_niri_envelope(&ack)?;
    if ok.as_str() != Some("Handled") {
        return Err(NiriError::UnexpectedResponse(format!(
            "expected Handled ack for EventStream, got {ok}"
        )));
    }
    Ok(reader)
}

async fn both_receivers_closed(
    state_tx: &watch::Sender<NiriLiveState>,
    event_tx: &mpsc::Sender<NiriEvent>,
) {
    tokio::join!(state_tx.closed(), event_tx.closed());
}

/// Spawn an auto-reconnecting `"EventStream"` task with bounded line reads and `0.5s -> 8s` backoff.
pub(super) fn spawn_event_subscription(
    client: NiriClient,
) -> (
    watch::Receiver<NiriLiveState>,
    mpsc::Receiver<NiriEvent>,
    tokio::task::JoinHandle<()>,
) {
    let (state_tx, state_rx) = watch::channel(NiriLiveState::default());
    let (event_tx, event_rx) = mpsc::channel(256);

    let handle = tokio::spawn(async move {
        let mut backoff = Duration::from_millis(500);
        loop {
            if state_tx.is_closed() && event_tx.is_closed() {
                break;
            }

            // Resolve socket dynamically on reconnect in case Niri restarted cleanly.
            let active_client = if is_valid_niri_socket_path(client.socket_path())
                && client.socket_path().exists()
            {
                client.clone()
            } else if let Ok(fresh) = NiriClient::from_env() {
                fresh
            } else {
                client.clone()
            };

            // Carry a lease for this exact EventStream. A fallback discovery
            // may still supply general desktop data but cannot authorize a cast.
            let cast_connection = super::cast_review::CastConnection::pin(&active_client).await;
            let event_client = cast_connection
                .as_ref()
                .map_or(active_client, |lease| lease.client());
            let open_res = tokio::select! {
                biased;
                _ = both_receivers_closed(&state_tx, &event_tx) => break,
                res = event_client.open_raw_event_stream() => res,
            };

            match open_res {
                Ok(mut reader) => {
                    let mut live = NiriLiveState {
                        connected: true,
                        cast_origin: cast_connection.as_ref().map(|lease| lease.0.clone()),
                        ..NiriLiveState::default()
                    };
                    let _ = state_tx.send(live.clone());

                    let mut saw_valid_event = false;
                    let mut raw_line = Vec::new();
                    loop {
                        raw_line.clear();
                        if raw_line.capacity() > 64 * 1024 {
                            raw_line = Vec::new();
                        }
                        let read_res = tokio::select! {
                            biased;
                            _ = both_receivers_closed(&state_tx, &event_tx) => {
                                return;
                            }
                            res = read_line_bounded(
                                &mut reader,
                                &mut raw_line,
                                MAX_NIRI_EVENT_LINE_BYTES,
                            ) => res,
                        };
                        match read_res {
                            Ok(BoundedLineStatus::Eof) => {
                                tracing::warn!(
                                    "Niri EventStream reached EOF; resetting state and reconnecting"
                                );
                                break;
                            }
                            Ok(BoundedLineStatus::TruncatedEof) => {
                                // Drop incomplete trailing EOF fragments so partial frames are
                                // never mistakenly parsed as complete JSON objects.
                                tracing::debug!(
                                    "ignoring incomplete trailing EventStream fragment before EOF"
                                );
                                break;
                            }
                            Ok(BoundedLineStatus::TooLong) => {
                                tracing::warn!(
                                    max_bytes = MAX_NIRI_EVENT_LINE_BYTES,
                                    "Niri EventStream line exceeded size cap; resetting state and reconnecting"
                                );
                                break;
                            }
                            Ok(BoundedLineStatus::Complete) => {
                                let Ok(line) = std::str::from_utf8(&raw_line) else {
                                    live.invalidate_casts();
                                    let _ = state_tx.send(live.clone());
                                    tracing::debug!("ignoring non-UTF-8 Niri EventStream line");
                                    continue;
                                };
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                match parse_niri_event(trimmed) {
                                    Ok(ev) => {
                                        if !saw_valid_event {
                                            saw_valid_event = true;
                                            backoff = Duration::from_millis(500);
                                        }
                                        live.apply_event(&ev);
                                        let _ = state_tx.send(live.clone());
                                        let _ = event_tx.try_send(ev);
                                    }
                                    Err(_) => {
                                        live.invalidate_casts();
                                        let _ = state_tx.send(live.clone());
                                        tracing::debug!("ignoring malformed Niri EventStream line");
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(?err, "Niri EventStream read error; reconnecting");
                                break;
                            }
                        }
                    }

                    drop(cast_connection);
                    live.reset();
                    let _ = state_tx.send(live);
                    drop(reader);
                }
                Err(_) => {
                    // An invalid handshake can contain a full compositor
                    // event. Keep any such payload out of diagnostics.
                    tracing::debug!("waiting for NIRI_SOCKET EventStream availability");
                }
            }

            tokio::select! {
                biased;
                _ = both_receivers_closed(&state_tx, &event_tx) => break,
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(Duration::from_secs(8));
        }
    });

    (state_rx, event_rx, handle)
}
