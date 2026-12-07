use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

#[derive(Debug, Error)]
pub enum NiriError {
    #[error("NIRI_SOCKET not found in environment or XDG_RUNTIME_DIR")]
    SocketNotFound,

    #[error("Niri socket I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Niri JSON wire error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Niri compositor error: {0}")]
    Compositor(String),

    #[error("unexpected Niri wire response: {0}")]
    UnexpectedResponse(String),

    #[error("Niri KDL validation failed: {0}")]
    ValidationFailed(String),

    #[error("snapshot not found: {0}")]
    SnapshotNotFound(String),
}

/// Resolve `$NIRI_SOCKET` or locate the active `niri.*.sock` inside `$XDG_RUNTIME_DIR`.
pub fn resolve_niri_socket() -> Result<PathBuf, NiriError> {
    if let Some(sock) = env::var_os("NIRI_SOCKET").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(sock);
        if path.exists() {
            return Ok(path);
        }
    }

    let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // SAFETY: `geteuid` takes no arguments and is thread-safe.
            let uid = unsafe { libc::geteuid() };
            PathBuf::from(format!("/run/user/{uid}"))
        });

    let wayland_display = env::var("WAYLAND_DISPLAY").ok();
    let entries = fs::read_dir(&runtime_dir).map_err(|_| NiriError::SocketNotFound)?;

    let mut fallback: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("niri.") || !name_str.ends_with(".sock") {
            continue;
        }
        let path = entry.path();
        if let Some(ref disp) = wayland_display
            && name_str.contains(disp)
        {
            return Ok(path);
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        if fallback.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
            fallback = Some((mtime, path));
        }
    }

    fallback
        .map(|(_, p)| p)
        .ok_or(NiriError::SocketNotFound)
}

/// Resolve `~/.config/niri/config.kdl` (honoring `$XDG_CONFIG_HOME`).
pub fn default_niri_config_path() -> PathBuf {
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(cfg).join("niri/config.kdl");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".config/niri/config.kdl");
    }
    PathBuf::from("/etc/niri/config.kdl")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NiriOutputMode {
    pub width: u16,
    pub height: u16,
    /// Refresh rate in millihertz (e.g., `160000` = `160.000 Hz`).
    pub refresh_rate: u32,
    #[serde(default)]
    pub is_preferred: bool,
}

