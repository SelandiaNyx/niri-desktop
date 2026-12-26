//! Serde state structs persisted inside `~/.local/state/niridesk/wallpaper.json`.
//!
//! - **What this file owns**: Selection, audio, playlist, engine prefs, rating filter, and
//!   per-output override types plus shared `pub(super)` serde default helpers.
//! - **Explicitly does NOT own**: Fit-mode geometry math (`display_fit.rs`) or state-file I/O
//!   (`state_file.rs`).

use serde::{Deserialize, Serialize};

use super::super::policies::PlaylistTrigger;
use super::WallpaperFitMode;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperSelectionEntry {
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_preview_mode")]
    pub mode: String,
    #[serde(default)]
    pub fallback: Option<String>,
}

fn default_preview_mode() -> String {
    "preview".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperAudioConfig {
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_volume_100")]
    pub volume: u8,
}

fn default_volume_100() -> u8 {
    100
}

const MAX_RECENT_HISTORY_ENTRIES: usize = 256;

impl Default for WallpaperAudioConfig {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 100,
        }
    }
}

impl WallpaperAudioConfig {
    /// Return audio volume clamped to `0..=100` so hand-edited JSON cannot send out-of-range gain.
    pub const fn clamped_volume(&self) -> u8 {
        if self.volume > 100 { 100 } else { self.volume }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylistEntry {
    pub path: String,
    #[serde(default = "default_preview_mode")]
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylistConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_timer_trigger")]
    pub trigger: String,
    #[serde(default = "default_minutes_15")]
    pub minutes: u32,
    #[serde(default = "default_order_sequential")]
    pub order: String,
    /// When `true` (default), shuffle rotation uses a Fisher-Yates anti-repeat shuffle deck that
    /// visits every candidate once before reshuffling and never repeats back-to-back.
    #[serde(default = "default_bool_true")]
    pub anti_repeat: bool,
    /// Bounded recent wallpaper keys persisted for cross-restart anti-repeat picking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_history: Vec<String>,
    #[serde(default)]
    pub items: Vec<WallpaperPlaylistEntry>,
}

fn default_timer_trigger() -> String {
    "timer".to_string()
}
fn default_minutes_15() -> u32 {
    15
}
fn default_order_sequential() -> String {
    "sequential".to_string()
}

impl Default for WallpaperPlaylistConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            trigger: default_timer_trigger(),
            minutes: 15,
            order: default_order_sequential(),
            anti_repeat: true,
            recent_history: Vec::new(),
            items: Vec::new(),
        }
    }
}

impl WallpaperPlaylistConfig {
    pub fn trigger_mode(&self) -> PlaylistTrigger {
        PlaylistTrigger::from_legacy(&self.trigger)
    }

    /// Return `true` when automatic rotation is enabled in "switch after playback finishes" mode.
    pub fn is_finite_playback(&self) -> bool {
        self.enabled && self.trigger_mode() == PlaylistTrigger::Finished
    }

