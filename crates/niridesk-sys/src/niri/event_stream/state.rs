//! Incremental in-memory `NiriLiveState` tracker driven by `NiriEvent` deltas.
//!
//! Preserves Niri 26.04 multi-output workspace activation, single-window focus consistency,
//! deterministic screencast tracking (`casts` keyed strictly by `stream_id`, while
//! `stoppable_session_ids` emits deduplicated `PipeWire` `session_id`s), and scrolling
//! column pips for Spatial Rail.
//! Does NOT own JSON parsing (`parser.rs`) or socket reconnect/backoff (`socket_rpc.rs`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::super::models::{NiriCast, NiriCastKind, NiriKeyboardLayouts, NiriWindow, NiriWorkspace};
use super::events::NiriEvent;

/// 2D spatial minimap summary for a workspace pill in Spatial Rail.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceColumnPips {
    pub total_columns: usize,
    /// 1-based active/focused column index in the scrolling strip.
    pub focused_column: Option<usize>,
}

/// Incrementally maintained Niri compositor state driven by `"EventStream"`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NiriLiveState {
    pub connected: bool,
    pub workspaces: Vec<NiriWorkspace>,
    pub windows: HashMap<u64, NiriWindow>,
    pub focused_window_id: Option<u64>,
    pub keyboard_layouts: NiriKeyboardLayouts,
    pub overview_open: bool,
    pub last_config_failed: bool,
    /// Active screencast streams keyed strictly by `stream_id` (matching `CastStopped`).
    pub casts: HashMap<u64, NiriCast>,
    /// Only the live, pinned EventStream grants a basis for action.
    pub cast_origin: Option<crate::niri::cast_review::CastOrigin>,
}