impl NiriOutputMode {
    pub fn refresh_hz(&self) -> f64 {
        f64::from(self.refresh_rate) / 1000.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NiriLogicalOutput {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub transform: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NiriOutput {
    pub name: String,
    #[serde(default)]
    pub make: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub serial: Option<String>,
    #[serde(default)]
    pub physical_size: Option<[u32; 2]>,
    #[serde(default)]
    pub modes: Vec<NiriOutputMode>,
    #[serde(default)]
    pub current_mode: Option<usize>,
    #[serde(default)]
    pub is_custom_mode: bool,
    #[serde(default)]
    pub vrr_supported: bool,
    #[serde(default)]
    pub vrr_enabled: bool,
    #[serde(default)]
    pub logical: Option<NiriLogicalOutput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriWorkspace {
    pub id: u64,
    pub idx: u8,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub is_urgent: bool,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub is_focused: bool,
    #[serde(default)]
    pub active_window_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriTimestamp {
    pub secs: u64,
    pub nanos: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NiriWindowLayout {
    /// 1-based `[column_index, tile_index_in_column]` in Niri's scrolling strip; `None` when floating.
    #[serde(default)]
    pub pos_in_scrolling_layout: Option<[usize; 2]>,
    #[serde(default)]
    pub tile_size: [f64; 2],
    #[serde(default)]
    pub window_size: [i32; 2],
    #[serde(default)]
    pub tile_pos_in_workspace_view: Option<[f64; 2]>,
    #[serde(default)]
    pub window_offset_in_tile: [f64; 2],
}

impl Default for NiriWindowLayout {
    fn default() -> Self {
        Self {
            pos_in_scrolling_layout: None,
            tile_size: [0.0, 0.0],
            window_size: [0, 0],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NiriWindow {
    pub id: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub pid: Option<i32>,
    #[serde(default)]
    pub workspace_id: Option<u64>,
    #[serde(default)]
    pub is_focused: bool,
    #[serde(default)]
    pub is_floating: bool,
    #[serde(default)]
    pub is_urgent: bool,
    #[serde(default)]
    pub layout: NiriWindowLayout,
    #[serde(default)]
    pub focus_timestamp: Option<NiriTimestamp>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriKeyboardLayouts {
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub current_idx: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriOverviewState {
    #[serde(default)]
    pub is_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriLayerSurface {
    pub namespace: String,
    pub output: String,
    pub layer: String,
    pub keyboard_interactivity: String,
}

/// Workspace reference accepted by Niri 26.04 `Action::FocusWorkspace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceReference {
    Id(u64),
    Index(u8),
    Name(String),
}

/// Keyboard layout switch target accepted by `Action::SwitchLayout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutSwitchTarget {
    Next,
    Prev,
    Index(u8),
}

/// Typed compositor actions matching verified Niri 26.04 `$NIRI_SOCKET` wire JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NiriAction {
    FocusWorkspace(WorkspaceReference),
    FocusWorkspaceUp,
    FocusWorkspaceDown,
    FocusWindow { id: u64 },
    CloseWindow { id: Option<u64> },
    FocusColumnLeft,
    FocusColumnRight,
    PowerOffMonitors,
    PowerOnMonitors,
    ToggleOverview,
    OpenOverview,
    CloseOverview,
    LoadConfigFile { path: Option<String> },
    DoScreenTransition { delay_ms: Option<u16> },
    SwitchLayout(LayoutSwitchTarget),
    Screenshot {
        show_pointer: bool,
        path: Option<String>,
    },
    ScreenshotScreen {
        write_to_disk: bool,
        show_pointer: bool,
        path: Option<String>,
    },
    ScreenshotWindow {
        id: Option<u64>,
        write_to_disk: bool,
        show_pointer: bool,
        path: Option<String>,
    },
    Spawn { command: Vec<String> },
}

impl NiriAction {
    pub fn to_wire_json(&self) -> Value {
        let action_obj = match self {
            Self::FocusWorkspace(reference) => {
                let ref_val = match reference {
                    WorkspaceReference::Id(id) => json!({ "Id": id }),
                    WorkspaceReference::Index(idx) => json!({ "Index": idx }),
                    WorkspaceReference::Name(name) => json!({ "Name": name }),
                };
                json!({ "FocusWorkspace": { "reference": ref_val } })
            }
            Self::FocusWorkspaceUp => json!({ "FocusWorkspaceUp": {} }),
            Self::FocusWorkspaceDown => json!({ "FocusWorkspaceDown": {} }),
            Self::FocusWindow { id } => json!({ "FocusWindow": { "id": id } }),
            Self::CloseWindow { id } => json!({ "CloseWindow": { "id": id } }),
            Self::FocusColumnLeft => json!({ "FocusColumnLeft": {} }),
            Self::FocusColumnRight => json!({ "FocusColumnRight": {} }),
            Self::PowerOffMonitors => json!({ "PowerOffMonitors": {} }),
            Self::PowerOnMonitors => json!({ "PowerOnMonitors": {} }),
            Self::ToggleOverview => json!({ "ToggleOverview": {} }),
            Self::OpenOverview => json!({ "OpenOverview": {} }),
            Self::CloseOverview => json!({ "CloseOverview": {} }),
            Self::LoadConfigFile { path } => json!({ "LoadConfigFile": { "path": path } }),
            Self::DoScreenTransition { delay_ms } => {
                json!({ "DoScreenTransition": { "delay_ms": delay_ms } })
            }
            Self::SwitchLayout(target) => {
                let layout = match target {
                    LayoutSwitchTarget::Next => json!("Next"),
                    LayoutSwitchTarget::Prev => json!("Prev"),
                    LayoutSwitchTarget::Index(idx) => json!({ "Index": idx }),
                };
                json!({ "SwitchLayout": { "layout": layout } })
            }
            Self::Screenshot { show_pointer, path } => {
                json!({ "Screenshot": { "show_pointer": show_pointer, "path": path } })
            }
            Self::ScreenshotScreen {
                write_to_disk,
                show_pointer,
                path,
            } => json!({
                "ScreenshotScreen": {
                    "write_to_disk": write_to_disk,
                    "show_pointer": show_pointer,
                    "path": path,
                }
            }),
            Self::ScreenshotWindow {
                id,
                write_to_disk,
                show_pointer,
                path,
            } => json!({
                "ScreenshotWindow": {
                    "id": id,
                    "write_to_disk": write_to_disk,
                    "show_pointer": show_pointer,
                    "path": path,
                }
            }),
            Self::Spawn { command } => json!({ "Spawn": { "command": command } }),
        };
        json!({ "Action": action_obj })
    }
}

/// Output runtime configuration commands matching Niri 26.04 `"Output"` wire requests.
#[derive(Debug, Clone, PartialEq)]
pub enum NiriOutputAction {
    Off,
    On,
    AutomaticMode,
    Mode {
        width: u16,
        height: u16,
        refresh: Option<f64>,
    },
    AutomaticScale,
    Scale(f64),
    Vrr {
        vrr: bool,
        on_demand: bool,
    },
    Transform(String),
    AutomaticPosition,
    Position {
        x: i32,
        y: i32,
    },
}

impl NiriOutputAction {
    pub fn to_wire_json(&self, output: &str) -> Value {
        let action = match self {
            Self::Off => json!("Off"),
            Self::On => json!("On"),
            Self::AutomaticMode => json!({ "Mode": { "mode": "Automatic" } }),
            Self::Mode {
                width,
                height,
                refresh,
            } => json!({
                "Mode": {
                    "mode": {
                        "Specific": {
                            "width": width,
                            "height": height,
                            "refresh": refresh,
                        }
                    }
                }
            }),
            Self::AutomaticScale => json!({ "Scale": { "scale": "Automatic" } }),
            Self::Scale(scale) => json!({ "Scale": { "scale": { "Specific": scale } } }),
            Self::Vrr { vrr, on_demand } => {
                json!({ "Vrr": { "vrr": { "vrr": vrr, "on_demand": on_demand } } })
            }
            Self::Transform(transform) => json!({ "Transform": { "transform": transform } }),
            Self::AutomaticPosition => json!({ "Position": { "position": "Automatic" } }),
            Self::Position { x, y } => {
                json!({ "Position": { "position": { "Specific": { "x": x, "y": y } } } })
            }
        };
        json!({
            "Output": {
                "output": output,
                "action": action,
            }
        })
    }
}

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
    /// Unknown or non-shell event (e.g. `CastsChanged` or future Niri 26.x variants) ignored safely.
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
    let (variant, payload) = obj.iter().next().expect("checked len == 1");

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
        _ => NiriEvent::Unknown(val),
    };

    Ok(parsed)
}

/// 2D spatial minimap summary for a workspace pill in Nyx Rail.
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
}

impl NiriLiveState {
    pub fn reset(&mut self) {
        *self = Self::default();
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
    /// using `pos_in_scrolling_layout` for Nyx Rail's spatial pips.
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
            NiriEvent::OutputsChanged
            | NiriEvent::ScreenshotCaptured { .. }
            | NiriEvent::Unknown(_) => {}
        }
    }
}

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

    /// Send a raw JSON request value and return the unwrapped `"Ok"` payload.
    pub async fn request_raw(&self, request: &Value) -> Result<Value, NiriError> {
        let mut stream = UnixStream::connect(&self.socket_path).await?;
        let mut payload = serde_json::to_vec(request)?;
        payload.push(b'\n');
        stream.write_all(&payload).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(NiriError::UnexpectedResponse("EOF on NIRI_SOCKET".into()));
        }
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

    /// Open a dedicated `"EventStream"` socket, consume `"Handled"`, and return a line reader.
    pub async fn open_raw_event_stream(
        &self,
    ) -> Result<BufReader<UnixStream>, NiriError> {
        let mut stream = UnixStream::connect(&self.socket_path).await?;
        stream.write_all(b"\"EventStream\"\n").await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut ack = String::new();
        let n = reader.read_line(&mut ack).await?;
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
    /// Wipes cached state clean on socket EOF and backs off exponentially (`0.5s` -> `8s`).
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

                match active_client.open_raw_event_stream().await {
                    Ok(mut reader) => {
                        backoff = Duration::from_millis(500);
                        let mut live = NiriLiveState {
                            connected: true,
                            ..NiriLiveState::default()
                        };
                        let _ = state_tx.send(live.clone());

                        let mut line = String::new();
                        loop {
                            line.clear();
                            match reader.read_line(&mut line).await {
                                Ok(0) => {
                                    tracing::warn!("Niri EventStream reached EOF; resetting state and reconnecting");
                                    break;
                                }
                                Ok(_) => {
                                    let trimmed = line.trim();
                                    if trimmed.is_empty() {
                                        continue;
                                    }
                                    match parse_niri_event(trimmed) {
                                        Ok(ev) => {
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
                    }
                    Err(err) => {
                        tracing::debug!(?err, "waiting for NIRI_SOCKET EventStream availability");
                    }
                }

                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(8));
            }
        });

        (state_rx, event_rx, handle)
    }
}

// ============================================================================
// KDL Keybind Parser & Atomic Config / Snapshot Manager (`niri validate -c`)
// ============================================================================

/// Extracted keybind record from `niri/config.kdl` & modular `binds/*.kdl` includes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriKeybind {
    pub chord: String,
    pub title: Option<String>,
    pub action: String,
    pub category: String,
    pub allow_when_locked: bool,
    pub repeat: Option<bool>,
    pub cooldown_ms: Option<u32>,
    pub source_file: PathBuf,
    pub line: usize,
}

/// Persistent output setting serialized to `conf/display-settings.kdl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayOutputConfig {
    pub name: String,
    pub enabled: bool,
    /// E.g. `"3840x2160@160.000"` or `None` for automatic preferred mode.
    pub mode: Option<String>,
    pub scale: f64,
    pub transform: String,
    pub position: Option<(i32, i32)>,
    pub vrr_enabled: bool,
    pub vrr_on_demand: bool,
}

/// Metadata for a transactional Niri KDL recovery snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSnapshotMeta {
    pub id: String,
    pub label: String,
    pub created_at_ms: u64,
    pub file_count: usize,
    pub snapshot_dir: PathBuf,
}

/// Recursively parse all keybindings starting from `root_config` (following `include` directives).
pub fn parse_niri_keybinds(root_config: impl AsRef<Path>) -> Result<Vec<NiriKeybind>, NiriError> {
    let root = root_config.as_ref();
    let root_dir = root.parent().unwrap_or_else(|| Path::new("."));
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    parse_kdl_file_recursive(root, root_dir, false, &mut visited, &mut out)?;
    Ok(out)
}

/// Filter `binds` by bilingual case-insensitive search query across chord, title, category, and action.
pub fn search_keybinds<'a>(binds: &'a [NiriKeybind], query: &str) -> Vec<&'a NiriKeybind> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return binds.iter().collect();
    }
    binds
        .iter()
        .filter(|b| {
            b.chord.to_lowercase().contains(&q)
                || b.category.to_lowercase().contains(&q)
                || b.action.to_lowercase().contains(&q)
                || b.title
                    .as_deref()
                    .is_some_and(|t| t.to_lowercase().contains(&q))
        })
        .collect()
}

