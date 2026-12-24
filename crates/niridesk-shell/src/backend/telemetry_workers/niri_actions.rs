//! Niri compositor action dispatchers, output dimension helpers, and clipboard/idle actions
//! for `TelemetryState`.
//!
//! # Responsibilities
//! - Wraps workspace/window focus, overview toggle, dynamic cast management, workspace naming,
//!   idle inhibit signaling, and clipboard publishing/clearing.
//! - Computes dynamic primary output name, rotated pixel dimensions, and active-workspace window
//!   adjacency without any hardcoded connector names.
//!
//! # Non-Responsibilities
//! - Does NOT spawn Wayland clipboard/idle daemons or write state JSON (`wayland_and_disk.rs`).

use std::collections::HashMap;
use std::time::Duration;

use niridesk_sys::{NiriAction, NiriLiveState, NiriOutput, WorkspaceReference};
use niridesk_wayland::VirtualKeyboard;

use crate::state::UiEvent;

use super::TelemetryState;

impl TelemetryState {
    /// Return the active primary Niri output logical scale (dynamic, zero hardware hardcoding).
    pub(in crate::backend) fn primary_output_scale(&self) -> f64 {
        let primary_name = primary_output_name(&self.latest_niri_state, &self.niri_outputs);
        primary_name
            .as_deref()
            .and_then(|n| self.niri_outputs.get(n))
            .or_else(|| self.niri_outputs.values().next())
            .and_then(|out| out.logical.as_ref())
            .map(|l| l.scale)
            .filter(|s| s.is_finite() && (0.5..=4.0).contains(s))
            .unwrap_or(1.0)
    }

    /// Ask Niri compositor to reload its active KDL configuration file (`LoadConfigFile`).
    pub(in crate::backend) async fn reload_niri_config(&self) {
        if let Some(ref niri) = self.niri_client
            && let Err(err) = niri.action(NiriAction::LoadConfigFile { path: None }).await
        {
            tracing::warn!(?err, "Niri LoadConfigFile failed during desktop reload");
            let _ = self
                .ui_tx
                .send(UiEvent::NiriConfigReloadFailed(err.to_string()));
        }
    }