impl NiriLiveState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Return all tracked screencast streams sorted deterministically by `(session_id, stream_id)`.
    pub fn casts_sorted(&self) -> Vec<&NiriCast> {
        let mut list: Vec<&NiriCast> = self.casts.values().collect();
        list.sort_by_key(|c| (c.session_id, c.stream_id));
        list
    }

    /// Return the count of currently active screencast streams.
    pub fn active_cast_count(&self) -> usize {
        self.casts.values().filter(|c| c.is_active).count()
    }

    /// Return `true` when at least one active screencast accepts dynamic target switching.
    pub fn has_dynamic_cast(&self) -> bool {
        self.casts
            .values()
            .any(|c| c.is_active && c.is_dynamic_target)
    }

    /// Return deduplicated sorted `session_id`s for active stoppable `PipeWire` screencast sessions.
    /// Inactive streams and read-only `WlrScreencopy` streams are excluded because Niri only stops
    /// active `PipeWire` casts.
    pub fn stoppable_session_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .casts
            .values()
            .filter(|c| c.is_active && c.kind == NiriCastKind::PipeWire)
            .map(|c| c.session_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub fn focused_window(&self) -> Option<&NiriWindow> {
        self.focused_window_id
            .and_then(|id| self.windows.get(&id))
            .or_else(|| self.windows.values().find(|w| w.is_focused))
    }

    pub fn focused_workspace(&self) -> Option<&NiriWorkspace> {
        self.workspaces
            .iter()
            .find(|ws| ws.is_focused)
            .or_else(|| self.workspaces.iter().find(|ws| ws.is_active))
    }

    /// Compute horizontal column count and 1-based focused column index on `workspace_id`
    /// using `pos_in_scrolling_layout` for Spatial Rail's spatial pips.
    pub fn workspace_column_pips(&self, workspace_id: u64) -> WorkspaceColumnPips {
        let mut max_col = 0_usize;
        let mut focused_col = None;
        let ws_active_win = self
            .workspaces
            .iter()
            .find(|w| w.id == workspace_id)
            .and_then(|w| w.active_window_id);

        for win in self.windows.values() {
            if win.workspace_id != Some(workspace_id) {
                continue;
            }
            if let Some([col, _row]) = win.layout.pos_in_scrolling_layout {
                if col > max_col {
                    max_col = col;
                }
                if win.is_focused || Some(win.id) == ws_active_win {
                    focused_col = Some(col);
                }
            }
        }

        WorkspaceColumnPips {
            total_columns: max_col,
            focused_column: focused_col,
        }
    }

    /// Apply a single `NiriEvent` delta while preserving Niri 26.04 focus & multi-output invariants.
    pub fn apply_event(&mut self, event: &NiriEvent) {
        match event {
            NiriEvent::WorkspacesChanged { workspaces } => {
                let mut sorted = workspaces.clone();
                sorted.sort_by(|a, b| a.output.cmp(&b.output).then_with(|| a.idx.cmp(&b.idx)));
                self.workspaces = sorted;
            }
            NiriEvent::WorkspaceActivated { id, focused } => {
                let Some(target_output) = self
                    .workspaces
                    .iter()
                    .find(|w| w.id == *id)
                    .map(|w| w.output.clone())
                else {
                    return;
                };
                for ws in &mut self.workspaces {
                    if ws.output == target_output {
                        ws.is_active = ws.id == *id;
                    }
                    if *focused {
                        ws.is_focused = ws.id == *id;
                    }
                }
            }
            NiriEvent::WorkspaceActiveWindowChanged {
                workspace_id,
                active_window_id,
            } => {
                if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == *workspace_id) {
                    ws.active_window_id = *active_window_id;
                }
            }
            NiriEvent::WorkspaceUrgencyChanged { id, urgent } => {
                if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == *id) {
                    ws.is_urgent = *urgent;
                }
            }
            NiriEvent::WindowsChanged { windows } => {
                self.windows.clear();
                self.focused_window_id = None;
                for win in windows {
                    if win.is_focused {
                        self.focused_window_id = Some(win.id);
                    }
                    let mut clean = win.clone();
                    clean.layout.sanitize_non_finite();
                    self.windows.insert(clean.id, clean);
                }
            }
            NiriEvent::WindowOpenedOrChanged { window } => {
                if window.is_focused {
                    for existing in self.windows.values_mut() {
                        existing.is_focused = false;
                    }
                    self.focused_window_id = Some(window.id);
                } else if self.focused_window_id == Some(window.id) {
                    self.focused_window_id = None;
                }
                let mut clean = window.clone();
                clean.layout.sanitize_non_finite();
                self.windows.insert(clean.id, clean);
            }
            NiriEvent::WindowClosed { id } => {
                self.windows.remove(id);
                if self.focused_window_id == Some(*id) {
                    self.focused_window_id = None;
                }
                for ws in &mut self.workspaces {
                    if ws.active_window_id == Some(*id) {
                        ws.active_window_id = None;
                    }
                }
            }
            NiriEvent::WindowFocusChanged { id } => {
                self.focused_window_id = *id;
                for win in self.windows.values_mut() {
                    win.is_focused = Some(win.id) == *id;
                }
            }
            NiriEvent::WindowFocusTimestampChanged {
                id,
                focus_timestamp,
            } => {
                if let Some(win) = self.windows.get_mut(id) {
                    win.focus_timestamp = *focus_timestamp;
                }
            }
            NiriEvent::WindowUrgencyChanged { id, urgent } => {
                if let Some(win) = self.windows.get_mut(id) {
                    win.is_urgent = *urgent;
                }
            }
            NiriEvent::WindowLayoutsChanged { changes } => {
                for (id, layout) in changes {
                    if let Some(win) = self.windows.get_mut(id) {
                        let mut clean = layout.clone();
                        clean.sanitize_non_finite();
                        win.layout = clean;
                    }
                }
            }
            NiriEvent::KeyboardLayoutsChanged { keyboard_layouts } => {
                self.keyboard_layouts = keyboard_layouts.clone();
            }
            NiriEvent::KeyboardLayoutSwitched { idx } => {
                self.keyboard_layouts.current_idx = *idx;
            }
            NiriEvent::OverviewOpenedOrClosed { is_open } => {
                self.overview_open = *is_open;
            }
            NiriEvent::ConfigLoaded { failed } => {
                self.last_config_failed = *failed;
            }
            // Keyed strictly by `stream_id` to match `CastStopped` wire semantics.
            NiriEvent::CastsChanged { casts } => {
                self.casts.clear();
                for cast in casts {
                    self.casts.insert(cast.stream_id, cast.clone());
                }
                if let Some(source) = &mut self.cast_origin {
                    source.initial(self.casts.len() == casts.len() && casts.len() <= 128);
                }
            }
            NiriEvent::CastStartedOrChanged { cast } => {
                self.casts.insert(cast.stream_id, cast.clone());
                if self.casts.len() > 128 {
                    self.invalidate_casts();
                }
            }
            NiriEvent::CastStopped { stream_id } => {
                self.casts.remove(stream_id);
            }
            NiriEvent::Unknown(value)
                if value
                    .as_object()
                    .is_some_and(|fields| fields.keys().any(|name| name.starts_with("Cast"))) =>
            {
                self.invalidate_casts()
            }
            NiriEvent::OutputsChanged
            | NiriEvent::ScreenshotCaptured { .. }
            | NiriEvent::Unknown(_) => {}
        }
    }
}