fn parse_kdl_file_recursive(
    file_path: &Path,
    root_dir: &Path,
    optional: bool,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<NiriKeybind>,
) -> Result<(), NiriError> {
    if !file_path.exists() {
        if optional {
            return Ok(());
        }
        return Err(NiriError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("missing included KDL file: {}", file_path.display()),
        )));
    }

    let canonical = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    if !visited.insert(canonical) {
        return Ok(());
    }

    let content = fs::read_to_string(file_path)?;
    let current_dir = file_path.parent().unwrap_or(root_dir);
    let file_stem_category = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("general")
        .to_string();

    let stripped = strip_kdl_comments(&content);

    // 1. Follow top-level `include [optional=true] "path.kdl"` directives in exact declaration order.
    for line in stripped.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("include")
            && rest.starts_with(char::is_whitespace)
        {
            let is_opt = rest.contains("optional=true");
            if let Some(inc_rel) = extract_first_kdl_string(rest) {
                let candidate_local = current_dir.join(&inc_rel);
                let resolved = if candidate_local.exists() {
                    candidate_local
                } else {
                    root_dir.join(&inc_rel)
                };
                parse_kdl_file_recursive(&resolved, root_dir, is_opt, visited, out)?;
            }
        }
    }

    // 2. Extract all `binds { ... }` blocks (including nested `recent-windows { binds { ... } }`).
    extract_binds_from_kdl(&stripped, file_path, &file_stem_category, out);
    Ok(())
}

