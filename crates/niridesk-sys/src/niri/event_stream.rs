//! Niri IPC `EventStream` parser and in-memory `NiriLiveState` tracker.
//!
//! Parses streaming Niri JSON events (`WorkspacesChanged`, `WindowsChanged`, `CastsChanged`, etc.),
//! tracks live focus/workspace column pips/screencasts, and silently maps unknown events to `NiriEvent::Unknown`.
//! Does NOT own Unix socket transport (`socket_rpc.rs`) or KDL persistence (`kdl_snapshot.rs`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::models::{
    NiriCast, NiriCastKind, NiriKeyboardLayouts, NiriTimestamp, NiriWindow, NiriWindowLayout,
    NiriWorkspace,
};

/// Event variants emitted by Niri 26.04 `"EventStream"`, with forward-compatible `Unknown` fallback.
#[derive(Debug, Clone, PartialEq)]
pub enum NiriEvent {
    WorkspacesChanged {
        workspaces: Vec<NiriWorkspace>,
    },
    WorkspaceActivated {
        id: u64,
        focused: bool,
    },
    WorkspaceActiveWindowChanged {
        workspace_id: u64,
        active_window_id: Option<u64>,
    },
    WorkspaceUrgencyChanged {
        id: u64,
        urgent: bool,
    },
    WindowsChanged {
        windows: Vec<NiriWindow>,
    },
    WindowOpenedOrChanged {
        window: NiriWindow,
    },
    WindowClosed {
        id: u64,
    },
    WindowFocusChanged {
        id: Option<u64>,
    },
    WindowFocusTimestampChanged {
        id: u64,
        focus_timestamp: Option<NiriTimestamp>,
    },
    WindowUrgencyChanged {
        id: u64,
        urgent: bool,
    },
    WindowLayoutsChanged {
        changes: Vec<(u64, NiriWindowLayout)>,
    },
    KeyboardLayoutsChanged {
        keyboard_layouts: NiriKeyboardLayouts,
    },
    KeyboardLayoutSwitched {
        idx: u8,
    },
    OverviewOpenedOrClosed {
        is_open: bool,
    },
    OutputsChanged,
    ConfigLoaded {
        failed: bool,
    },
    ScreenshotCaptured {
        path: Option<String>,
    },
    /// Full replacement of active screencast streams from Niri 26.04 `EventStream`.
    CastsChanged {
        casts: Vec<NiriCast>,
    },
    /// Single screencast stream inserted or updated (keyed by `stream_id`).
    CastStartedOrChanged {
        cast: NiriCast,
    },
    /// Single screencast stream stopped (carries `stream_id`, NOT `session_id`).
    CastStopped {
        stream_id: u64,
    },
    /// Unknown or future Niri 26.x EventStream variant ignored safely without breaking the stream.
    Unknown(Value),
}