    pub(in crate::backend) async fn focus_workspace_id(&self, id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.focus_workspace_id(id).await;
        }
    }

    pub(in crate::backend) async fn focus_workspace_index(&self, idx: u8) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri
                .action(NiriAction::FocusWorkspace(WorkspaceReference::Index(idx)))
                .await;
        }
    }

    pub(in crate::backend) async fn step_workspace(&self, dir: i8) {
        if let Some(ref niri) = self.niri_client {
            let act = if dir < 0 {
                NiriAction::FocusWorkspaceUp
            } else {
                NiriAction::FocusWorkspaceDown
            };
            let _ = niri.action(act).await;
        }
    }

    pub(in crate::backend) async fn focus_window(&self, win_id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.focus_window(win_id).await;
        }
    }

    /// Return `true` when Niri currently tracks at least one `niridesk-studio` window across
    /// any workspace (even if `niridesk-shell` restarted and lost child PID tracking).
    pub(in crate::backend) fn has_studio_window(&self) -> bool {
        self.latest_niri_state.windows.values().any(|w| {
            w.app_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case("org.niridesk.Studio"))
        })
    }

    /// Return `true` when `win_id` belongs to a `niridesk-studio` window in Niri's live state.
    pub(in crate::backend) fn is_studio_window(&self, win_id: u64) -> bool {
        self.latest_niri_state
            .windows
            .get(&win_id)
            .and_then(|w| w.app_id.as_deref())
            .is_some_and(|id| id.eq_ignore_ascii_case("org.niridesk.Studio"))
    }

    pub(in crate::backend) async fn close_window(&self, win_id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri
                .action(NiriAction::CloseWindow { id: Some(win_id) })
                .await;
        }
    }

    pub(in crate::backend) async fn toggle_overview(&self) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.toggle_overview().await;
        }
    }

    pub(in crate::backend) async fn cast_set_window(&self, id: Option<u64>) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.set_dynamic_cast_window(id).await;
        }
    }

    pub(in crate::backend) async fn cast_set_monitor(&self, output: Option<String>) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.set_dynamic_cast_monitor(output).await;
        }
    }

    pub(in crate::backend) async fn cast_clear_target(&self) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.clear_dynamic_cast_target().await;
        }
    }

    pub(in crate::backend) async fn cast_stop(&self, session_id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.stop_cast(session_id).await;
        }
    }

    pub(in crate::backend) async fn cast_stop_all(&self, session_ids: Vec<u64>) {
        if let Some(ref niri) = self.niri_client {
            for sid in session_ids {
                let _ = niri.stop_cast(sid).await;
            }
        }
    }

    pub(in crate::backend) async fn workspace_rename(&self, name: String, workspace: Option<String>) {
        if let Some(ref niri) = self.niri_client {
            let reference = parse_workspace_ref_opt(workspace.as_deref());
            let _ = niri.set_workspace_name(name, reference).await;
        }
    }

    pub(in crate::backend) async fn workspace_clear_name(&self, workspace: Option<String>) {
        if let Some(ref niri) = self.niri_client {
            let reference = parse_workspace_ref_opt(workspace.as_deref());
            let _ = niri.unset_workspace_name(reference).await;
        }
    }

    pub(in crate::backend) fn set_idle_inhibited(&self, inhibited: bool) {
        let _ = self.inh_tx.send(inhibited);
    }

    pub(in crate::backend) fn publish_clipboard(
        &self,
        mime_type: String,
        bytes: Vec<u8>,
        auto_paste_for_app: Option<Option<String>>,
    ) {
        if let Some(ref cb) = self.clipboard_daemon {
            let _ = cb.set_clipboard(mime_type, bytes);
        }
        if let Some(focused_app) = auto_paste_for_app
            && self.allow_compositor_connect
        {
            tokio::spawn(async move {
                // Wait briefly for compositor focus to return from Omni-Ray before injecting Ctrl+V.
                tokio::time::sleep(Duration::from_millis(35)).await;
                let _ = tokio::task::spawn_blocking(move || {
                    if let Ok(mut vkbd) = VirtualKeyboard::connect() {
                        let _ = vkbd.inject_paste_for_app(focused_app.as_deref());
                    }
                })
                .await;
            });
        }
    }

    pub(in crate::backend) fn clear_clipboard(&self) {
        if let Some(ref cb) = self.clipboard_daemon {
            let _ = cb.clear_clipboard();
        }
    }

    pub(in crate::backend) fn shutdown_drop(&mut self) {
        drop(self.idle_watcher.take());
        drop(self.clipboard_daemon.take());
    }
}

fn parse_workspace_ref_opt(raw: Option<&str>) -> Option<WorkspaceReference> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(idx) = trimmed.parse::<u8>() {
        Some(WorkspaceReference::Index(idx))
    } else {
        Some(WorkspaceReference::Name(trimmed.to_string()))
    }
}

/// Return `true` when any active workspace contains at least one window.
///
/// In Niri's scrolling tiling compositor, tiled, maximized, and fullscreen windows sit flush
/// against the Rail edge so `niridesk-stage` uses this signal to smoothly drive adaptive rail fade.
pub(crate) fn has_adjacent_window_on_active_workspace(live: &NiriLiveState) -> bool {
    live.workspaces.iter().any(|ws| {
        ws.is_active
            && live
                .windows
                .values()
                .any(|w| w.workspace_id == Some(ws.id))
    })
}

pub(super) fn primary_output_name(
    live: &NiriLiveState,
    outputs: &HashMap<String, NiriOutput>,
) -> Option<String> {
    live.focused_workspace()
        .and_then(|w| w.output.clone())
        .or_else(|| outputs.keys().min().cloned())
}

pub(in crate::backend) fn primary_output_dims(
    output_name: Option<&str>,
    outputs: &HashMap<String, NiriOutput>,
) -> Option<(u32, u32)> {
    let out = output_name
        .and_then(|name| outputs.get(name))
        .or_else(|| outputs.values().next())?;
    let rotated = out.logical.as_ref().is_some_and(|l| {
        let t = l.transform.to_ascii_lowercase();
        t.contains("90") || t.contains("270")
    });
    if let Some(mode_idx) = out.current_mode
        && let Some(m) = out.modes.get(mode_idx)
        && m.width > 0
        && m.height > 0
    {
        let (w, h) = (u32::from(m.width), u32::from(m.height));
        return Some(if rotated { (h, w) } else { (w, h) });
    }
    out.logical
        .as_ref()
        .filter(|l| l.width > 0 && l.height > 0)
        .map(|l| (l.width, l.height))
}