/// Strip `//` line comments and `/* ... */` block comments while preserving line numbers (`\n`)
/// and ignoring comment sequences inside `"..."` or `#"..."#` KDL string literals.
fn strip_kdl_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;

    while i < bytes.len() {
        // Raw string `#"..."#`
        if bytes[i] == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            out.push('#');
            out.push('"');
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'"' && i + 1 < bytes.len() && bytes[i + 1] == b'#' {
                    out.push('"');
                    out.push('#');
                    i += 2;
                    break;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }

        // Standard quoted string `"..."`
        if bytes[i] == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let c1 = src[i..].chars().next().unwrap_or('\\');
                    out.push(c1);
                    i += c1.len_utf8();
                    if i < bytes.len() {
                        let c2 = src[i..].chars().next().unwrap_or(' ');
                        out.push(c2);
                        i += c2.len_utf8();
                    }
                    continue;
                }
                let ch = src[i..].chars().next().unwrap_or('"');
                out.push(ch);
                i += ch.len_utf8();
                if ch == '"' {
                    break;
                }
            }
            continue;
        }

        // Line comment `//`
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Nestable KDL block comment `/* ... */`
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1_usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }

        let ch = src[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn extract_first_kdl_string(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            let start = i + 2;
            let mut end = start;
            while end + 1 < bytes.len() {
                if bytes[end] == b'"' && bytes[end + 1] == b'#' {
                    return Some(s[start..end].to_string());
                }
                end += 1;
            }
            return None;
        }
        if bytes[i] == b'"' {
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                    let ch = s[i..].chars().next()?;
                    val.push(ch);
                    i += ch.len_utf8();
                    continue;
                }
                let ch = s[i..].chars().next()?;
                if ch == '"' {
                    return Some(val);
                }
                val.push(ch);
                i += ch.len_utf8();
            }
            return None;
        }
        i += 1;
    }
    None
}

fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_idx) != Some(&b'{') {
        return None;
    }
    let mut depth = 0_usize;
    let mut i = open_idx;
    while i < bytes.len() {
        if bytes[i] == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'"' && bytes[i + 1] == b'#' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn line_number_at(s: &str, byte_offset: usize) -> usize {
    s[..byte_offset.min(s.len())]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1
}

fn extract_binds_from_kdl(
    stripped: &str,
    source_file: &Path,
    default_category: &str,
    out: &mut Vec<NiriKeybind>,
) {
    let bytes = stripped.as_bytes();
    let mut idx = 0;

    while idx < bytes.len() {
        // Skip strings
        if bytes[idx] == b'"' {
            idx += 1;
            while idx < bytes.len() {
                if bytes[idx] == b'\\' {
                    idx += 2;
                    continue;
                }
                if bytes[idx] == b'"' {
                    idx += 1;
                    break;
                }
                idx += 1;
            }
            continue;
        }

        if stripped[idx..].starts_with("recent-windows")
            && (idx == 0 || bytes[idx - 1].is_ascii_whitespace() || bytes[idx - 1] == b'{')
        {
            let after = idx + "recent-windows".len();
            if let Some(rel_open) = stripped[after..].find('{') {
                let open_pos = after + rel_open;
                if strips_to_empty(&stripped[after..open_pos])
                    && let Some(close_pos) = find_matching_brace(stripped, open_pos)
                {
                    extract_binds_from_kdl(
                        &stripped[open_pos + 1..close_pos],
                        source_file,
                        "recent-windows",
                        out,
                    );
                    idx = close_pos + 1;
                    continue;
                }
            }
        }

        if stripped[idx..].starts_with("binds")
            && (idx == 0 || bytes[idx - 1].is_ascii_whitespace() || bytes[idx - 1] == b'{')
        {
            let after = idx + "binds".len();
            if let Some(rel_open) = stripped[after..].find('{') {
                let open_pos = after + rel_open;
                if strips_to_empty(&stripped[after..open_pos])
                    && let Some(close_pos) = find_matching_brace(stripped, open_pos)
                {
                    let base_line = line_number_at(stripped, open_pos) - 1;
                    parse_binds_block_inner(
                        &stripped[open_pos + 1..close_pos],
                        source_file,
                        default_category,
                        base_line,
                        out,
                    );
                    idx = close_pos + 1;
                    continue;
                }
            }
        }

        let ch = stripped[idx..].chars().next().unwrap_or(' ');
        idx += ch.len_utf8();
    }
}

fn strips_to_empty(s: &str) -> bool {
    s.trim().is_empty()
}

fn parse_binds_block_inner(
    block: &str,
    source_file: &Path,
    category: &str,
    base_line: usize,
    out: &mut Vec<NiriKeybind>,
) {
    let bytes = block.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b';') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let entry_start = pos;
        // Find `{` opening the keybind action block
        let mut scan = pos;
        let mut open_brace = None;
        while scan < bytes.len() {
            if bytes[scan] == b'"' {
                scan += 1;
                while scan < bytes.len() {
                    if bytes[scan] == b'\\' {
                        scan += 2;
                        continue;
                    }
                    if bytes[scan] == b'"' {
                        scan += 1;
                        break;
                    }
                    scan += 1;
                }
                continue;
            }
            if bytes[scan] == b'{' {
                open_brace = Some(scan);
                break;
            }
            scan += 1;
        }

        let Some(open_idx) = open_brace else {
            break;
        };
        let Some(close_idx) = find_matching_brace(block, open_idx) else {
            break;
        };

        let header = block[entry_start..open_idx].trim();
        let raw_action = block[open_idx + 1..close_idx].trim();
        let action = raw_action
            .trim_end_matches(';')
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        if let Some(chord) = header.split_whitespace().next()
            && !chord.is_empty()
        {
            let rest = header[chord.len()..].trim();
            let title = parse_hotkey_title_prop(rest);
            let allow_when_locked = rest.contains("allow-when-locked=true");
            let repeat = if rest.contains("repeat=false") {
                Some(false)
            } else if rest.contains("repeat=true") {
                Some(true)
            } else {
                None
            };
            let cooldown_ms = parse_u32_prop(rest, "cooldown-ms=");

            out.push(NiriKeybind {
                chord: chord.to_string(),
                title,
                action,
                category: category.to_string(),
                allow_when_locked,
                repeat,
                cooldown_ms,
                source_file: source_file.to_path_buf(),
                line: base_line + line_number_at(block, entry_start),
            });
        }

        pos = close_idx + 1;
    }
}