/// Parse a single newline-delimited JSON event line from Niri `"EventStream"`.
/// Unknown variants never fail deserialization; they map cleanly to `NiriEvent::Unknown`.
pub fn parse_niri_event(line: &str) -> Result<NiriEvent, serde_json::Error> {
    let val: Value = serde_json::from_str(line)?;
    if let Some(s) = val.as_str() {
        if s == "OutputsChanged" {
            return Ok(NiriEvent::OutputsChanged);
        }
        return Ok(NiriEvent::Unknown(val));
    }

    let Some(obj) = val.as_object() else {
        return Ok(NiriEvent::Unknown(val));
    };
    if obj.len() != 1 {
        return Ok(NiriEvent::Unknown(val));
    }
    let Some((variant, payload)) = obj.iter().next() else {
        return Ok(NiriEvent::Unknown(val));
    };

    let parsed = match variant.as_str() {
        "WorkspacesChanged" => {
            #[derive(Deserialize)]
            struct P {
                workspaces: Vec<NiriWorkspace>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WorkspacesChanged {
                    workspaces: p.workspaces,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WorkspaceActivated" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                focused: bool,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WorkspaceActivated {
                    id: p.id,
                    focused: p.focused,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WorkspaceActiveWindowChanged" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: u64,
                active_window_id: Option<u64>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WorkspaceActiveWindowChanged {
                    workspace_id: p.workspace_id,
                    active_window_id: p.active_window_id,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WorkspaceUrgencyChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                urgent: bool,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WorkspaceUrgencyChanged {
                    id: p.id,
                    urgent: p.urgent,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WindowsChanged" => {
            #[derive(Deserialize)]
            struct P {
                windows: Vec<NiriWindow>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WindowsChanged { windows: p.windows })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WindowOpenedOrChanged" => {
            #[derive(Deserialize)]
            struct P {
                window: NiriWindow,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WindowOpenedOrChanged { window: p.window })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WindowClosed" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WindowClosed { id: p.id })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WindowFocusChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: Option<u64>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WindowFocusChanged { id: p.id })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WindowFocusTimestampChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                focus_timestamp: Option<NiriTimestamp>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WindowFocusTimestampChanged {
                    id: p.id,
                    focus_timestamp: p.focus_timestamp,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WindowUrgencyChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                urgent: bool,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WindowUrgencyChanged {
                    id: p.id,
                    urgent: p.urgent,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "WindowLayoutsChanged" => {
            #[derive(Deserialize)]
            struct P {
                changes: Vec<(u64, NiriWindowLayout)>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::WindowLayoutsChanged {
                    changes: p.changes,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "KeyboardLayoutsChanged" => {
            #[derive(Deserialize)]
            struct P {
                keyboard_layouts: NiriKeyboardLayouts,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::KeyboardLayoutsChanged {
                    keyboard_layouts: p.keyboard_layouts,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "KeyboardLayoutSwitched" => {
            #[derive(Deserialize)]
            struct P {
                idx: u8,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::KeyboardLayoutSwitched { idx: p.idx })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "OverviewOpenedOrClosed" => {
            #[derive(Deserialize)]
            struct P {
                is_open: bool,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::OverviewOpenedOrClosed {
                    is_open: p.is_open,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "OutputsChanged" => NiriEvent::OutputsChanged,
        "ConfigLoaded" => {
            #[derive(Deserialize)]
            struct P {
                failed: bool,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::ConfigLoaded { failed: p.failed })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "ScreenshotCaptured" => {
            #[derive(Deserialize)]
            struct P {
                path: Option<String>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::ScreenshotCaptured { path: p.path })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "CastsChanged" => {
            #[derive(Deserialize)]
            struct P {
                casts: Vec<NiriCast>,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::CastsChanged { casts: p.casts })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "CastStartedOrChanged" => {
            #[derive(Deserialize)]
            struct P {
                cast: NiriCast,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::CastStartedOrChanged { cast: p.cast })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        "CastStopped" => {
            #[derive(Deserialize)]
            struct P {
                stream_id: u64,
            }
            serde_json::from_value::<P>(payload.clone())
                .map(|p| NiriEvent::CastStopped {
                    stream_id: p.stream_id,
                })
                .unwrap_or_else(|_| NiriEvent::Unknown(val))
        }
        _ => NiriEvent::Unknown(val),
    };

    Ok(parsed)
}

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

    /// Return `true` when at least one tracked screencast accepts dynamic target switching.
    pub fn has_dynamic_cast(&self) -> bool {
        self.casts.values().any(|c| c.is_dynamic_target)
    }

    /// Return deduplicated sorted `session_id`s for stoppable `PipeWire` screencast sessions.
    /// `WlrScreencopy` streams are read-only and excluded because Niri only stops `PipeWire` casts.
    pub fn stoppable_session_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .casts
            .values()
            .filter(|c| c.kind == NiriCastKind::PipeWire)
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
                let target_output = self
                    .workspaces
                    .iter()
                    .find(|w| w.id == *id)
                    .and_then(|w| w.output.clone());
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
                    self.windows.insert(win.id, win.clone());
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
                self.windows.insert(window.id, window.clone());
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
                        win.layout = layout.clone();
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
            NiriEvent::CastsChanged { casts } => {
                self.casts.clear();
                for cast in casts {
                    self.casts.insert(cast.stream_id, cast.clone());
                }
            }
            NiriEvent::CastStartedOrChanged { cast } => {
                self.casts.insert(cast.stream_id, cast.clone());
            }
            NiriEvent::CastStopped { stream_id } => {
                self.casts.remove(stream_id);
            }
            NiriEvent::OutputsChanged
            | NiriEvent::ScreenshotCaptured { .. }
            | NiriEvent::Unknown(_) => {}
        }
    }
}