    /// Record `canonical_key` in the bounded `recent_history` ring (deduplicating consecutive hits).
    pub fn push_recent_history(&mut self, canonical_key: &str, max_entries: usize) {
        let cap = max_entries.min(MAX_RECENT_HISTORY_ENTRIES);
        let trimmed = canonical_key.trim();
        if trimmed.is_empty() || trimmed.contains('\0') || cap == 0 {
            return;
        }
        if self.recent_history.last().map(String::as_str) != Some(trimmed) {
            self.recent_history.push(trimmed.to_string());
        }
        if self.recent_history.len() > cap {
            let drain = self.recent_history.len() - cap;
            self.recent_history.drain(0..drain);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallpaperEnginePrefs {
    #[serde(default = "default_fps_30")]
    pub fps: u32,
    #[serde(default = "default_bg_layer")]
    pub layer: String,
    #[serde(default = "default_bool_true")]
    pub mouse: bool,
    #[serde(default = "default_bool_true")]
    pub parallax: bool,
    #[serde(default = "default_bool_true")]
    pub particles: bool,
    #[serde(default = "default_bool_true")]
    pub pause_fullscreen: bool,
    #[serde(default = "default_speed_1")]
    pub speed: f64,
    #[serde(default = "default_hwdec_auto")]
    pub hwdec: String,
    #[serde(default = "default_bool_true")]
    pub auto_mute: bool,
}

fn default_fps_30() -> u32 {
    30
}
fn default_bg_layer() -> String {
    "bottom".to_string()
}
pub(super) fn default_bool_true() -> bool {
    true
}
fn default_speed_1() -> f64 {
    1.0
}
fn default_hwdec_auto() -> String {
    "auto".to_string()
}

impl WallpaperEnginePrefs {
    /// Return sanitized playback speed (`0.25..=4.0`), falling back to `1.0` for non-finite or
    /// non-positive values.
    pub fn clamped_speed(&self) -> f64 {
        if self.speed.is_finite() && self.speed > 0.0 {
            self.speed.clamp(0.25, 4.0)
        } else {
            default_speed_1()
        }
    }

    /// Return sanitized `wlr-layer-shell` target layer (`"bottom"` preserves Wayland `wl_pointer`
    /// input for X-Ray & parallax interaction; `"background"` pairs with Niri's `place-within-backdrop`).
    pub fn sanitized_layer(&self) -> &'static str {
        if self.layer.trim().eq_ignore_ascii_case("background") {
            "background"
        } else {
            "bottom"
        }
    }

    /// Return sanitized libmpv `--hwdec` option for `linux-wallpaperengine`.
    pub fn sanitized_hwdec(&self) -> &'static str {
        match self.hwdec.trim().to_ascii_lowercase().as_str() {
            "no" | "off" | "false" => "no",
            "vaapi" => "vaapi",
            "vaapi-copy" => "vaapi-copy",
            "nvdec-copy" => "nvdec-copy",
            _ => "auto",
        }
    }
}

impl Default for WallpaperEnginePrefs {
    fn default() -> Self {
        Self {
            fps: 30,
            layer: default_bg_layer(),
            mouse: true,
            parallax: true,
            particles: true,
            pause_fullscreen: true,
            speed: 1.0,
            hwdec: default_hwdec_auto(),
            auto_mute: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperRatingFilter {
    #[serde(default = "default_bool_true")]
    pub everyone: bool,
    #[serde(default = "default_bool_true")]
    pub questionable: bool,
    #[serde(default)]
    pub mature: bool,
    #[serde(default = "default_bool_true")]
    pub unrated: bool,
}

impl Default for WallpaperRatingFilter {
    fn default() -> Self {
        Self {
            everyone: true,
            questionable: true,
            mature: false,
            unrated: true,
        }
    }
}

/// Per-output connector override (`e.g. "eDP-1"`, `"DP-1"`) stored in `wallpaper.json` under
/// `outputs.<connector>`. Every field is optional so unassigned monitors seamlessly follow global
/// `selection` and `display` settings, and legacy `wallpaper.json` files require zero migration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WallpaperOutputOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<WallpaperSelectionEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f64>,
}

impl WallpaperOutputOverride {
    pub fn parsed_fit_mode(&self) -> Option<WallpaperFitMode> {
        let raw = self.fit_mode.as_deref()?.trim();
        if raw.is_empty() {
            None
        } else {
            Some(WallpaperFitMode::parse(raw))
        }
    }

    pub fn is_empty(&self) -> bool {
        let has_sel = self
            .selection
            .as_ref()
            .is_some_and(|s| !s.path.trim().is_empty());
        let has_fit = self.parsed_fit_mode().is_some();
        let has_align_x = self.align_x.is_some_and(f64::is_finite);
        let has_align_y = self.align_y.is_some_and(f64::is_finite);
        let has_zoom = self.zoom.is_some_and(|z| z.is_finite() && z > 0.0);
        !has_sel && !has_fit && !has_align_x && !has_align_y && !has_zoom
    }
}
