//! Core Niri IPC and KDL data models (outputs, casts, workspaces, windows, keybinds, snapshots).
//!
//! Pure serde/data types shared across `niri::*` submodules; does NOT perform socket I/O or file writes.
//! Safety invariant: unknown/optional wire fields default gracefully for forward compatibility with Niri >= 26.04.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::edid_selector::OutputIdentityMode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

impl NiriLogicalOutput {
    /// Return `true` when dimensions are positive and `scale` is finite and positive.
    pub fn has_valid_geometry(&self) -> bool {
        self.width > 0 && self.height > 0 && self.scale.is_finite() && self.scale > 0.0
    }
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


/// Screencast transport backend reported by Niri 26.04 `Casts` / `EventStream`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NiriCastKind {
    PipeWire,
    WlrScreencopy,
    #[default]
    #[serde(other)]
    Other,
}

/// Screencast capture target reported by Niri 26.04.
/// Note: `CastTarget::Nothing` serializes on the wire as `{"Nothing":{}}` (struct variant).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NiriCastTarget {
    Nothing {},
    Output { name: String },
    Window { id: u64 },
    #[serde(other)]
    Other,
}

impl Default for NiriCastTarget {
    fn default() -> Self {
        Self::Nothing {}
    }
}

/// Single screencast stream entry matching verified Niri 26.04 wire JSON.
/// Primary-key invariant: `EventStream::CastStopped` carries `stream_id`, whereas
/// `Action::StopCast` requires `session_id` (one session may own multiple streams).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriCast {
    pub stream_id: u64,
    pub session_id: u64,
    #[serde(default)]
    pub kind: NiriCastKind,
    #[serde(default)]
    pub target: NiriCastTarget,
    #[serde(default)]
    pub is_dynamic_target: bool,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub pid: Option<i32>,
    #[serde(default)]
    pub pw_node_id: Option<u32>,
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

impl NiriWindowLayout {
    /// Scrub non-finite floats (`NaN`/`±inf`) and negative sizes while preserving valid signed positions/offsets.
    pub fn sanitize_non_finite(&mut self) {
        self.tile_size = [
            if self.tile_size[0].is_finite() && self.tile_size[0] >= 0.0 {
                self.tile_size[0]
            } else {
                0.0
            },
            if self.tile_size[1].is_finite() && self.tile_size[1] >= 0.0 {
                self.tile_size[1]
            } else {
                0.0
            },
        ];
        self.window_size = [self.window_size[0].max(0), self.window_size[1].max(0)];
        self.tile_pos_in_workspace_view = self
            .tile_pos_in_workspace_view
            .filter(|[x, y]| x.is_finite() && y.is_finite());
        self.window_offset_in_tile = [
            if self.window_offset_in_tile[0].is_finite() {
                self.window_offset_in_tile[0]
            } else {
                0.0
            },
            if self.window_offset_in_tile[1].is_finite() {
                self.window_offset_in_tile[1]
            } else {
                0.0
            },
        ];
    }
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
    /// Optional resolved EDID selector (`"<make> <model> <serial>"` or `"<make> <model>"`).
    /// When `None` or blank, `render_display_settings_kdl` falls back to `name`.
    #[serde(default)]
    pub match_selector: Option<String>,
    #[serde(default)]
    pub identity_mode: OutputIdentityMode,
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