fn parse_hotkey_title_prop(props: &str) -> Option<String> {
    let key = "hotkey-overlay-title=";
    let idx = props.find(key)?;
    let after = props[idx + key.len()..].trim_start();
    if after.starts_with("null") {
        return None;
    }
    extract_first_kdl_string(after)
}

fn parse_u32_prop(props: &str, key: &str) -> Option<u32> {
    let idx = props.find(key)?;
    let after = &props[idx + key.len()..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Render `conf/display-settings.kdl` from typed `DisplayOutputConfig` entries.
pub fn render_display_settings_kdl(outputs: &[DisplayOutputConfig]) -> String {
    let mut kdl = String::from("// Managed by Selandia Studio — validated via `niri validate -c`\n");
    for out in outputs {
        let escaped_name = out.name.replace('\\', "\\\\").replace('"', "\\\"");
        kdl.push_str(&format!("output \"{escaped_name}\" {{\n"));
        if !out.enabled {
            kdl.push_str("    off\n}\n");
            continue;
        }
        if let Some(ref mode) = out.mode {
            let escaped_mode = mode.replace('\\', "\\\\").replace('"', "\\\"");
            kdl.push_str(&format!("    mode \"{escaped_mode}\"\n"));
        }
        kdl.push_str(&format!("    scale {:.2}\n", out.scale));
        let tf = out.transform.trim().to_ascii_lowercase();
        if !tf.is_empty() {
            kdl.push_str(&format!("    transform \"{tf}\"\n"));
        }
        if let Some((x, y)) = out.position {
            kdl.push_str(&format!("    position x={x} y={y}\n"));
        }
        if out.vrr_enabled {
            if out.vrr_on_demand {
                kdl.push_str("    variable-refresh-rate on-demand=true\n");
            } else {
                kdl.push_str("    variable-refresh-rate\n");
            }
        }
        kdl.push_str("}\n");
    }
    kdl
}

/// Validate a Niri KDL configuration file using the host `niri validate -c <path>` binary.
pub async fn validate_niri_config(config_path: impl AsRef<Path>) -> Result<(), NiriError> {
    let path = config_path.as_ref();
    let output = Command::new("niri")
        .arg("validate")
        .arg("-c")
        .arg(path)
        .output()
        .await?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() { stderr } else { stdout };
    Err(NiriError::ValidationFailed(detail))
}

/// Atomically write `new_content` to `target_file` and verify the full `root_config`
/// passes `niri validate -c`. Automatically rolls back `target_file` on validation failure!
pub async fn atomic_write_kdl_validated(
    root_config: impl AsRef<Path>,
    target_file: impl AsRef<Path>,
    new_content: &str,
) -> Result<(), NiriError> {
    let root = root_config.as_ref();
    let target = target_file.as_ref();

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }

    let previous = if target.exists() {
        Some(fs::read(target)?)
    } else {
        None
    };

    atomic_write_bytes(target, new_content.as_bytes())?;

    let check_target = if root.exists() { root } else { target };
    if let Err(err) = validate_niri_config(check_target).await {
        // Roll back immediately so invalid KDL never persists!
        match previous {
            Some(old_bytes) => {
                let _ = atomic_write_bytes(target, &old_bytes);
            }
            None => {
                let _ = fs::remove_file(target);
            }
        }
        return Err(err);
    }

    Ok(())
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = parent.join(format!(
        ".{}.selandia-tmp-{}-{}",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("config.kdl"),
        std::process::id(),
        nonce
    ));
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Transactional Niri KDL configuration snapshot manager (`recovery-snapshots/`).
#[derive(Debug, Clone)]
pub struct NiriSnapshotManager {
    niri_dir: PathBuf,
    snapshots_root: PathBuf,
}

impl NiriSnapshotManager {
    pub fn new(niri_dir: impl Into<PathBuf>, snapshots_root: impl Into<PathBuf>) -> Self {
        Self {
            niri_dir: niri_dir.into(),
            snapshots_root: snapshots_root.into(),
        }
    }

    pub fn from_default_paths() -> Self {
        let root_cfg = default_niri_config_path();
        let niri_dir = root_cfg
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let snapshots_root = crate::db::state_root_dir().join("recovery-snapshots");
        Self::new(niri_dir, snapshots_root)
    }

    /// Create a snapshot of all `.kdl` files under `niri_dir` (preserving relative directory tree).
    pub fn create_snapshot(&self, label: &str) -> Result<ConfigSnapshotMeta, NiriError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let slug: String = label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(24)
            .collect();
        let clean_slug = slug.trim_matches('-');
        let id = if clean_slug.is_empty() {
            format!("snap-{now_ms}")
        } else {
            format!("snap-{now_ms}-{clean_slug}")
        };

        let snap_dir = self.snapshots_root.join(&id);
        let files_dir = snap_dir.join("files");
        fs::create_dir_all(&files_dir)?;

        let mut kdl_files = Vec::new();
        collect_kdl_files(&self.niri_dir, &self.niri_dir, &mut kdl_files)?;
        for rel in &kdl_files {
            let src = self.niri_dir.join(rel);
            let dst = files_dir.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&src, &dst)?;
        }

        let meta = ConfigSnapshotMeta {
            id,
            label: label.to_string(),
            created_at_ms: now_ms,
            file_count: kdl_files.len(),
            snapshot_dir: snap_dir.clone(),
        };
        let meta_json = serde_json::to_vec_pretty(&meta)?;
        atomic_write_bytes(&snap_dir.join("metadata.json"), &meta_json)?;
        Ok(meta)
    }

    /// List existing snapshots newest-first.
    pub fn list_snapshots(&self) -> Result<Vec<ConfigSnapshotMeta>, NiriError> {
        if !self.snapshots_root.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.snapshots_root)?.flatten() {
            let meta_path = entry.path().join("metadata.json");
            if meta_path.is_file()
                && let Ok(bytes) = fs::read(&meta_path)
                && let Ok(meta) = serde_json::from_slice::<ConfigSnapshotMeta>(&bytes)
            {
                out.push(meta);
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
        Ok(out)
    }

    /// Validate a snapshot with `niri validate -c` and atomically restore its `.kdl` files.
    pub async fn restore_snapshot(&self, snapshot_id: &str) -> Result<usize, NiriError> {
        let snap_dir = self.snapshots_root.join(snapshot_id);
        let files_dir = snap_dir.join("files");
        if !files_dir.is_dir() {
            return Err(NiriError::SnapshotNotFound(snapshot_id.to_string()));
        }

        let snap_root_cfg = files_dir.join("config.kdl");
        if snap_root_cfg.is_file() {
            validate_niri_config(&snap_root_cfg).await?;
        }

        let mut rel_files = Vec::new();
        collect_kdl_files(&files_dir, &files_dir, &mut rel_files)?;
        for rel in &rel_files {
            let bytes = fs::read(files_dir.join(rel))?;
            let dst = self.niri_dir.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            atomic_write_bytes(&dst, &bytes)?;
        }
        Ok(rel_files.len())
    }
}

fn collect_kdl_files(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_kdl_files(base, &path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("kdl")
            && let Ok(rel) = path.strip_prefix(base)
        {
            out.push(rel.to_path_buf());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_actions_and_unknown_event_fallback_match_niri_26_04_schema() {
        let act = NiriAction::FocusWorkspace(WorkspaceReference::Index(2)).to_wire_json();
        assert_eq!(
            act,
            json!({"Action":{"FocusWorkspace":{"reference":{"Index":2}}}})
        );

        let out_vrr = NiriOutputAction::Vrr {
            vrr: true,
            on_demand: true,
        }
        .to_wire_json("DP-6");
        assert_eq!(
            out_vrr,
            json!({"Output":{"output":"DP-6","action":{"Vrr":{"vrr":{"vrr":true,"on_demand":true}}}}})
        );

        // Unknown future Niri event variant must never crash EventStream!
        let unknown = parse_niri_event(r#"{"FutureNiri27Feature":{"foo":[1,2,3]}}"#).unwrap();
        assert!(matches!(unknown, NiriEvent::Unknown(_)));

        // Incremental state & spatial column pips
        let mut state = NiriLiveState::default();
        let ws_ev = parse_niri_event(
            r#"{"WorkspacesChanged":{"workspaces":[{"id":10,"idx":1,"name":null,"output":"DP-6","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":95},{"id":11,"idx":2,"name":null,"output":"DP-6","is_urgent":false,"is_active":false,"is_focused":false,"active_window_id":null}]}}"#,
        )
        .unwrap();
        state.apply_event(&ws_ev);

        let win_ev = parse_niri_event(
            r#"{"WindowsChanged":{"windows":[{"id":94,"title":"Term","app_id":"Alacritty","pid":100,"workspace_id":10,"is_focused":false,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[1488.0,1728.0],"window_size":[1488,1728],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":{"secs":10,"nanos":0}},{"id":95,"title":"Editor","app_id":"antigravity","pid":101,"workspace_id":10,"is_focused":true,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[2,1],"tile_size":[1488.0,1728.0],"window_size":[1488,1728],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":{"secs":20,"nanos":0}}]}}"#,
        )
        .unwrap();
        state.apply_event(&win_ev);

        let pips = state.workspace_column_pips(10);
        assert_eq!(pips.total_columns, 2);
        assert_eq!(pips.focused_column, Some(2));

        let activate_ev =
            parse_niri_event(r#"{"WorkspaceActivated":{"id":11,"focused":true}}"#).unwrap();
        state.apply_event(&activate_ev);
        assert_eq!(state.focused_workspace().map(|w| w.id), Some(11));
    }

    #[test]
    fn parses_live_user_niri_config_kdl_recursively() {
        let cfg = default_niri_config_path();
        if !cfg.exists() {
            return;
        }
        let binds = parse_niri_keybinds(&cfg).expect("parse live config.kdl");
        assert!(
            binds.len() >= 30,
            "expected >= 30 keybinds across modular binds/*.kdl, got {}",
            binds.len()
        );
        assert!(binds.iter().any(|b| b.chord == "Mod+Space"));
        assert!(binds.iter().any(|b| b.chord == "Mod+I"));
        assert!(binds.iter().any(|b| b.category == "recent-windows" && b.chord == "Alt+Tab"));

        let launcher_hits = search_keybinds(&binds, "启动器");
        assert!(!launcher_hits.is_empty());
    }

    #[tokio::test]
    async fn atomic_kdl_editor_validates_and_rolls_back_on_syntax_error() {
        let tmp_dir = env::temp_dir().join(format!(
            "selandia-kdl-validate-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let cfg_path = tmp_dir.join("display-settings.kdl");

        let valid_kdl = render_display_settings_kdl(&[DisplayOutputConfig {
            name: "DP-6".into(),
            enabled: true,
            mode: Some("3840x2160@160.000".into()),
            scale: 1.25,
            transform: "normal".into(),
            position: Some((0, 0)),
            vrr_enabled: true,
            vrr_on_demand: true,
        }]);

        atomic_write_kdl_validated(&cfg_path, &cfg_path, &valid_kdl)
            .await
            .expect("valid display-settings.kdl passes niri validate -c");

        let broken_kdl = "output \"DP-6\" { completely-invalid-niri-directive 99999\n";
        let res = atomic_write_kdl_validated(&cfg_path, &cfg_path, broken_kdl).await;
        assert!(res.is_err(), "broken KDL must be rejected by niri validate");

        // Verify rollback restored exact valid content!
        let restored = fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(restored, valid_kdl);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn queries_live_niri_26_04_socket_and_event_stream_readonly() {
        let Ok(client) = NiriClient::from_env() else {
            return;
        };

        let ver = client.version().await.expect("query Niri Version");
        assert!(!ver.is_empty(), "Niri version must not be empty");

        let outputs = client.outputs().await.expect("query Niri Outputs");
        assert!(!outputs.is_empty(), "expected at least 1 active Niri output");

        let workspaces = client.workspaces().await.expect("query Niri Workspaces");
        assert!(!workspaces.is_empty(), "expected at least 1 Niri workspace");

        let _windows = client.windows().await.expect("query Niri Windows");
        let _kbd = client.keyboard_layouts().await.expect("query KeyboardLayouts");
        let _ov = client.overview_state().await.expect("query OverviewState");

        // Verify initial EventStream Handled + snapshot burst!
        let mut reader = client
            .open_raw_event_stream()
            .await
            .expect("open Niri EventStream");
        let mut state = NiriLiveState::default();
        let mut line = String::new();
        for _ in 0..4 {
            line.clear();
            let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .expect("EventStream burst timeout")
                .expect("read EventStream line");
            assert!(n > 0);
            let ev = parse_niri_event(line.trim()).expect("parse burst event");
            state.apply_event(&ev);
        }
        assert!(!state.workspaces.is_empty());
    }
}
