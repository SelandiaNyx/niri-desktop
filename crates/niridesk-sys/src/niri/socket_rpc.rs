//! Async `$NIRI_SOCKET` JSON RPC client (`NiriClient`) and auto-reconnecting event stream.
//!
//! Communicates over Niri Unix domain socket using newline-delimited JSON envelopes.
//! Does NOT parse KDL files or manage backup snapshots.
//! Safety invariant: all socket calls respect timeouts and clean EOF handling without panicking.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use super::actions::{NiriAction, NiriOutputAction};
use super::event_stream::{NiriEvent, NiriLiveState, parse_niri_event};
use super::models::{
    NiriCast, NiriKeyboardLayouts, NiriLayerSurface, NiriOutput, NiriOverviewState, NiriWindow,
    NiriWorkspace, WorkspaceReference,
};
use super::{NiriError, resolve_niri_socket};


/// Unwrap a raw `$NIRI_SOCKET` `{"Ok": ...}` / `{"Err": "..."}` envelope line.
pub fn unwrap_niri_envelope(line: &str) -> Result<Value, NiriError> {
    let raw: Value = serde_json::from_str(line.trim())?;
    let Some(obj) = raw.as_object() else {
        return Err(NiriError::UnexpectedResponse(line.trim().to_string()));
    };
    if let Some(err) = obj.get("Err") {
        let msg = err
            .as_str()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| err.to_string());
        return Err(NiriError::Compositor(msg));
    }
    if let Some(ok) = obj.get("Ok") {
        return Ok(ok.clone());
    }
    Err(NiriError::UnexpectedResponse(line.trim().to_string()))
}

/// Async client for Niri `26.04` native `$NIRI_SOCKET`.
#[derive(Debug, Clone)]
pub struct NiriClient {
    socket_path: PathBuf,
}

impl NiriClient {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
        }
    }

    pub fn from_env() -> Result<Self, NiriError> {
        Ok(Self::new(resolve_niri_socket()?))
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Send a raw JSON request value and return the unwrapped `"Ok"` payload (bounded by 3s I/O timeout).
    pub async fn request_raw(&self, request: &Value) -> Result<Value, NiriError> {
        const NIRI_RPC_TIMEOUT: Duration = Duration::from_secs(3);
        const MAX_NIRI_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
        let mut stream = tokio::time::timeout(NIRI_RPC_TIMEOUT, UnixStream::connect(&self.socket_path))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "NIRI_SOCKET connect timed out"))??;
        let mut payload = serde_json::to_vec(request)?;
        payload.push(b'\n');
        tokio::time::timeout(NIRI_RPC_TIMEOUT, async {
            stream.write_all(&payload).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "NIRI_SOCKET write timed out"))??;

        let mut reader = BufReader::new(stream).take((MAX_NIRI_RESPONSE_BYTES + 1) as u64);
        let mut raw_line = Vec::new();
        let n = tokio::time::timeout(NIRI_RPC_TIMEOUT, reader.read_until(b'\n', &mut raw_line))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "NIRI_SOCKET read timed out"))??;
        if n == 0 {
            return Err(NiriError::UnexpectedResponse("EOF on NIRI_SOCKET".into()));
        }
        if raw_line.len() > MAX_NIRI_RESPONSE_BYTES {
            return Err(NiriError::UnexpectedResponse(format!(
                "NIRI_SOCKET response exceeded {MAX_NIRI_RESPONSE_BYTES} bytes"
            )));
        }
        let line = String::from_utf8(raw_line).map_err(|_| {
            NiriError::UnexpectedResponse("non-UTF-8 response on NIRI_SOCKET".into())
        })?;
        unwrap_niri_envelope(&line)
    }

    fn extract_variant(ok: Value, variant: &str) -> Result<Value, NiriError> {
        if let Value::Object(mut map) = ok
            && let Some(inner) = map.remove(variant)
        {
            return Ok(inner);
        }
        Err(NiriError::UnexpectedResponse(format!(
            "missing variant '{variant}'"
        )))
    }

    /// Query `"Version"` -> e.g. `"26.04 (8ed0da4)"`.
    pub async fn version(&self) -> Result<String, NiriError> {
        let ok = self.request_raw(&json!("Version")).await?;
        let inner = Self::extract_variant(ok, "Version")?;
        Ok(serde_json::from_value(inner)?)
    }

    /// Query `"Outputs"` -> `HashMap<String, NiriOutput>`.
    pub async fn outputs(&self) -> Result<HashMap<String, NiriOutput>, NiriError> {
        let ok = self.request_raw(&json!("Outputs")).await?;
        let inner = Self::extract_variant(ok, "Outputs")?;
        Ok(serde_json::from_value(inner)?)
    }

    /// Query `"Workspaces"` sorted deterministically by `(output, idx)`.
    pub async fn workspaces(&self) -> Result<Vec<NiriWorkspace>, NiriError> {
        let ok = self.request_raw(&json!("Workspaces")).await?;
        let inner = Self::extract_variant(ok, "Workspaces")?;
        let mut list: Vec<NiriWorkspace> = serde_json::from_value(inner)?;
        list.sort_by(|a, b| a.output.cmp(&b.output).then_with(|| a.idx.cmp(&b.idx)));
        Ok(list)
    }

    /// Query `"Windows"`.
    pub async fn windows(&self) -> Result<Vec<NiriWindow>, NiriError> {
        let ok = self.request_raw(&json!("Windows")).await?;
        let inner = Self::extract_variant(ok, "Windows")?;
        Ok(serde_json::from_value(inner)?)
    }

    /// Query `"FocusedWindow"`.
    pub async fn focused_window(&self) -> Result<Option<NiriWindow>, NiriError> {
        let ok = self.request_raw(&json!("FocusedWindow")).await?;
        let inner = Self::extract_variant(ok, "FocusedWindow")?;
        Ok(serde_json::from_value(inner)?)
    }

    /// Query `"KeyboardLayouts"`.
    pub async fn keyboard_layouts(&self) -> Result<NiriKeyboardLayouts, NiriError> {
        let ok = self.request_raw(&json!("KeyboardLayouts")).await?;
        let inner = Self::extract_variant(ok, "KeyboardLayouts")?;
        Ok(serde_json::from_value(inner)?)
    }

    /// Query `"OverviewState"`.
    pub async fn overview_state(&self) -> Result<NiriOverviewState, NiriError> {
        let ok = self.request_raw(&json!("OverviewState")).await?;
        let inner = Self::extract_variant(ok, "OverviewState")?;
        Ok(serde_json::from_value(inner)?)
    }

    /// Query `"Layers"`.
    pub async fn layers(&self) -> Result<Vec<NiriLayerSurface>, NiriError> {
        let ok = self.request_raw(&json!("Layers")).await?;
        let inner = Self::extract_variant(ok, "Layers")?;
        Ok(serde_json::from_value(inner)?)
    }

    /// Query active screencast streams (`"Casts"`) sorted deterministically by `(session_id, stream_id)`.
    pub async fn casts(&self) -> Result<Vec<NiriCast>, NiriError> {
        let ok = self.request_raw(&json!("Casts")).await?;
        let inner = Self::extract_variant(ok, "Casts")?;
        let mut list: Vec<NiriCast> = serde_json::from_value(inner)?;
        list.sort_by_key(|c| (c.session_id, c.stream_id));
        Ok(list)
    }

    pub async fn set_dynamic_cast_window(&self, id: Option<u64>) -> Result<(), NiriError> {
        self.action(NiriAction::SetDynamicCastWindow { id }).await
    }

    pub async fn set_dynamic_cast_monitor(&self, output: Option<String>) -> Result<(), NiriError> {
        self.action(NiriAction::SetDynamicCastMonitor { output })
            .await
    }

    pub async fn clear_dynamic_cast_target(&self) -> Result<(), NiriError> {
        self.action(NiriAction::ClearDynamicCastTarget).await
    }

    pub async fn stop_cast(&self, session_id: u64) -> Result<(), NiriError> {
        self.action(NiriAction::StopCast { session_id }).await
    }

    pub async fn set_workspace_name(
        &self,
        name: impl Into<String>,
        reference: Option<WorkspaceReference>,
    ) -> Result<(), NiriError> {
        self.action(NiriAction::SetWorkspaceName {
            name: name.into(),
            reference,
        })
        .await
    }

    pub async fn unset_workspace_name(
        &self,
        reference: Option<WorkspaceReference>,
    ) -> Result<(), NiriError> {
        self.action(NiriAction::UnsetWorkspaceName { reference })
            .await
    }

    /// Invoke interactive `"PickColor"` on `$NIRI_SOCKET` and return `(r, g, b)` in `0..=255`,
    /// or `None` if the user cancelled color picking.
    pub async fn pick_color(&self) -> Result<Option<(u8, u8, u8)>, NiriError> {
        let ok = self.request_raw(&json!("PickColor")).await?;
        let inner = Self::extract_variant(ok, "PickedColor")?;
        if inner.is_null() {
            return Ok(None);
        }
        if let Some(rgb) = inner.get("rgb").and_then(Value::as_array)
            && rgb.len() == 3
        {
            let to_u8 = |v: &Value| -> u8 {
                let f = v.as_f64().unwrap_or(0.0);
                if f <= 1.0 {
                    (f.clamp(0.0, 1.0) * 255.0).round() as u8
                } else {
                    f.round().clamp(0.0, 255.0) as u8
                }
            };
            return Ok(Some((to_u8(&rgb[0]), to_u8(&rgb[1]), to_u8(&rgb[2]))));
        }
        Ok(None)
    }

    /// Dispatch a compositor `NiriAction` (verifying `"Handled"` acknowledgement).
    pub async fn action(&self, action: NiriAction) -> Result<(), NiriError> {
        let ok = self.request_raw(&action.to_wire_json()).await?;
        if ok.as_str() == Some("Handled") {
            return Ok(());
        }
        Err(NiriError::UnexpectedResponse(ok.to_string()))
    }

    /// Dispatch a live `"Output"` configuration change (`Scale`, `Mode`, `Vrr`, `Transform`, `Position`, `On`/`Off`).
    pub async fn output_action(
        &self,
        output: &str,
        action: NiriOutputAction,
    ) -> Result<String, NiriError> {
        let ok = self.request_raw(&action.to_wire_json(output)).await?;
        if let Some(s) = ok.as_str() {
            return Ok(s.to_string());
        }
        let inner = Self::extract_variant(ok, "OutputConfigChanged")?;
        Ok(inner
            .as_str()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| inner.to_string()))
    }

    pub async fn focus_workspace_index(&self, idx: u8) -> Result<(), NiriError> {
        self.action(NiriAction::FocusWorkspace(WorkspaceReference::Index(idx)))
            .await
    }

    pub async fn focus_workspace_id(&self, id: u64) -> Result<(), NiriError> {
        self.action(NiriAction::FocusWorkspace(WorkspaceReference::Id(id)))
            .await
    }

    pub async fn focus_window(&self, id: u64) -> Result<(), NiriError> {
        self.action(NiriAction::FocusWindow { id }).await
    }

    pub async fn set_monitors_powered(&self, powered_on: bool) -> Result<(), NiriError> {
        if powered_on {
            self.action(NiriAction::PowerOnMonitors).await
        } else {
            self.action(NiriAction::PowerOffMonitors).await
        }
    }

    pub async fn toggle_overview(&self) -> Result<(), NiriError> {
        self.action(NiriAction::ToggleOverview).await
    }

    pub async fn set_output_vrr(
        &self,
        output: &str,
        enabled: bool,
        on_demand: bool,
    ) -> Result<String, NiriError> {
        self.output_action(
            output,
            NiriOutputAction::Vrr {
                vrr: enabled,
                on_demand,
            },
        )
        .await
    }

    /// Open a dedicated `"EventStream"` socket, consume `"Handled"` (with 3s timeout), and return a line reader.
    pub async fn open_raw_event_stream(
        &self,
    ) -> Result<BufReader<UnixStream>, NiriError> {
        const NIRI_RPC_TIMEOUT: Duration = Duration::from_secs(3);
        let mut stream = tokio::time::timeout(NIRI_RPC_TIMEOUT, UnixStream::connect(&self.socket_path))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "NIRI_SOCKET connect timed out"))??;
        tokio::time::timeout(NIRI_RPC_TIMEOUT, async {
            stream.write_all(b"\"EventStream\"\n").await?;
            stream.flush().await
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "NIRI_SOCKET EventStream write timed out"))??;

        let mut reader = BufReader::new(stream);
        let mut ack = String::new();
        let n = tokio::time::timeout(NIRI_RPC_TIMEOUT, reader.read_line(&mut ack))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "NIRI_SOCKET EventStream ack timed out"))??;
        if n == 0 {
            return Err(NiriError::UnexpectedResponse(
                "EOF waiting for EventStream Handled".into(),
            ));
        }
        let ok = unwrap_niri_envelope(&ack)?;
        if ok.as_str() != Some("Handled") {
            return Err(NiriError::UnexpectedResponse(format!(
                "expected Handled ack for EventStream, got {ok}"
            )));
        }
        Ok(reader)
    }

    /// Spawn an auto-reconnecting background `"EventStream"` task that maintains a live
    /// `NiriLiveState` watch channel and forwards individual `NiriEvent` deltas.
    /// Wipes cached state and line buffers clean on socket EOF, backs off exponentially
    /// (`0.5s` -> `8s`), and exits immediately once all receivers are dropped.
    pub fn subscribe_events(
        &self,
    ) -> (
        watch::Receiver<NiriLiveState>,
        mpsc::Receiver<NiriEvent>,
        tokio::task::JoinHandle<()>,
    ) {
        let (state_tx, state_rx) = watch::channel(NiriLiveState::default());
        let (event_tx, event_rx) = mpsc::channel(256);
        let client = self.clone();

        async fn both_receivers_closed(
            state_tx: &watch::Sender<NiriLiveState>,
            event_tx: &mpsc::Sender<NiriEvent>,
        ) {
            tokio::join!(state_tx.closed(), event_tx.closed());
        }

        let handle = tokio::spawn(async move {
            let mut backoff = Duration::from_millis(500);
            loop {
                if state_tx.is_closed() && event_tx.is_closed() {
                    break;
                }

                // Resolve socket dynamically on reconnect in case Niri restarted cleanly.
                let active_client = if client.socket_path.exists() {
                    client.clone()
                } else if let Ok(fresh) = Self::from_env() {
                    fresh
                } else {
                    client.clone()
                };

                let open_res = tokio::select! {
                    biased;
                    _ = both_receivers_closed(&state_tx, &event_tx) => break,
                    res = active_client.open_raw_event_stream() => res,
                };

                match open_res {
                    Ok(mut reader) => {
                        let mut live = NiriLiveState {
                            connected: true,
                            ..NiriLiveState::default()
                        };
                        let _ = state_tx.send(live.clone());

                        let mut saw_valid_event = false;
                        let mut line = String::new();
                        loop {
                            line.clear();
                            if line.capacity() > 64 * 1024 {
                                line = String::new();
                            }
                            let read_res = tokio::select! {
                                biased;
                                _ = both_receivers_closed(&state_tx, &event_tx) => {
                                    return;
                                }
                                res = reader.read_line(&mut line) => res,
                            };
                            match read_res {
                                Ok(0) => {
                                    tracing::warn!("Niri EventStream reached EOF; resetting state and reconnecting");
                                    break;
                                }
                                Ok(_) => {
                                    // Drop incomplete trailing EOF lines that lack a newline terminator so partial
                                    // frames are never mistakenly parsed as complete JSON objects.
                                    if !line.ends_with('\n') {
                                        tracing::debug!("ignoring incomplete trailing EventStream fragment before EOF");
                                        continue;
                                    }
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
                                        Err(err) => {
                                            tracing::debug!(?err, "ignoring malformed Niri EventStream line");
                                        }
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(?err, "Niri EventStream read error; reconnecting");
                                    break;
                                }
                            }
                        }

                        live.reset();
                        let _ = state_tx.send(live);
                        drop(reader);
                    }
                    Err(err) => {
                        tracing::debug!(?err, "waiting for NIRI_SOCKET EventStream availability");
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
}

