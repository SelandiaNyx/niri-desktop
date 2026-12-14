//! Native Wallpaper Engine (`431960`), native Wayland video daemon (`selandia-wallpaperd`,
//! with automatic legacy `mpvpaper` fallback), and static GPU backdrop library, playlist scheduler,
//! fullscreen/gaming/lock auto-pauser, and PipeWire smart muter.

use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use selandia_ipc::PerfMode;
pub use selandia_wallpaperd::{
    WallpaperEvent as WallpaperdEvent, WallpaperLayer as WallpaperdLayer, WallpaperdClient,
    WallpaperdSubscriber,
};
use selandia_wallpaperd::{
    DEFAULT_CROSSFADE_MS as WALLPAPERD_DEFAULT_CROSSFADE_MS, LoadRequest as WallpaperdLoadRequest,
    SetFitModeRequest as WallpaperdSetFitModeRequest, WallpaperFitMode as WallpaperdFitMode,
    default_socket_path as default_wallpaperd_socket_path, normalize_output_target,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::Notify;

use crate::audio::{AudioController, AudioSnapshot, SinkInputInfo};
use crate::db::{Sha256Hasher, sha256_hex, sniff_image_dimensions, state_root_dir};
use crate::niri::{NiriLiveState, NiriOutput};

pub const STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID: &str = "431960";
const MAX_LIBRARY_ITEMS: usize = 1500;
const MAX_SCAN_VISITED_DIRS: usize = 6000;
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "svg", "gif"];
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "webm", "mkv", "mov", "m4v", "avi"];

#[derive(Debug, Error)]
pub enum WallpaperError {
    #[error("wallpaper I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("wallpaper JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid wallpaper configuration: {0}")]
    InvalidConfig(String),
}

// ============================================================================
// 1. Lossless `~/.local/state/selandia-niri/wallpaper.json` Schema
// ============================================================================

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

impl Default for WallpaperAudioConfig {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 100,
        }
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
fn default_bool_true() -> bool {
    true
}
fn default_speed_1() -> f64 {
    1.0
}
fn default_hwdec_auto() -> String {
    "auto".to_string()
}

impl WallpaperEnginePrefs {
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

/// Supported wallpaper display/aspect-ratio adaptation modes across resolutions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFitMode {
    /// Automatically choose `Cover` when aspect ratios are close (`<= 1.25x` mismatch)
    /// and `Contain` when wildly different (e.g. portrait/square on 16:9) so subjects are never cut off.
    #[default]
    Auto,
    /// Proportional fill covering the entire display edge-to-edge (may crop excess margins).
    Cover,
    /// Proportional fit showing 100% of the wallpaper with no cropping.
    Contain,
    /// Non-proportional stretch filling the exact display bounds.
    Stretch,
    /// Native 1:1 centered size (scaled down proportionally if larger than the display).
    Center,
}

impl WallpaperFitMode {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Cover,
        Self::Contain,
        Self::Stretch,
        Self::Center,
    ];

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "smart" | "adaptive" | "" => Self::Auto,
            "cover" | "fill" | "crop" => Self::Cover,
            "contain" | "fit" | "letterbox" | "inside" => Self::Contain,
            "stretch" | "fill-stretch" | "fill_stretch" | "distort" => Self::Stretch,
            "center" | "original" | "original_center" | "none" | "unscaled" => Self::Center,
            _ => Self::Auto,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cover => "cover",
            Self::Contain => "contain",
            Self::Stretch => "stretch",
            Self::Center => "center",
        }
    }

    /// Corresponding `--scaling` argument for `linux-wallpaperengine`.
    pub const fn as_lwe_scaling(self) -> &'static str {
        match self {
            Self::Auto | Self::Cover => "fill",
            Self::Contain | Self::Center => "fit",
            Self::Stretch => "stretch",
        }
    }
}

/// Resolve `WallpaperFitMode::Auto` against known `(media_w, media_h)` and `(output_w, output_h)`.
///
/// Aspect mismatch threshold `1.25` keeps `16:10` (`1.60`) and `16:9` (`1.78`, mismatch `1.11`)
/// full-bleed `Cover`, while switching portrait (`9:16`, `747x1200`), square (`1:1`), `4:3` (`1.33`),
/// and super-ultrawide (`32:9`) on a `16:9` monitor cleanly to `Contain` so nothing gets chopped off.
pub fn resolve_effective_fit_mode(
    requested: WallpaperFitMode,
    media_dims: Option<(u32, u32)>,
    output_dims: Option<(u32, u32)>,
) -> WallpaperFitMode {
    if requested != WallpaperFitMode::Auto {
        return requested;
    }
    if let (Some((mw, mh)), Some((ow, oh))) = (media_dims, output_dims)
        && mw > 0
        && mh > 0
        && ow > 0
        && oh > 0
    {
        let media_ar = f64::from(mw) / f64::from(mh);
        let out_ar = f64::from(ow) / f64::from(oh);
        let mismatch = (media_ar / out_ar).max(out_ar / media_ar);
        if mismatch <= 1.25 {
            WallpaperFitMode::Cover
        } else {
            WallpaperFitMode::Contain
        }
    } else {
        // Safe default when media dimensions are not yet decoded (live video refines via mpv IPC).
        WallpaperFitMode::Contain
    }
}

/// Compute destination `(x, y, width, height, resolved_mode)` inside `(viewport_w, viewport_h)`
/// matching mpv's `video-align-x` / `video-align-y` (`-1.0` top/left .. `0.0` center .. `+1.0` bottom/right)
/// and linear `zoom` (`0.5..=2.5`).
pub fn compute_wallpaper_draw_rect(
    viewport_w: f64,
    viewport_h: f64,
    media_w: f64,
    media_h: f64,
    display: &WallpaperDisplayPrefs,
) -> (f64, f64, f64, f64, WallpaperFitMode) {
    let vw = viewport_w.max(1.0);
    let vh = viewport_h.max(1.0);
    let mw = media_w.max(1.0);
    let mh = media_h.max(1.0);

    let requested = display.fit_mode();
    let effective = resolve_effective_fit_mode(
        requested,
        Some((mw.round() as u32, mh.round() as u32)),
        Some((vw.round() as u32, vh.round() as u32)),
    );

    let (base_w, base_h) = match effective {
        WallpaperFitMode::Stretch => (vw, vh),
        WallpaperFitMode::Cover | WallpaperFitMode::Auto => {
            let scale = (vw / mw).max(vh / mh);
            (mw * scale, mh * scale)
        }
        WallpaperFitMode::Contain => {
            let scale = (vw / mw).min(vh / mh);
            (mw * scale, mh * scale)
        }
        WallpaperFitMode::Center => {
            let scale = (vw / mw).min(vh / mh).min(1.0);
            (mw * scale, mh * scale)
        }
    };

    let zoom = display.clamped_zoom();
    let draw_w = base_w * zoom;
    let draw_h = base_h * zoom;
    let ax = display.clamped_align_x();
    let ay = display.clamped_align_y();
    let x = (vw - draw_w) * (0.5 + 0.5 * ax);
    let y = (vh - draw_h) * (0.5 + 0.5 * ay);
    (x, y, draw_w, draw_h, effective)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallpaperDisplayPrefs {
    #[serde(default = "default_fill_mode")]
    pub mode: String,
    #[serde(default)]
    pub align_x: f64,
    #[serde(default)]
    pub align_y: f64,
    #[serde(default = "default_zoom_1")]
    pub zoom: f64,
    #[serde(default = "default_bool_true")]
    pub blur_backdrop: bool,
    #[serde(default = "default_bg_color")]
    pub bg_color: String,
    #[serde(default = "default_crossfade")]
    pub transition: String,
    /// Crossfade duration in seconds (e.g. `0.6`).
    #[serde(default = "default_duration_0_6")]
    pub duration: f64,
}

fn default_fill_mode() -> String {
    "auto".to_string()
}
fn default_zoom_1() -> f64 {
    1.0
}
fn default_bg_color() -> String {
    "#0b0f14".to_string()
}
fn default_crossfade() -> String {
    "fade".to_string()
}
fn default_duration_0_6() -> f64 {
    0.6
}

impl WallpaperDisplayPrefs {
    pub fn fit_mode(&self) -> WallpaperFitMode {
        WallpaperFitMode::parse(&self.mode)
    }

    pub fn clamped_align_x(&self) -> f64 {
        if self.align_x.is_finite() {
            self.align_x.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn clamped_align_y(&self) -> f64 {
        if self.align_y.is_finite() {
            self.align_y.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn clamped_zoom(&self) -> f64 {
        if self.zoom.is_finite() && self.zoom > 0.0 {
            self.zoom.clamp(0.5, 2.5)
        } else {
            1.0
        }
    }

    /// Return sanitized `#RRGGBB` color string safe for mpv `--background-color` and GTK4 RGBA.
    pub fn sanitized_bg_hex(&self) -> String {
        let trimmed = self.bg_color.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            format!("#{}", hex.to_ascii_lowercase())
        } else if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            format!("#{}", hex[2..].to_ascii_lowercase())
        } else {
            default_bg_color()
        }
    }

    /// Parse `sanitized_bg_hex` into `(r, g, b)` normalized `0.0..=1.0`.
    pub fn bg_rgb_f32(&self) -> (f32, f32, f32) {
        let hex = self.sanitized_bg_hex();
        let bytes = &hex.as_bytes()[1..];
        let parse_pair = |lo: usize| -> f32 {
            let s = std::str::from_utf8(&bytes[lo..lo + 2]).unwrap_or("0b");
            f32::from(u8::from_str_radix(s, 16).unwrap_or(11)) / 255.0
        };
        (parse_pair(0), parse_pair(2), parse_pair(4))
    }
}

impl Default for WallpaperDisplayPrefs {
    fn default() -> Self {
        Self {
            mode: default_fill_mode(),
            align_x: 0.0,
            align_y: 0.0,
            zoom: 1.0,
            blur_backdrop: true,
            bg_color: default_bg_color(),
            transition: default_crossfade(),
            duration: 0.6,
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

/// Complete representation of `~/.local/state/selandia-niri/wallpaper.json`
/// preserving all Workshop `scene_properties`, `wallpaper_properties`, `playlists`, and `presets`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WallpaperStateFile {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(default)]
    pub selection: Option<WallpaperSelectionEntry>,
    #[serde(default)]
    pub audio: WallpaperAudioConfig,
    #[serde(default)]
    pub playlist: WallpaperPlaylistConfig,
    #[serde(default)]
    pub rating_filter: WallpaperRatingFilter,
    #[serde(default)]
    pub display: WallpaperDisplayPrefs,
    #[serde(default)]
    pub engine: WallpaperEnginePrefs,
    #[serde(default)]
    pub favorites: Vec<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub manual_paused: bool,
    #[serde(default)]
    pub auto_pause_reasons: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl WallpaperStateFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("wallpaper.json")
    }

    pub fn load_from(path: &Path) -> Result<Self, WallpaperError> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        Ok(serde_json::from_str(stripped)?)
    }

    pub fn load_default() -> Self {
        Self::load_from(&Self::default_path()).unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> Result<(), WallpaperError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(WallpaperError::InvalidConfig(
                "wallpaper.json exceeds 4 MiB safety limit".into(),
            ));
        }
        atomic_write_private(path, &bytes)?;
        Ok(())
    }

    pub fn is_favorite(&self, path_or_id: &str) -> bool {
        self.favorites.iter().any(|fav| {
            fav == path_or_id
                || (!path_or_id.is_empty() && fav.ends_with(&format!("/{path_or_id}")))
        })
    }

    pub fn toggle_favorite(&mut self, canonical_path: &str) -> bool {
        if let Some(idx) = self.favorites.iter().position(|f| f == canonical_path) {
            self.favorites.remove(idx);
            false
        } else {
            self.favorites.push(canonical_path.to_string());
            true
        }
    }

    /// Return `true` when `canonical_key` is present in the curated `playlist.items` queue.
    pub fn is_in_playlist(&self, canonical_key: &str) -> bool {
        self.playlist
            .items
            .iter()
            .any(|entry| entry.path == canonical_key)
    }

    /// Add or remove `canonical_key` from the curated `playlist.items` queue (deduplicated).
    /// Returns `true` when added and `false` when removed.
    pub fn toggle_playlist_item(&mut self, canonical_key: &str, mode: &str) -> bool {
        if self
            .playlist
            .items
            .iter()
            .any(|entry| entry.path == canonical_key)
        {
            self.playlist
                .items
                .retain(|entry| entry.path != canonical_key);
            false
        } else {
            self.playlist.items.push(WallpaperPlaylistEntry {
                path: canonical_key.to_string(),
                mode: mode.to_string(),
            });
            true
        }
    }

    /// Add a local wallpaper folder or media file path to `roots` (deduplicated).
    pub fn add_root_path(&mut self, raw_path: &Path) -> bool {
        let canonical = fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
        let text = canonical.to_string_lossy().into_owned();
        if text.trim().is_empty() || self.roots.iter().any(|r| r == &text) {
            return false;
        }
        self.roots.push(text);
        true
    }

    /// Remove a local wallpaper folder or file path from `roots`.
    pub fn remove_root_path(&mut self, target: &str) -> bool {
        let before = self.roots.len();
        self.roots.retain(|r| r != target);
        self.roots.len() != before
    }

    /// Return per-wallpaper alignment override (`"auto"` / `"cover"` / `"contain"` / `"stretch"` / `"center"`)
    /// saved in `wallpaper_properties[canonical_key].alignment`, if set.
    pub fn per_wallpaper_alignment(&self, canonical_key: &str) -> Option<WallpaperFitMode> {
        let obj = self
            .extra
            .get("wallpaper_properties")
            .and_then(Value::as_object)?
            .get(canonical_key)
            .and_then(Value::as_object)?;
        let raw = obj.get("alignment").and_then(Value::as_str)?.trim();
        if raw.is_empty() {
            None
        } else {
            Some(WallpaperFitMode::parse(raw))
        }
    }

    /// Merge optional per-wallpaper overrides from `wallpaper_properties[canonical_key]`
    /// onto global `self.display`.
    pub fn effective_display_for(&self, canonical_key: Option<&str>) -> WallpaperDisplayPrefs {
        let mut out = self.display.clone();
        let Some(key) = canonical_key.map(str::trim).filter(|s| !s.is_empty()) else {
            return out;
        };
        let Some(entry) = self
            .extra
            .get("wallpaper_properties")
            .and_then(Value::as_object)
            .and_then(|map| map.get(key))
            .and_then(Value::as_object)
        else {
            return out;
        };
        if let Some(raw_align) = entry.get("alignment").and_then(Value::as_str) {
            let trimmed = raw_align.trim();
            if !trimmed.is_empty() {
                out.mode = WallpaperFitMode::parse(trimmed).as_str().to_string();
            }
        }
        if let Some(ax) = entry.get("align_x").and_then(Value::as_f64)
            && ax.is_finite()
        {
            out.align_x = ax.clamp(-1.0, 1.0);
        }
        if let Some(ay) = entry.get("align_y").and_then(Value::as_f64)
            && ay.is_finite()
        {
            out.align_y = ay.clamp(-1.0, 1.0);
        }
        if let Some(z) = entry.get("zoom").and_then(Value::as_f64)
            && z.is_finite()
            && z > 0.0
        {
            out.zoom = z.clamp(0.5, 2.5);
        }
        if let Some(blur) = entry.get("blur_backdrop").and_then(Value::as_bool) {
            out.blur_backdrop = blur;
        }
        out
    }

    /// Update or clear `wallpaper_properties[canonical_key]` alignment while preserving
    /// any existing shader/color keys (`brightness`, `contrast`, `speed`, `schemecolor`, etc.).
    pub fn set_per_wallpaper_alignment(
        &mut self,
        canonical_key: &str,
        mode_override: Option<WallpaperFitMode>,
    ) {
        let key = canonical_key.trim();
        if key.is_empty() {
            return;
        }
        let props = self
            .extra
            .entry("wallpaper_properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !props.is_object() {
            *props = Value::Object(Map::new());
        }
        let Some(map) = props.as_object_mut() else {
            return;
        };
        match mode_override {
            Some(mode) => {
                let entry = map
                    .entry(key.to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if !entry.is_object() {
                    *entry = Value::Object(Map::new());
                }
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert(
                        "alignment".to_string(),
                        Value::String(mode.as_str().to_string()),
                    );
                }
            }
            None => {
                if let Some(obj) = map.get_mut(key).and_then(Value::as_object_mut) {
                    obj.insert("alignment".to_string(), Value::String(String::new()));
                }
            }
        }
    }

    /// Return sorted `(property_key, string_value)` overrides stored under
    /// `extra["scene_properties"][canonical_key]` for `linux-wallpaperengine --set-property`.
    pub fn scene_properties_for(&self, canonical_key: &str) -> Vec<(String, String)> {
        let trimmed = canonical_key.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Vec::new();
        }
        let Some(root) = self.extra.get("scene_properties").and_then(Value::as_object) else {
            return Vec::new();
        };
        let entry = root.get(trimmed).or_else(|| {
            root.iter()
                .find(|(k, _)| k.trim().trim_end_matches('/') == trimmed)
                .map(|(_, v)| v)
        });
        let Some(map) = entry.and_then(Value::as_object) else {
            return Vec::new();
        };
        let mut pairs: Vec<(String, String)> = map
            .iter()
            .filter_map(|(k, v)| {
                let key = k.trim();
                if key.is_empty() || key.contains('=') || key.contains('\0') {
                    return None;
                }
                let val_str = match v {
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => if *b { "1" } else { "0" }.to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                if val_str.contains('\0') {
                    return None;
                }
                Some((key.to_string(), val_str))
            })
            .collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        pairs
    }

    /// Return a single overridden scene property string value, if present.
    pub fn scene_property_value(&self, canonical_key: &str, prop_key: &str) -> Option<String> {
        self.scene_properties_for(canonical_key)
            .into_iter()
            .find(|(k, _)| k == prop_key)
            .map(|(_, v)| v)
    }

    /// Persist a single per-scene property override into `extra["scene_properties"][canonical_key]`.
    pub fn set_scene_property(&mut self, canonical_key: &str, prop_key: &str, value: &str) {
        let key = canonical_key.trim().trim_end_matches('/');
        let pkey = prop_key.trim();
        if key.is_empty() || pkey.is_empty() || pkey.contains('=') || pkey.contains('\0') {
            return;
        }
        let root = self
            .extra
            .entry("scene_properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !root.is_object() {
            *root = Value::Object(Map::new());
        }
        let Some(root_map) = root.as_object_mut() else {
            return;
        };
        let entry = root_map
            .entry(key.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(obj) = entry.as_object_mut() {
            obj.insert(pkey.to_string(), Value::String(value.to_string()));
        }
    }

    /// Clear all saved `scene_properties` overrides for `canonical_key`.
    pub fn reset_scene_properties(&mut self, canonical_key: &str) -> bool {
        let key = canonical_key.trim().trim_end_matches('/');
        if key.is_empty() {
            return false;
        }
        let Some(root_map) = self
            .extra
            .get_mut("scene_properties")
            .and_then(Value::as_object_mut)
        else {
            return false;
        };
        let before = root_map.len();
        root_map.retain(|k, _| k.trim().trim_end_matches('/') != key);
        root_map.len() != before
    }

    /// Extract Workshop `431960` root hints embedded in `assets`, `scene_properties`, or `wallpaper_properties`.
    pub fn embedded_workshop_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(ref assets) = self.assets
            && let Some(idx) = assets.find("/steamapps/")
        {
            let base = PathBuf::from(&assets[..idx]);
            roots.push(base.join("steamapps/workshop/content/431960"));
            roots.push(base.join("steamapps/common/wallpaper_engine/projects/myprojects"));
        }

        for map_key in ["scene_properties", "wallpaper_properties"] {
            if let Some(obj) = self.extra.get(map_key).and_then(Value::as_object) {
                for item_path in obj.keys() {
                    if let Some(idx) = item_path.find("/workshop/content/431960") {
                        let root =
                            PathBuf::from(&item_path[..idx + "/workshop/content/431960".len()]);
                        if !roots.contains(&root) {
                            roots.push(root);
                        }
                    }
                }
            }
        }
        roots
    }
}

fn atomic_write_private(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static WP_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper.json");
    for _ in 0..16 {
        let seq = WP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = parent.join(format!(".{base_name}.selandia-wp-tmp-{pid}-{nonce}-{seq}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                if let Err(err) = fs::rename(&tmp, target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to create unique atomic temp file",
    ))
}

// ============================================================================
// 2. Steam Workshop `431960` (`project.json`) & Local Wallpaper Library Scanner
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperKind {
    Image,
    Video,
    Scene,
    Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperSource {
    Local,
    SteamWorkshop,
    WallpaperEngineDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperResolution {
    Uhd4K,
    Qhd2K,
    Fhd1080p,
    Ultrawide,
    Portrait,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectCategory {
    Standard16x9,
    Ultrawide21x9,
    Portrait,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperItem {
    pub id: String,
    pub workshop_id: Option<String>,
    pub title: String,
    pub kind: WallpaperKind,
    pub source: WallpaperSource,
    /// Project folder for Workshop items, or parent folder for standalone files.
    pub canonical_key: String,
    pub project_dir: Option<PathBuf>,
    pub media_path: PathBuf,
    pub preview_path: Option<PathBuf>,
    pub tags: Vec<String>,
    pub resolution: WallpaperResolution,
    pub dimensions: Option<(u32, u32)>,
    pub aspect: AspectCategory,
    pub content_rating: String,
    pub favorite: bool,
    pub file_size_bytes: u64,
    pub modified_unix_secs: u64,
}

impl WallpaperItem {
    /// Best static preview image path for thumbnails or fallback backdrop rendering.
    pub fn effective_preview_image(&self) -> Option<&Path> {
        if let Some(ref p) = self.preview_path
            && p.is_file()
        {
            return Some(p.as_path());
        }
        if self.kind == WallpaperKind::Image && self.media_path.is_file() {
            return Some(self.media_path.as_path());
        }
        self.preview_path.as_deref()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperBackendsInstalled {
    #[serde(default)]
    pub selandia_wallpaperd: bool,
    #[serde(default)]
    pub selandia_capture: bool,
    pub mpvpaper: bool,
    pub linux_wallpaperengine: bool,
    pub ffmpeg: bool,
}

/// Forward- and backward-compatible alias for [`WallpaperBackendsInstalled`].
pub type WallpaperToolchain = WallpaperBackendsInstalled;

impl WallpaperBackendsInstalled {
    pub fn detect() -> Self {
        Self {
            selandia_wallpaperd: resolve_suite_binary("selandia-wallpaperd").is_some(),
            selandia_capture: resolve_suite_binary("selandia-capture").is_some(),
            mpvpaper: command_in_path("mpvpaper"),
            linux_wallpaperengine: command_in_path("linux-wallpaperengine"),
            ffmpeg: command_in_path("ffmpeg"),
        }
    }

    /// Return `true` when any live video wallpaper renderer (`selandia-wallpaperd` or `mpvpaper`)
    /// is available on this system.
    pub const fn has_video_backend(&self) -> bool {
        self.selandia_wallpaperd || self.mpvpaper
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperLibrarySnapshot {
    pub items: Vec<WallpaperItem>,
    pub assets_dir: Option<PathBuf>,
    pub backends: WallpaperBackendsInstalled,
    pub scanned_roots: Vec<PathBuf>,
    pub truncated: bool,
}

/// Discover Steam root & secondary SteamLibrary folders from `libraryfolders.vdf`.
pub fn discover_steam_libraries(home_dir: Option<&Path>) -> Vec<PathBuf> {
    let home = home_dir
        .map(Path::to_path_buf)
        .or_else(|| env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/tmp"));

    let defaults = [home.join(".local/share/Steam"), home.join(".steam/steam")];
    let mut libs = Vec::new();

    for root in &defaults {
        if root.is_dir() {
            let resolved = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            if !libs.contains(&resolved) {
                libs.push(resolved);
            }
        }
        let vdf_path = root.join("steamapps/libraryfolders.vdf");
        if let Ok(meta) = fs::metadata(&vdf_path)
            && meta.len() <= 2_000_000
            && let Ok(vdf_text) = fs::read_to_string(&vdf_path)
        {
            for extracted in parse_vdf_library_paths(&vdf_text) {
                let p = PathBuf::from(extracted);
                if p.is_dir() {
                    let resolved = fs::canonicalize(&p).unwrap_or(p);
                    if !libs.contains(&resolved) {
                        libs.push(resolved);
                    }
                }
            }
        }
    }

    libs
}

/// Extract `"path" "/mnt/games/SteamLibrary"` entries from Valve KeyValues VDF text.
pub fn parse_vdf_library_paths(vdf_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in vdf_text.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix("\"path\"") else {
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('"') {
            continue;
        }
        let mut val = String::new();
        let mut chars = rest[1..].chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    val.push(escaped);
                }
            } else if ch == '"' {
                break;
            } else {
                val.push(ch);
            }
        }
        if val.starts_with('/') && !out.contains(&val) {
            out.push(val);
        }
    }
    out
}

/// Strictly fixed local wallpaper root directory (`~/Pictures/Wallpapers`).
pub fn default_local_wallpapers_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join("Pictures/Wallpapers"))
        .unwrap_or_else(|| PathBuf::from("Pictures/Wallpapers"))
}

const FULL_SHA256_MAX_BYTES: u64 = 64 * 1024 * 1024;
const LARGE_SAMPLE_BYTES: usize = 1024 * 1024;

fn is_supported_media_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&lower.as_str()) || VIDEO_EXTENSIONS.contains(&lower.as_str())
}

/// Compute a content SHA-256 fingerprint for deduplication using a fixed 64 KiB streaming buffer
/// (full SHA-256 for files `<= 64 MiB`; length + head 1 MiB + tail 1 MiB SHA-256 for huge videos `> 64 MiB`).
fn file_content_fingerprint_sha256(path: &Path) -> std::io::Result<(u64, String, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let meta = fs::metadata(path)?;
    let len = meta.len();
    let mut f = fs::File::open(path)?;
    let mut chunk = [0_u8; 64 * 1024];

    if len <= FULL_SHA256_MAX_BYTES {
        let mut hasher = Sha256Hasher::new();
        loop {
            let n = f.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            hasher.update(&chunk[..n]);
        }
        return Ok((len, hasher.finalize_hex(), true));
    }

    let mut hasher = Sha256Hasher::new();
    hasher.update(&len.to_le_bytes());
    let mut remain_head = LARGE_SAMPLE_BYTES;
    while remain_head > 0 {
        let want = remain_head.min(chunk.len());
        let n = f.read(&mut chunk[..want])?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
        remain_head -= n;
    }
    if len > LARGE_SAMPLE_BYTES as u64 {
        f.seek(SeekFrom::End(-(LARGE_SAMPLE_BYTES as i64)))?;
        let mut remain_tail = LARGE_SAMPLE_BYTES;
        while remain_tail > 0 {
            let want = remain_tail.min(chunk.len());
            let n = f.read(&mut chunk[..want])?;
            if n == 0 {
                break;
            }
            hasher.update(&chunk[..n]);
            remain_tail -= n;
        }
    }
    Ok((len, format!("large:{}", hasher.finalize_hex()), false))
}

fn files_byte_equal(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut fa = fs::File::open(a)?;
    let mut fb = fs::File::open(b)?;
    let mut ba = vec![0_u8; 256 * 1024];
    let mut bb = vec![0_u8; 256 * 1024];
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
        if ba[..na] != bb[..nb] {
            return Ok(false);
        }
    }
}

fn collect_local_media_files_sorted(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 3 || !dir.is_dir() {
        return;
    }
    if dir.join("project.json").is_file() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = entries.flatten().collect();
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with('.'))
        {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_local_media_files_sorted(&path, depth + 1, out);
        } else if ft.is_file() && is_supported_media_extension(&path) {
            out.push(path);
        }
    }
}

fn scan_local_wallpaper_duplicates(dir: &Path) -> Vec<(PathBuf, u64)> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    collect_local_media_files_sorted(dir, 0, &mut files);
    files.sort();

    let mut seen: HashMap<(u64, String), Vec<PathBuf>> = HashMap::new();
    let mut duplicates = Vec::new();
    for path in files {
        let Ok((len, fp, exact_hash)) = file_content_fingerprint_sha256(&path) else {
            continue;
        };
        let key = (len, fp);
        let is_dup = if let Some(existing_list) = seen.get(&key) {
            if exact_hash {
                true
            } else {
                existing_list
                    .iter()
                    .any(|prev| files_byte_equal(prev, &path).unwrap_or(false))
            }
        } else {
            false
        };
        if is_dup {
            duplicates.push((path, len));
        } else {
            seen.entry(key).or_default().push(path);
        }
    }
    duplicates
}

/// Preview exact duplicate media files inside `dir` using SHA-256 content hashes (keeping the
/// lexicographically first file for every identical payload) without modifying any files.
pub fn find_local_wallpaper_duplicates(dir: &Path) -> Result<Vec<(PathBuf, u64)>, WallpaperError> {
    Ok(scan_local_wallpaper_duplicates(dir))
}

/// Remove exact duplicate media files inside `dir` using SHA-256 content hashes (keeping the
/// lexicographically first file for every identical payload). Returns the number removed.
pub fn deduplicate_local_wallpapers_dir(dir: &Path) -> Result<usize, WallpaperError> {
    let duplicates = scan_local_wallpaper_duplicates(dir);
    let mut removed = 0_usize;
    for (path, _size) in duplicates {
        fs::remove_file(&path)?;
        removed += 1;
    }
    Ok(removed)
}

/// Import a standalone image or video file into the strictly fixed `~/Pictures/Wallpapers`
/// directory, deduplicating by SHA-256 content hash.
///
/// Returns `(dest_path, true)` when newly copied, or `(existing_path, false)` when `src` is
/// already inside `~/Pictures/Wallpapers` or matches an existing file byte-for-byte.
pub fn import_file_to_local_wallpapers_dir(src: &Path) -> Result<(PathBuf, bool), WallpaperError> {
    import_file_to_wallpapers_dir(src, &default_local_wallpapers_dir())
}

fn import_file_to_wallpapers_dir(
    src: &Path,
    dest_dir: &Path,
) -> Result<(PathBuf, bool), WallpaperError> {
    if !src.is_file() {
        return Err(WallpaperError::InvalidConfig(format!(
            "source wallpaper file does not exist: {}",
            src.display()
        )));
    }
    if !is_supported_media_extension(src) {
        return Err(WallpaperError::InvalidConfig(format!(
            "unsupported wallpaper file extension: {}",
            src.display()
        )));
    }
    fs::create_dir_all(dest_dir)?;
    let dest_root_canon = fs::canonicalize(dest_dir).unwrap_or_else(|_| dest_dir.to_path_buf());
    let src_canon = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    if src_canon.starts_with(&dest_root_canon) {
        return Ok((src_canon, false));
    }

    let (src_len, src_fp, src_exact) = file_content_fingerprint_sha256(&src_canon)?;
    let mut existing = Vec::new();
    collect_local_media_files_sorted(&dest_root_canon, 0, &mut existing);
    existing.sort();
    for cand in existing {
        let Ok(meta) = fs::metadata(&cand) else {
            continue;
        };
        if meta.len() != src_len {
            continue;
        }
        let Ok((_, cand_fp, _)) = file_content_fingerprint_sha256(&cand) else {
            continue;
        };
        if cand_fp == src_fp && (src_exact || files_byte_equal(&cand, &src_canon).unwrap_or(false)) {
            return Ok((cand, false));
        }
    }

    let orig_name = src
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.starts_with('.'))
        .unwrap_or("wallpaper.png");
    let stem = Path::new(orig_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("wallpaper");
    let ext = Path::new(orig_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png");

    let mut target = dest_root_canon.join(orig_name);
    let mut suffix = 2_u32;
    while target.exists() {
        target = dest_root_canon.join(format!("{stem}-{suffix}.{ext}"));
        suffix = suffix.saturating_add(1);
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dest_root_canon.join(format!(".selandia-import-{}-{nonce}.tmp", std::process::id()));
    if let Err(err) = fs::copy(&src_canon, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(WallpaperError::Io(err));
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(WallpaperError::Io(err));
    }
    Ok((target, true))
}

/// Option entry inside a Wallpaper Engine `combo` property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenePropertyOption {
    pub label: String,
    pub value: String,
}

/// Supported editable property kinds in Wallpaper Engine `project.json -> general.properties`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScenePropertyKind {
    Bool {
        default: bool,
    },
    Slider {
        default: f64,
        min: f64,
        max: f64,
        step: f64,
        precision: u8,
    },
    Combo {
        default: String,
        options: Vec<ScenePropertyOption>,
    },
    Color {
        default: String,
    },
    Text {
        default: String,
    },
}

/// Structured editable scene property parsed from `<project_dir>/project.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenePropertyDef {
    pub key: String,
    pub label: String,
    pub order: i64,
    pub index: i64,
    pub kind: ScenePropertyKind,
}

fn read_bounded_project_json(project_json_path: &Path) -> Option<(fs::Metadata, String)> {
    use std::io::Read;

    const MAX_PROJECT_JSON_BYTES: u64 = 2_000_000;
    let meta = fs::symlink_metadata(project_json_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_PROJECT_JSON_BYTES {
        return None;
    }
    let file = fs::File::open(project_json_path).ok()?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(MAX_PROJECT_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PROJECT_JSON_BYTES {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    Some((meta, text))
}

/// Parse editable `general.properties` (`bool`, `combo`, `slider`, `color`, `textinput`) from a
/// Wallpaper Engine `project.json` directory (UTF-8 BOM safe, resolves localization keys, strips
/// inline HTML markup, and drops non-editable decorative image banners).
pub fn parse_scene_properties(project_dir: &Path) -> Vec<ScenePropertyDef> {
    let pj = project_dir.join("project.json");
    let Some((_, raw)) = read_bounded_project_json(&pj) else {
        return Vec::new();
    };
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let Ok(json) = serde_json::from_str::<Value>(clean) else {
        return Vec::new();
    };
    let Some(general) = json.get("general").and_then(Value::as_object) else {
        return Vec::new();
    };
    let Some(raw_props) = general.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };

    let mut loc_map: HashMap<String, String> = HashMap::new();
    if let Some(loc_root) = general.get("localization").and_then(Value::as_object) {
        for lang in ["en-us", "en_us", "zh-chs", "zh-cn", "zh_cn"] {
            if let Some(block) = loc_root.get(lang).and_then(Value::as_object) {
                for (lk, lv) in block {
                    if let Some(s) = lv.as_str() {
                        loc_map.insert(lk.clone(), s.to_string());
                    }
                }
            }
        }
    }

    let mut defs = Vec::new();
    for (key, val) in raw_props {
        let Some(obj) = val.as_object() else {
            continue;
        };
        if key.trim().is_empty() || key.contains('=') || key.contains('\0') {
            continue;
        }
        let raw_type = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let raw_text = obj.get("text").and_then(Value::as_str).unwrap_or("");
        let (label, img_only) = clean_scene_prop_label(raw_text, key, &loc_map);

        let kind = match raw_type.as_str() {
            "bool" | "boolean" => {
                let default = match obj.get("value") {
                    Some(Value::Bool(b)) => *b,
                    Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
                    Some(Value::String(s)) => {
                        matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
                    }
                    _ => false,
                };
                ScenePropertyKind::Bool { default }
            }
            "slider" => {
                let mut min = json_to_finite_f64(obj.get("min")).unwrap_or(0.0);
                let mut max = json_to_finite_f64(obj.get("max")).unwrap_or(100.0);
                if max < min {
                    std::mem::swap(&mut min, &mut max);
                }
                if (max - min).abs() < f64::EPSILON {
                    max = min + 1.0;
                }
                let default = json_to_finite_f64(obj.get("value"))
                    .unwrap_or(min)
                    .clamp(min, max);
                let fraction = obj
                    .get("fraction")
                    .and_then(Value::as_bool)
                    .unwrap_or((max - min) <= 2.0);
                let precision = obj
                    .get("precision")
                    .and_then(Value::as_u64)
                    .map(|p| p.min(4) as u8)
                    .unwrap_or(if fraction { 2 } else { 0 });
                let raw_step = json_to_finite_f64(obj.get("step")).unwrap_or(0.0);
                let step = if raw_step > 0.0 {
                    raw_step
                } else if fraction {
                    10_f64.powi(-i32::from(precision.max(1)))
                } else {
                    1.0
                };
                ScenePropertyKind::Slider {
                    default,
                    min,
                    max,
                    step,
                    precision,
                }
            }
            "combo" => {
                let mut options = Vec::new();
                if let Some(arr) = obj.get("options").and_then(Value::as_array) {
                    for entry in arr {
                        let Some(opt_obj) = entry.as_object() else {
                            continue;
                        };
                        let opt_val = json_scalar_to_string(opt_obj.get("value"));
                        if opt_val.is_empty() {
                            continue;
                        }
                        let opt_raw_lbl = opt_obj
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or(&opt_val);
                        let (opt_lbl, _) = clean_scene_prop_label(opt_raw_lbl, &opt_val, &loc_map);
                        options.push(ScenePropertyOption {
                            label: if opt_lbl.is_empty() {
                                opt_val.clone()
                            } else {
                                opt_lbl
                            },
                            value: opt_val,
                        });
                    }
                }
                if options.is_empty() {
                    continue;
                }
                let default_raw = json_scalar_to_string(obj.get("value"));
                let default = if default_raw.is_empty() {
                    options[0].value.clone()
                } else {
                    default_raw
                };
                ScenePropertyKind::Combo { default, options }
            }
            "color" => {
                let default = obj
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("1 1 1")
                    .to_string();
                ScenePropertyKind::Color { default }
            }
            "textinput" => {
                let default = json_scalar_to_string(obj.get("value"));
                ScenePropertyKind::Text { default }
            }
            // Skip non-editable visual headings/separators (`text`, `group`), texture pickers, and files.
            _ => continue,
        };

        if img_only && label.is_empty() {
            continue;
        }
        let order = json_to_finite_f64(obj.get("order"))
            .map(|n| n.round() as i64)
            .unwrap_or(9999);
        let index = json_to_finite_f64(obj.get("index"))
            .map(|n| n.round() as i64)
            .unwrap_or(9999);
        defs.push(ScenePropertyDef {
            key: key.clone(),
            label: if label.is_empty() { key.clone() } else { label },
            order,
            index,
            kind,
        });
    }

    defs.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.index.cmp(&b.index))
            .then_with(|| a.key.cmp(&b.key))
    });
    defs
}

fn json_to_finite_f64(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    let num = match val {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    num.is_finite().then_some(num)
}

fn json_scalar_to_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => if *b { "1" } else { "0" }.to_string(),
        _ => String::new(),
    }
}

fn clean_scene_prop_label(
    raw_text: &str,
    key: &str,
    loc_map: &HashMap<String, String>,
) -> (String, bool) {
    let mut text = raw_text.trim().to_string();
    if let Some(localized) = loc_map.get(&text) {
        text = localized.trim().to_string();
    }
    if text == "ui_browse_properties_scheme_color" || key == "schemecolor" {
        return ("Scheme Color".to_string(), false);
    }
    if text.starts_with("ui_browse_properties_") {
        text = key.to_string();
    }
    let lower = text.to_ascii_lowercase();
    let had_img = lower.contains("<img");
    let stripped = strip_simple_html_tags(&text);
    let unescaped = stripped
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let collapsed = unescaped.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return (if had_img { String::new() } else { key.to_string() }, had_img);
    }
    let truncated: String = collapsed.chars().take(96).collect();
    (truncated, false)
}

fn strip_simple_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Scan the strictly fixed local wallpaper directory (`~/Pictures/Wallpapers`, deduplicated by
/// SHA-256 content hash) AND all Steam Workshop `431960` libraries.
pub fn scan_wallpaper_library(
    state: &WallpaperStateFile,
    _extra_roots: &[PathBuf],
) -> WallpaperLibrarySnapshot {
    let local_root = default_local_wallpapers_dir();
    let _ = fs::create_dir_all(&local_root);

    let mut roots: Vec<PathBuf> = vec![local_root];
    let mut push_unique = |p: PathBuf| {
        if !roots.contains(&p) {
            roots.push(p);
        }
    };

    for emb in state.embedded_workshop_roots() {
        push_unique(emb);
    }

    let steam_libs = discover_steam_libraries(None);
    let mut detected_assets: Option<PathBuf> = state
        .assets
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir());

    for lib in &steam_libs {
        let engine_dir = lib.join("steamapps/common/wallpaper_engine");
        if detected_assets.is_none() {
            let candidate_assets = engine_dir.join("assets");
            if candidate_assets.is_dir() {
                detected_assets = Some(candidate_assets);
            }
        }
        push_unique(
            lib.join("steamapps/workshop/content")
                .join(STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID),
        );
        push_unique(engine_dir.join("projects/myprojects"));
    }

    let mut items_by_key: HashMap<String, WallpaperItem> = HashMap::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut scanned_roots = Vec::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        scanned_roots.push(root.clone());
        scan_dir_recursive(
            &root,
            0,
            state,
            &mut visited_dirs,
            &mut items_by_key,
        );
        if items_by_key.len() >= MAX_LIBRARY_ITEMS || visited_dirs.len() >= MAX_SCAN_VISITED_DIRS {
            break;
        }
    }

    let truncated =
        items_by_key.len() >= MAX_LIBRARY_ITEMS || visited_dirs.len() >= MAX_SCAN_VISITED_DIRS;
    let mut raw_items: Vec<WallpaperItem> = items_by_key.into_values().collect();
    // Deduplicate local standalone files by SHA-256 content hash in deterministic path order;
    // skip disk reads & hashing for files whose exact `file_size_bytes` appears only once.
    raw_items.sort_by(|a, b| a.canonical_key.cmp(&b.canonical_key));
    let mut local_size_counts: HashMap<u64, usize> = HashMap::new();
    for item in &raw_items {
        if item.source == WallpaperSource::Local && item.project_dir.is_none() {
            *local_size_counts.entry(item.file_size_bytes).or_insert(0) += 1;
        }
    }
    let mut seen_local_hashes: HashSet<(u64, String)> = HashSet::new();
    let mut items = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        if item.source == WallpaperSource::Local
            && item.project_dir.is_none()
            && local_size_counts
                .get(&item.file_size_bytes)
                .copied()
                .unwrap_or(0)
                > 1
            && let Ok((len, fp, _)) = file_content_fingerprint_sha256(&item.media_path)
            && !seen_local_hashes.insert((len, fp))
        {
            continue;
        }
        items.push(item);
    }

    sort_wallpaper_items(&mut items);

    WallpaperLibrarySnapshot {
        items,
        assets_dir: detected_assets,
        backends: WallpaperBackendsInstalled::detect(),
        scanned_roots,
        truncated,
    }
}

fn sort_wallpaper_items(items: &mut [WallpaperItem]) {
    items.sort_by_cached_key(|item| {
        (
            !item.favorite,
            item.title.to_lowercase(),
            item.canonical_key.clone(),
        )
    });
}

/// Scan ONLY the explicitly supplied `explicit_roots` without auto-adding host Steam or `~/Pictures` folders.
pub fn scan_wallpaper_roots_isolated(
    state: &WallpaperStateFile,
    explicit_roots: &[PathBuf],
) -> WallpaperLibrarySnapshot {
    let mut items_by_key: HashMap<String, WallpaperItem> = HashMap::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut scanned_roots = Vec::new();

    for root in explicit_roots {
        if !root.is_dir() {
            continue;
        }
        scanned_roots.push(root.clone());
        scan_dir_recursive(
            root,
            0,
            state,
            &mut visited_dirs,
            &mut items_by_key,
        );
    }

    let mut items: Vec<WallpaperItem> = items_by_key.into_values().collect();
    sort_wallpaper_items(&mut items);

    WallpaperLibrarySnapshot {
        items,
        assets_dir: None,
        backends: WallpaperBackendsInstalled::detect(),
        scanned_roots,
        truncated: false,
    }
}

fn scan_dir_recursive(
    dir: &Path,
    depth: usize,
    state: &WallpaperStateFile,
    visited: &mut HashSet<PathBuf>,
    out: &mut HashMap<String, WallpaperItem>,
) {
    if depth > 3 || out.len() >= MAX_LIBRARY_ITEMS || visited.len() >= MAX_SCAN_VISITED_DIRS {
        return;
    }
    if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) && depth > 0 {
        return;
    }
    let resolved = if depth == 0 {
        fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    };
    if !visited.insert(resolved.clone()) {
        return;
    }

    let project_json = resolved.join("project.json");
    if project_json.is_file() {
        if let Some(item) = parse_workshop_project_dir(&resolved, &project_json, state) {
            out.insert(item.canonical_key.clone(), item);
        }
        return;
    }

    let Ok(entries) = fs::read_dir(&resolved) else {
        return;
    };
    let mut children: Vec<_> = entries.flatten().collect();
    children.sort_by_key(|e| e.file_name());

    for entry in children {
        if out.len() >= MAX_LIBRARY_ITEMS {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with('.'))
        {
            continue;
        }
        if ft.is_dir() {
            scan_dir_recursive(&path, depth + 1, state, visited, out);
        } else if ft.is_file()
            && let Some(item) = describe_standalone_media_file(&path, state)
        {
            out.insert(item.canonical_key.clone(), item);
        }
    }
}

/// Parse a Wallpaper Engine / Steam Workshop `431960/<id>/project.json` directory.
pub fn parse_workshop_project_dir(
    project_dir: &Path,
    project_json_path: &Path,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    let (meta_stat, raw) = read_bounded_project_json(project_json_path)?;
    let clean_raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let json: Value = serde_json::from_str(clean_raw).ok()?;
    let obj = json.as_object()?;

    let raw_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("scene")
        .trim()
        .to_ascii_lowercase();

    // Never execute untrusted `application` projects (mirrors legacy security rule).
    let kind = match raw_type.as_str() {
        "video" => WallpaperKind::Video,
        "image" => WallpaperKind::Image,
        "web" => WallpaperKind::Web,
        "scene" | "" => WallpaperKind::Scene,
        "application" => return None,
        _ => WallpaperKind::Scene,
    };

    let folder_name = project_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper");

    let workshop_id = obj
        .get("workshopid")
        .and_then(|v| {
            v.as_str()
                .map(ToOwned::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .or_else(|| {
            if folder_name.chars().all(|c| c.is_ascii_digit()) {
                Some(folder_name.to_string())
            } else {
                None
            }
        });

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(folder_name)
        .to_string();

    let base_resolved = fs::canonicalize(project_dir).ok()?;
    let file_rel = obj.get("file").and_then(Value::as_str).unwrap_or("");
    let media_path = resolve_safe_child_file_canonical(&base_resolved, project_dir, file_rel)
        .unwrap_or_else(|| project_dir.to_path_buf());

    // If `type` was omitted/generic but `file` is clearly a video or image, refine `kind`.
    let refined_kind = if let Some(ext) = media_path.extension().and_then(|e| e.to_str()) {
        let ext_lower = ext.to_ascii_lowercase();
        if VIDEO_EXTENSIONS.contains(&ext_lower.as_str()) {
            WallpaperKind::Video
        } else if kind == WallpaperKind::Image || IMAGE_EXTENSIONS.contains(&ext_lower.as_str()) && raw_type == "image" {
            WallpaperKind::Image
        } else {
            kind
        }
    } else {
        kind
    };

    let preview_rel = obj.get("preview").and_then(Value::as_str).unwrap_or("");
    let preview_path = resolve_safe_child_file_canonical(&base_resolved, project_dir, preview_rel)
        .or_else(|| {
            for fallback_name in ["preview.jpg", "preview.png", "preview.webp", "preview.gif"] {
                if let Some(safe) =
                    resolve_safe_child_file_canonical(&base_resolved, project_dir, fallback_name)
                {
                    return Some(safe);
                }
            }
            None
        });

    let mut tags = Vec::new();
    if let Some(arr) = obj.get("tags").and_then(Value::as_array) {
        for t in arr {
            if let Some(s) = t.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                tags.push(s.to_string());
            }
        }
    } else if let Some(s) = obj.get("tags").and_then(Value::as_str) {
        for part in s.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                tags.push(trimmed.to_string());
            }
        }
    }

    let content_rating = obj
        .get("contentrating")
        .and_then(Value::as_str)
        .unwrap_or("Everyone")
        .to_string();

    let dimensions = preview_path
        .as_deref()
        .and_then(sniff_file_dimensions_fast);
    let (resolution, aspect) = classify_resolution_and_aspect(&tags, dimensions);

    let dir_str = project_dir.to_string_lossy().into_owned();
    let source = if workshop_id.is_some() || dir_str.contains("/workshop/content/431960/") {
        WallpaperSource::SteamWorkshop
    } else if dir_str.contains("/defaultprojects/") {
        WallpaperSource::WallpaperEngineDefault
    } else {
        WallpaperSource::Local
    };

    let id = workshop_id
        .clone()
        .unwrap_or_else(|| sha256_hex(dir_str.as_bytes())[..16].to_string());
    let favorite = state.is_favorite(&dir_str)
        || workshop_id
            .as_deref()
            .is_some_and(|wid| state.is_favorite(wid));

    let media_meta = fs::metadata(&media_path).unwrap_or(meta_stat);
    let file_size_bytes = media_meta.len();
    let modified_unix_secs = media_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());

    Some(WallpaperItem {
        id,
        workshop_id,
        title,
        kind: refined_kind,
        source,
        canonical_key: dir_str,
        project_dir: Some(project_dir.to_path_buf()),
        media_path,
        preview_path,
        tags,
        resolution,
        dimensions,
        aspect,
        content_rating,
        favorite,
        file_size_bytes,
        modified_unix_secs,
    })
}

fn resolve_safe_child_file_canonical(
    base_resolved: &Path,
    base_dir: &Path,
    rel_raw: &str,
) -> Option<PathBuf> {
    let cleaned = rel_raw.trim().replace('\\', "/");
    if cleaned.is_empty() || cleaned.starts_with('/') {
        return None;
    }
    let joined = base_dir.join(&cleaned);
    let resolved = fs::canonicalize(&joined).ok()?;
    if resolved.starts_with(base_resolved) && resolved.is_file() {
        Some(resolved)
    } else {
        None
    }
}

#[allow(dead_code)]
fn resolve_safe_child_file(base_dir: &Path, rel_raw: &str) -> Option<PathBuf> {
    let base_resolved = fs::canonicalize(base_dir).ok()?;
    resolve_safe_child_file_canonical(&base_resolved, base_dir, rel_raw)
}

pub fn describe_standalone_media_file(
    path: &Path,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    let kind = if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        WallpaperKind::Image
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        WallpaperKind::Video
    } else {
        return None;
    };

    let meta = fs::metadata(path).ok()?;
    let path_str = path.to_string_lossy().into_owned();
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper")
        .replace(['_', '-'], " ");

    let dimensions = if kind == WallpaperKind::Image {
        sniff_file_dimensions_fast(path)
    } else {
        None
    };
    let (resolution, aspect) = classify_resolution_and_aspect(&[], dimensions);
    let preview_path = (kind == WallpaperKind::Image).then(|| path.to_path_buf());
    let id = sha256_hex(path_str.as_bytes())[..16].to_string();
    let favorite = state.is_favorite(&path_str);
    let modified_unix_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());

    Some(WallpaperItem {
        id,
        workshop_id: None,
        title,
        kind,
        source: WallpaperSource::Local,
        canonical_key: path_str,
        project_dir: None,
        media_path: path.to_path_buf(),
        preview_path,
        tags: Vec::new(),
        resolution,
        dimensions,
        aspect,
        content_rating: "Everyone".to_string(),
        favorite,
        file_size_bytes: meta.len(),
        modified_unix_secs,
    })
}

fn sniff_file_dimensions_fast(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    // EXIF-rich JPEGs often place SOF0/SOF2 past 4 KiB; read up to 64 KiB for JPEG headers.
    let cap = if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
    {
        65_536
    } else {
        4096
    };
    let mut header = vec![0_u8; cap];
    let n = f.read(&mut header).ok()?;
    if n < 24 {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "",
    };
    sniff_image_dimensions(mime, &header[..n])
}

fn classify_resolution_and_aspect(
    tags: &[String],
    dims: Option<(u32, u32)>,
) -> (WallpaperResolution, AspectCategory) {
    let joined = tags.join(" ").to_ascii_lowercase();

    let mut aspect = if joined.contains("ultrawide")
        || joined.contains("3440 x 1440")
        || joined.contains("2560 x 1080")
        || joined.contains("21:9")
        || joined.contains("32:9")
    {
        AspectCategory::Ultrawide21x9
    } else if joined.contains("portrait") || joined.contains("mobile") {
        AspectCategory::Portrait
    } else {
        AspectCategory::Standard16x9
    };

    let mut res = if joined.contains("3840 x 2160") || joined.contains("4k") || joined.contains("wuhd") {
        WallpaperResolution::Uhd4K
    } else if joined.contains("2560 x 1440") || joined.contains("2k") {
        WallpaperResolution::Qhd2K
    } else if joined.contains("1920 x 1080") || joined.contains("1080") {
        WallpaperResolution::Fhd1080p
    } else if aspect == AspectCategory::Ultrawide21x9 {
        WallpaperResolution::Ultrawide
    } else if aspect == AspectCategory::Portrait {
        WallpaperResolution::Portrait
    } else {
        WallpaperResolution::Unknown
    };

    if let Some((w, h)) = dims
        && w > 0
        && h > 0
    {
        let ratio = (w as f64) / (h as f64);
        if ratio < 0.9 {
            aspect = AspectCategory::Portrait;
        } else if ratio >= 2.1 {
            aspect = AspectCategory::Ultrawide21x9;
        } else if (1.5..2.1).contains(&ratio) {
            aspect = AspectCategory::Standard16x9;
        } else {
            aspect = AspectCategory::Other;
        }

        if res == WallpaperResolution::Unknown {
            res = if aspect == AspectCategory::Portrait {
                WallpaperResolution::Portrait
            } else if aspect == AspectCategory::Ultrawide21x9 {
                WallpaperResolution::Ultrawide
            } else if w >= 3840 || h >= 2160 {
                WallpaperResolution::Uhd4K
            } else if w >= 2560 || h >= 1440 {
                WallpaperResolution::Qhd2K
            } else if w >= 1920 || h >= 1080 {
                WallpaperResolution::Fhd1080p
            } else {
                WallpaperResolution::Unknown
            };
        }
    }

    (res, aspect)
}

// ============================================================================
// 3. Filtering & Playlist Scheduler (`5m / 15m / 30m / 1h`, Shuffle/Sequential)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistInterval {
    Min5,
    Min15,
    Min30,
    Hour1,
    CustomMinutes(u32),
}

impl PlaylistInterval {
    pub const fn minutes(self) -> u32 {
        match self {
            Self::Min5 => 5,
            Self::Min15 => 15,
            Self::Min30 => 30,
            Self::Hour1 => 60,
            Self::CustomMinutes(m) => if m == 0 { 1 } else { m },
        }
    }

    pub const fn duration_ms(self) -> u64 {
        (self.minutes() as u64) * 60_000
    }

    pub const fn from_minutes(minutes: u32) -> Self {
        match minutes {
            5 => Self::Min5,
            15 => Self::Min15,
            30 => Self::Min30,
            60 => Self::Hour1,
            other => Self::CustomMinutes(if other == 0 { 15 } else { other }),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistOrder {
    #[default]
    Sequential,
    Shuffle,
}

impl PlaylistOrder {
    pub fn from_legacy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "shuffle" | "random" => Self::Shuffle,
            _ => Self::Sequential,
        }
    }

    pub const fn as_legacy_str(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::Shuffle => "random",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistTrigger {
    #[default]
    Timer,
    Finished,
}

impl PlaylistTrigger {
    pub fn from_legacy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "finished" | "eof" | "playback_end" | "after_playback" => Self::Finished,
            _ => Self::Timer,
        }
    }

    pub const fn as_legacy_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Finished => "finished",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperLibraryFilter {
    pub kind: Option<WallpaperKind>,
    #[serde(default)]
    pub source: Option<WallpaperSource>,
    pub aspect: Option<AspectCategory>,
    pub favorites_only: bool,
    pub query: String,
}

impl WallpaperLibraryFilter {
    pub fn matches(&self, item: &WallpaperItem, rating_filter: &WallpaperRatingFilter) -> bool {
        if self.favorites_only && !item.favorite {
            return false;
        }
        if let Some(k) = self.kind
            && item.kind != k
        {
            return false;
        }
        if let Some(src) = self.source
            && item.source != src
        {
            return false;
        }
        if let Some(a) = self.aspect
            && item.aspect != a
        {
            return false;
        }

        // Steam Workshop age-rating filters apply strictly to subscribed Workshop items so
        // user-selected local pictures/videos are never hidden by a Workshop rating preset.
        if item.source == WallpaperSource::SteamWorkshop {
            match item.content_rating.to_ascii_lowercase().as_str() {
                "everyone" => {
                    if !rating_filter.everyone {
                        return false;
                    }
                }
                "questionable" => {
                    if !rating_filter.questionable {
                        return false;
                    }
                }
                "mature" | "adult" => {
                    if !rating_filter.mature {
                        return false;
                    }
                }
                _ => {
                    if !rating_filter.unrated {
                        return false;
                    }
                }
            }
        }

        let q = self.query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        item.title.to_lowercase().contains(&q)
            || item
                .workshop_id
                .as_deref()
                .is_some_and(|wid| wid.contains(&q))
            || item.tags.iter().any(|t| t.to_lowercase().contains(&q))
    }
}

pub fn filter_wallpaper_items<'a>(
    items: &'a [WallpaperItem],
    filter: &WallpaperLibraryFilter,
    rating_filter: &WallpaperRatingFilter,
) -> Vec<&'a WallpaperItem> {
    items
        .iter()
        .filter(|item| filter.matches(item, rating_filter))
        .collect()
}

// ============================================================================
// 4. Smart Fullscreen Occlusion & PipeWire Audio Auto-Mute Evaluators
// ============================================================================

/// Pure occlusion detector: returns `true` when Niri Overview is closed and an active workspace
/// window on `target_output` (or the focused output) covers `>= 92%` of the logical monitor area
/// (fullscreen or maximized `proportion 1.0` window).
pub fn compute_output_occlusion(
    live: &NiriLiveState,
    outputs: &HashMap<String, NiriOutput>,
    target_output: Option<&str>,
) -> bool {
    if live.overview_open || live.workspaces.is_empty() || live.windows.is_empty() {
        return false;
    }

    let resolved_output_name = target_output
        .map(ToOwned::to_owned)
        .or_else(|| live.focused_workspace().and_then(|ws| ws.output.clone()));

    let active_ws = live.workspaces.iter().find(|ws| {
        ws.is_active
            && (resolved_output_name.is_none() || ws.output == resolved_output_name)
    });
    let Some(ws) = active_ws else {
        return false;
    };

    let logical_dims = ws
        .output
        .as_deref()
        .and_then(|name| outputs.get(name))
        .and_then(|out| out.logical.as_ref())
        .map(|l| (f64::from(l.width), f64::from(l.height)));

    for win in live.windows.values() {
        if win.workspace_id != Some(ws.id) {
            continue;
        }
        let win_w = win
            .layout
            .tile_size
            .first()
            .copied()
            .unwrap_or(0.0)
            .max(f64::from(win.layout.window_size[0]));
        let win_h = win
            .layout
            .tile_size
            .get(1)
            .copied()
            .unwrap_or(0.0)
            .max(f64::from(win.layout.window_size[1]));

        if let Some((out_w, out_h)) = logical_dims
            && out_w > 0.0
            && out_h > 0.0
        {
            // Fullscreen (`100%`) or maximized single-column (`>= 92%` after gaps/rail)
            if win_w >= out_w * 0.92 && win_h >= out_h * 0.90 {
                return true;
            }
        } else if win_w >= 3400.0 && win_h >= 1900.0 {
            return true;
        }
    }

    false
}

/// Identify whether a PipeWire `SinkInputInfo` belongs to the wallpaper renderer itself.
pub fn is_wallpaper_sink_input(stream: &SinkInputInfo, wallpaper_pid: Option<u32>) -> bool {
    if let Some(wp_pid) = wallpaper_pid
        && wp_pid > 0
        && stream.pid == Some(wp_pid)
    {
        return true;
    }
    let app = stream.app_name.to_ascii_lowercase();
    let bin = stream
        .binary_name
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    app.contains("mpvpaper")
        || app.contains("wallpaperengine")
        || app.contains("selandia-wallpaperd")
        || app.contains("wallpaperd")
        || bin.contains("mpvpaper")
        || bin.contains("linux-wallpaperengine")
        || bin.contains("selandia-wallpaperd")
}

/// Pure smart-mute decision: returns `true` if wallpaper audio should be muted right now.
pub fn should_auto_mute_wallpaper(
    user_muted: bool,
    engine_auto_mute: bool,
    perf_mode: PerfMode,
    gaming_mute_wallpaper: bool,
    sink_inputs: &[SinkInputInfo],
    wallpaper_pid: Option<u32>,
) -> bool {
    if user_muted {
        return true;
    }
    if perf_mode == PerfMode::Gaming && gaming_mute_wallpaper {
        return true;
    }
    if engine_auto_mute {
        let other_playing = sink_inputs.iter().any(|s| {
            !s.corked && !s.muted && !is_wallpaper_sink_input(s, wallpaper_pid)
        });
        if other_playing {
            return true;
        }
    }
    false
}

// ============================================================================
// 5. `WallpaperBackendController` (`selandia-wallpaperd` / `GTK4` / `mpvpaper` fallback)
// ============================================================================

const MAX_WALLPAPERD_RECENT_EVENTS: usize = 64;

fn to_wallpaperd_fit_mode(mode: WallpaperFitMode) -> WallpaperdFitMode {
    match mode {
        WallpaperFitMode::Auto => WallpaperdFitMode::Auto,
        WallpaperFitMode::Cover => WallpaperdFitMode::Cover,
        WallpaperFitMode::Contain => WallpaperdFitMode::Contain,
        WallpaperFitMode::Stretch => WallpaperdFitMode::Stretch,
        WallpaperFitMode::Center => WallpaperdFitMode::Center,
    }
}

fn to_wallpaperd_layer(prefs: &WallpaperEnginePrefs) -> WallpaperdLayer {
    WallpaperdLayer::parse_lossy(&prefs.layer)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WallpaperRenderAction {
    /// Static image handled natively by `selandia-shell` GTK4 GPU crossfade surface (`0` child procs).
    NativeGtkCrossfade { image_path: PathBuf },
    /// Live video rendered natively by `selandia-wallpaperd` (libmpv + EGL/GLES 3.2 GPU crossfade).
    NativeWallpaperd {
        pid: u32,
        video_path: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    },
    /// Live video rendered by legacy fallback `mpvpaper` process (with optional static backdrop underneath).
    ExternalMpvpaper {
        pid: u32,
        video_path: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    },
    /// Live 3D/2D scene rendered by optional `linux-wallpaperengine` process.
    ExternalSceneEngine {
        pid: u32,
        project_dir: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    },
    /// Clean fallback to preview image when no live video backend is installed or a preview is missing.
    FallbackPreview {
        preview_path: Option<PathBuf>,
        missing_backend: String,
        status_zh: String,
        status_en: String,
        install_hint_command: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPauseState {
    pub paused: bool,
    pub manual_paused: bool,
    pub auto_pause_reasons: Vec<String>,
    pub renderer_pid: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveExternalKind {
    Mpvpaper,
    LinuxWallpaperEngine,
}

struct ActiveWallpaperdState {
    pid: u32,
    item_key: String,
    video_path: PathBuf,
    output_name: Option<String>,
    effective_mode: WallpaperFitMode,
    layer: WallpaperdLayer,
    backdrop_fallback: Option<PathBuf>,
    last_eof_advance_attempt: Option<Instant>,
    paused: bool,
}

struct ManagedExternalRenderer {
    kind: ActiveExternalKind,
    child: Child,
    pid: u32,
    item_key: String,
    scene_kind: WallpaperKind,
    scene_args_fingerprint: Vec<String>,
    media_dims: Option<(u32, u32)>,
    effective_mode: WallpaperFitMode,
    auto_probed_via_ipc: bool,
    output_name: Option<String>,
    project_dir: Option<PathBuf>,
    assets_dir: Option<PathBuf>,
    mpv_ipc_socket: Option<PathBuf>,
    backdrop_fallback: Option<PathBuf>,
    spawned_at: Instant,
    last_eof_advance_attempt: Option<Instant>,
    paused_via_ipc: bool,
    sigstopped: bool,
}

/// Stateful controller managing wallpaper state, native `selandia-wallpaperd` NDJSON IPC
/// (with automatic `mpvpaper` fallback), native pause/resume on fullscreen/gaming/lock,
/// smart audio mute, and playlist rotation.
pub struct WallpaperBackendController {
    state_path: PathBuf,
    state: WallpaperStateFile,
    wallpaperd_socket: PathBuf,
    wallpaperd_binary_override: Option<Option<PathBuf>>,
    wallpaperd_spawned_by_self: bool,
    wallpaperd_spawned_pid: Option<u32>,
    wallpaperd_active: Option<ActiveWallpaperdState>,
    wallpaperd_pending_eof: Arc<Mutex<Option<String>>>,
    wallpaperd_eof_notify: Arc<Notify>,
    wallpaperd_recent_events: Arc<Mutex<VecDeque<WallpaperdEvent>>>,
    wallpaperd_sub_task: Option<tokio::task::JoinHandle<()>>,
    active_renderer: Option<ManagedExternalRenderer>,
    screen_locked: bool,
    effective_muted: bool,
    smart_auto_muted: bool,
    playlist_cursor: usize,
    last_playlist_step_ms: u64,
    rng_state: u64,
    recent_history: VecDeque<String>,
}

impl WallpaperBackendController {
    pub fn new(state_path: impl Into<PathBuf>, state: WallpaperStateFile) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
            | 1;
        let effective_muted = state.audio.muted;
        Self {
            state_path: state_path.into(),
            state,
            wallpaperd_socket: default_wallpaperd_socket_path(),
            wallpaperd_binary_override: None,
            wallpaperd_spawned_by_self: false,
            wallpaperd_spawned_pid: None,
            wallpaperd_active: None,
            wallpaperd_pending_eof: Arc::new(Mutex::new(None)),
            wallpaperd_eof_notify: Arc::new(Notify::new()),
            wallpaperd_recent_events: Arc::new(Mutex::new(VecDeque::with_capacity(
                MAX_WALLPAPERD_RECENT_EVENTS,
            ))),
            wallpaperd_sub_task: None,
            active_renderer: None,
            screen_locked: false,
            effective_muted,
            smart_auto_muted: false,
            playlist_cursor: 0,
            last_playlist_step_ms: 0,
            rng_state: seed,
            recent_history: VecDeque::with_capacity(8),
        }
    }

    pub fn from_default_state() -> Self {
        let path = WallpaperStateFile::default_path();
        let state = WallpaperStateFile::load_from(&path).unwrap_or_default();
        Self::new(path, state)
    }

    pub fn state(&self) -> &WallpaperStateFile {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut WallpaperStateFile {
        &mut self.state
    }

    pub fn save_state(&self) -> Result<(), WallpaperError> {
        self.state.save_to(&self.state_path)
    }

    /// Return the configured `selandia-wallpaperd` NDJSON IPC socket path.
    pub fn wallpaperd_socket_path(&self) -> &Path {
        &self.wallpaperd_socket
    }

    /// Override the `selandia-wallpaperd` NDJSON IPC socket path (defaults to `$XDG_RUNTIME_DIR/selandia-wallpaperd.sock`).
    pub fn set_wallpaperd_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.wallpaperd_socket = socket_path.into();
    }

    /// Return an ergonomic async [`WallpaperdClient`] pointing at this controller's socket path.
    pub fn wallpaperd_client(&self) -> WallpaperdClient {
        WallpaperdClient::new(&self.wallpaperd_socket)
    }

    /// Return a shared [`Notify`] woken immediately whenever `selandia-wallpaperd` pushes
    /// `WallpaperdEvent::VideoEof` on exact `MPV_END_FILE_REASON_EOF`.
    pub fn wallpaperd_eof_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.wallpaperd_eof_notify)
    }

    /// Drain buffered events pushed by `selandia-wallpaperd` (`VideoEof`, `MediaLoaded`, `PausedChanged`, etc.).
    pub fn drain_wallpaperd_events(&mut self) -> Vec<WallpaperdEvent> {
        self.wallpaperd_recent_events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    /// Return `true` when the active live video wallpaper is driven by native `selandia-wallpaperd`.
    pub fn is_using_wallpaperd(&self) -> bool {
        self.wallpaperd_active.is_some()
    }

    /// Return `true` when this controller itself auto-started the running `selandia-wallpaperd` process.
    pub fn wallpaperd_spawned_by_self(&self) -> bool {
        self.wallpaperd_spawned_by_self
    }

    #[cfg(test)]
    pub(crate) fn set_wallpaperd_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.wallpaperd_binary_override = override_bin;
    }

    fn resolve_wallpaperd_binary(&self) -> Option<PathBuf> {
        match &self.wallpaperd_binary_override {
            Some(overridden) => overridden.clone(),
            None => resolve_suite_binary("selandia-wallpaperd"),
        }
    }

    pub fn active_renderer_pid(&self) -> Option<u32> {
        self.wallpaperd_active
            .as_ref()
            .map(|w| w.pid)
            .or_else(|| self.active_renderer.as_ref().map(|r| r.pid))
    }

    pub fn is_renderer_paused(&self) -> bool {
        self.wallpaperd_active.as_ref().is_some_and(|w| w.paused)
            || self
                .active_renderer
                .as_ref()
                .is_some_and(|r| r.sigstopped || r.paused_via_ipc)
    }

    pub fn has_external_renderer(&self) -> bool {
        self.wallpaperd_active.is_some() || self.active_renderer.is_some()
    }

    pub fn is_playing_video_renderer(&self) -> bool {
        self.wallpaperd_active.is_some()
            || self
                .active_renderer
                .as_ref()
                .is_some_and(|r| r.kind == ActiveExternalKind::Mpvpaper)
    }

    /// Record that a playlist step just occurred at `now_ms`, resetting the timer baseline.
    pub fn note_playlist_step(&mut self, now_ms: u64) {
        self.last_playlist_step_ms = now_ms;
    }

    /// Reap any stale managed `selandia-wallpaperd`, `mpvpaper`, or `linux-wallpaperengine`
    /// process left behind by a previous crashed shell instance (verified via `/proc/<pid>/cmdline`).
    pub fn reap_stale_managed_renderer() {
        let pid_file = runtime_renderer_pid_path();
        let Ok(raw) = fs::read_to_string(&pid_file) else {
            return;
        };
        let _ = fs::remove_file(&pid_file);
        let Ok(pid) = raw.trim().parse::<u32>() else {
            return;
        };
        if pid <= 1 || pid == std::process::id() {
            return;
        }
        let Ok(cmdline_bytes) = fs::read(format!("/proc/{pid}/cmdline")) else {
            return;
        };
        let cmdline = String::from_utf8_lossy(&cmdline_bytes);
        if cmdline.contains("selandia-wallpaperd") {
            // Never SIGSTOP `selandia-wallpaperd`; SIGTERM triggers clean Wayland/EGL teardown & socket unlink.
            // SAFETY: Validated PID owns an orphaned managed `selandia-wallpaperd` process.
            unsafe {
                let _ = libc::kill(pid as i32, libc::SIGTERM);
            }
        } else if cmdline.contains("mpvpaper") || cmdline.contains("linux-wallpaperengine") {
            // SAFETY: Validated PID owns an orphaned managed wallpaper renderer process.
            unsafe {
                let _ = libc::kill(pid as i32, libc::SIGCONT);
                let _ = libc::kill(pid as i32, libc::SIGTERM);
            }
        }
    }

    /// Check whether the active external renderer exited unexpectedly; returns its fallback image.
    pub fn poll_external_renderer_exited(&mut self) -> Option<Option<PathBuf>> {
        self.poll_external_renderer_exited_with_status()
            .map(|(fallback, _)| fallback)
    }

    /// Check whether the active external renderer exited; returns `(backdrop_fallback, clean_video_eof)`
    /// where `clean_video_eof` is `true` when legacy `mpvpaper` exited cleanly (`rc == 0`) in finite playback mode.
    pub fn poll_external_renderer_exited_with_status(&mut self) -> Option<(Option<PathBuf>, bool)> {
        if let Some(ref wd) = self.wallpaperd_active {
            let dead = wd.pid > 1 && !is_process_alive(wd.pid);
            if dead {
                let old = self.wallpaperd_active.take()?;
                if let Some(task) = self.wallpaperd_sub_task.take() {
                    task.abort();
                }
                if self.wallpaperd_spawned_pid == Some(old.pid) {
                    self.wallpaperd_spawned_by_self = false;
                    self.wallpaperd_spawned_pid = None;
                    let _ = fs::remove_file(runtime_renderer_pid_path());
                }
                return Some((old.backdrop_fallback, false));
            }
        }

        let status = self
            .active_renderer
            .as_mut()
            .and_then(|r| r.child.try_wait().ok().flatten())?;
        let old = self.active_renderer.take()?;
        let clean_video_eof =
            old.kind == ActiveExternalKind::Mpvpaper && status.success();
        if let Some(sock) = old.mpv_ipc_socket {
            let _ = fs::remove_file(sock);
        }
        let _ = fs::remove_file(runtime_renderer_pid_path());
        Some((old.backdrop_fallback, clean_video_eof))
    }

    pub fn is_effectively_paused(&self) -> bool {
        self.state.paused
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty()
            || self.is_renderer_paused()
    }

    /// Check whether the active finite video reached exact EOF (`WallpaperdEvent::VideoEof` on
    /// `selandia-wallpaperd`, or `eof-reached` over mpv IPC for legacy `mpvpaper`).
    /// Returns `true` once the active video has finished playing (with a retry cooldown if advance fails).
    pub async fn poll_video_playback_finished(&mut self) -> bool {
        if !self.state.playlist.is_finite_playback() || self.is_effectively_paused() {
            return false;
        }

        if let Some(ref mut wd) = self.wallpaperd_active {
            if wd.paused {
                return false;
            }
            if let Some(last_attempt) = wd.last_eof_advance_attempt
                && last_attempt.elapsed() < Duration::from_secs(5)
            {
                return false;
            }
            let pending_path = self
                .wallpaperd_pending_eof
                .lock()
                .ok()
                .and_then(|mut slot| slot.take());
            if let Some(eof_path) = pending_path {
                let matches_active = eof_path.is_empty()
                    || Path::new(&eof_path) == wd.video_path
                    || eof_path == wd.video_path.to_string_lossy();
                if matches_active {
                    wd.last_eof_advance_attempt = Some(Instant::now());
                    return true;
                }
            }
            return false;
        }

        let sock = {
            let Some(ref r) = self.active_renderer else {
                return false;
            };
            if r.kind != ActiveExternalKind::Mpvpaper
                || r.paused_via_ipc
                || r.sigstopped
                || r.spawned_at.elapsed() < Duration::from_millis(500)
            {
                return false;
            }
            if let Some(last_attempt) = r.last_eof_advance_attempt
                && last_attempt.elapsed() < Duration::from_secs(5)
            {
                return false;
            }
            let Some(ref sock) = r.mpv_ipc_socket else {
                return false;
            };
            sock.clone()
        };

        if query_mpv_ipc_property_bool(&sock, "eof-reached").await == Some(true) {
            if let Some(ref mut r) = self.active_renderer {
                r.last_eof_advance_attempt = Some(Instant::now());
            }
            return true;
        }
        false
    }

    /// Build terminal installation hint command for an optional dynamic wallpaper backend
    /// (never runs `sudo` or `pacman -Sy`, and never tells users to install `linux-wallpaperengine-git`).
    pub fn backend_install_hint(backend_bin: &str) -> &'static str {
        match backend_bin {
            "selandia-wallpaperd" | "linux-wallpaperengine" => "",
            "mpvpaper" => "paru -S --needed mpvpaper",
            _ => "sudo pacman -S --needed ffmpeg",
        }
    }

    /// Build the exact `mpvpaper` CLI arguments isolated from user `mpv.conf` with clean fill scaling.
    pub fn build_mpvpaper_args(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        muted_now: bool,
        ipc_socket: Option<&Path>,
    ) -> Vec<String> {
        Self::build_mpvpaper_args_with_display(
            output_name,
            video_path,
            prefs,
            audio,
            "cover",
            muted_now,
            ipc_socket,
        )
    }

    /// Build `mpvpaper` CLI arguments honoring `display.mode` (`auto` / `cover` / `contain` / `stretch` / `center`).
    pub fn build_mpvpaper_args_with_display(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        display_mode: &str,
        muted_now: bool,
        ipc_socket: Option<&Path>,
    ) -> Vec<String> {
        let disp = WallpaperDisplayPrefs {
            mode: display_mode.to_string(),
            ..WallpaperDisplayPrefs::default()
        };
        Self::build_mpvpaper_args_with_prefs(
            output_name,
            video_path,
            prefs,
            audio,
            &disp,
            None,
            None,
            muted_now,
            ipc_socket,
        )
    }

    /// Build `mpvpaper` CLI arguments honoring full `WallpaperDisplayPrefs` (fit mode, alignment,
    /// zoom, solid background color to avoid mpv's default checkerboard tiles) and output resolution.
    #[allow(clippy::too_many_arguments)]
    pub fn build_mpvpaper_args_with_prefs(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        display: &WallpaperDisplayPrefs,
        media_dims: Option<(u32, u32)>,
        output_dims: Option<(u32, u32)>,
        muted_now: bool,
        ipc_socket: Option<&Path>,
    ) -> Vec<String> {
        Self::build_mpvpaper_args_with_playback(
            output_name,
            video_path,
            prefs,
            audio,
            display,
            media_dims,
            output_dims,
            muted_now,
            ipc_socket,
            false,
        )
    }

    /// Build `mpvpaper` CLI arguments honoring full `WallpaperDisplayPrefs` and finite video playback
    /// (`loop-file=no keep-open=yes` when `finite_playback` is `true` for "switch after playback ends").
    #[allow(clippy::too_many_arguments)]
    pub fn build_mpvpaper_args_with_playback(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        display: &WallpaperDisplayPrefs,
        media_dims: Option<(u32, u32)>,
        output_dims: Option<(u32, u32)>,
        muted_now: bool,
        ipc_socket: Option<&Path>,
        finite_playback: bool,
    ) -> Vec<String> {
        let hwdec = if prefs.hwdec.trim().is_empty() {
            "auto"
        } else {
            prefs.hwdec.trim()
        };
        let mute_flag = if muted_now { "yes" } else { "no" };
        let loop_flag = if finite_playback { "no" } else { "inf" };
        let keep_open_flag = if finite_playback { "yes" } else { "no" };
        let vol = audio.volume.min(100);
        let effective = resolve_effective_fit_mode(display.fit_mode(), media_dims, output_dims);
        let (panscan, keepaspect, unscaled) = mpv_scale_params(effective);
        let align_x = display.clamped_align_x();
        let align_y = display.clamped_align_y();
        let video_zoom = display.clamped_zoom().log2();
        let bg_hex = display.sanitized_bg_hex();

        let mut mpv_opts = format!(
            "no-config load-scripts=no terminal=no input-terminal=no loop-file={loop_flag} keep-open={keep_open_flag} no-osc hwdec={hwdec} ao=pulse volume={vol} mute={mute_flag} background=color background-color={bg_hex} panscan={panscan:.1} keepaspect={keepaspect} video-unscaled={unscaled} video-align-x={align_x:.3} video-align-y={align_y:.3} video-zoom={video_zoom:.4}"
        );
        if (prefs.speed - 1.0).abs() > 0.01 && (0.25..=4.0).contains(&prefs.speed) {
            mpv_opts.push_str(&format!(" speed={:.2}", prefs.speed));
        }
        if let Some(sock) = ipc_socket
            && let Some(opt) = format_mpv_ipc_server_opt(sock)
        {
            mpv_opts.push(' ');
            mpv_opts.push_str(&opt);
        }

        vec![
            "-l".to_string(),
            "background".to_string(),
            "-o".to_string(),
            mpv_opts,
            output_name.unwrap_or("ALL").to_string(),
            video_path.to_string_lossy().into_owned(),
        ]
    }

    /// Build the exact `linux-wallpaperengine` CLI arguments for a Scene/Web project.
    pub fn build_scene_engine_args(
        output_name: Option<&str>,
        project_dir: &Path,
        assets_dir: Option<&Path>,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        muted_now: bool,
    ) -> Vec<String> {
        Self::build_scene_engine_args_with_scaling(
            output_name,
            project_dir,
            assets_dir,
            prefs,
            audio,
            WallpaperFitMode::Cover,
            muted_now,
        )
    }

    /// Build `linux-wallpaperengine` CLI arguments honoring `prefs.layer`, `--scaling`, and `--clamp border`.
    pub fn build_scene_engine_args_with_scaling(
        output_name: Option<&str>,
        project_dir: &Path,
        assets_dir: Option<&Path>,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        effective_mode: WallpaperFitMode,
        muted_now: bool,
    ) -> Vec<String> {
        Self::build_scene_engine_args_full(
            output_name,
            project_dir,
            WallpaperKind::Scene,
            assets_dir,
            prefs,
            audio,
            effective_mode,
            muted_now,
            &[],
        )
    }

    /// Build complete verified `linux-wallpaperengine` CLI arguments using exact upstream syntax:
    /// - `--layer bottom` (default) preserves Wayland `wl_pointer` events on exposed desktop areas
    ///   for X-Ray and parallax; `--layer background` pairs with Niri's `place-within-backdrop`.
    /// - `--disable-particles` (valid upstream flag, never `--no-particles`).
    /// - `--set-property key=value` for per-scene overrides (`xray=1`, combo variants, sliders, color).
    /// - `--screen-root <out> --bg <project_dir> --scaling <fill|fit|stretch> --clamp border`.
    #[allow(clippy::too_many_arguments)]
    pub fn build_scene_engine_args_full(
        output_name: Option<&str>,
        project_dir: &Path,
        kind: WallpaperKind,
        assets_dir: Option<&Path>,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        effective_mode: WallpaperFitMode,
        muted_now: bool,
        scene_props: &[(String, String)],
    ) -> Vec<String> {
        let mut args = vec![
            "--layer".to_string(),
            prefs.sanitized_layer().to_string(),
            "--fps".to_string(),
            prefs.fps.clamp(10, 240).to_string(),
            "--hwdec".to_string(),
            prefs.sanitized_hwdec().to_string(),
        ];
        if let Some(assets) = assets_dir
            && assets.is_dir()
        {
            args.push("--assets-dir".to_string());
            args.push(assets.to_string_lossy().into_owned());
        }
        if !prefs.auto_mute {
            args.push("--noautomute".to_string());
        }
        if !prefs.mouse {
            args.push("--disable-mouse".to_string());
        }
        if !prefs.parallax {
            args.push("--disable-parallax".to_string());
        }
        if !prefs.particles {
            args.push("--disable-particles".to_string());
        }
        if prefs.pause_fullscreen {
            args.push("--fullscreen-pause-only-active".to_string());
        } else {
            args.push("--no-fullscreen-pause".to_string());
        }
        let silent = muted_now || audio.volume == 0;
        if silent {
            args.push("--silent".to_string());
            args.push("--no-audio-processing".to_string());
        } else {
            args.push("--volume".to_string());
            args.push(audio.volume.min(100).to_string());
        }
        if kind == WallpaperKind::Web {
            args.push("--ozone-platform=wayland".to_string());
            args.push("--autoplay-policy=no-user-gesture-required".to_string());
            if silent {
                args.push("--mute-audio".to_string());
            }
        }
        for (prop_key, prop_val) in scene_props {
            let k = prop_key.trim();
            if !k.is_empty() && !k.contains('=') && !k.contains('\0') && !prop_val.contains('\0') {
                args.push("--set-property".to_string());
                args.push(format!("{k}={prop_val}"));
            }
        }
        if let Some(screen) = output_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(detect_first_connected_drm_output)
        {
            args.push("--screen-root".to_string());
            args.push(screen);
        }
        args.push("--bg".to_string());
        args.push(project_dir.to_string_lossy().into_owned());
        args.push("--scaling".to_string());
        args.push(effective_mode.as_lwe_scaling().to_string());
        args.push("--clamp".to_string());
        args.push("border".to_string());
        args
    }

    async fn stop_legacy_child_renderer(&mut self) {
        let Some(mut renderer) = self.active_renderer.take() else {
            return;
        };
        if renderer.sigstopped && renderer.pid > 1 {
            // Resume before SIGTERM so the process can run its shutdown handler cleanly.
            // SAFETY: Sending `SIGCONT` to our own child PID (`> 1`).
            unsafe {
                let _ = libc::kill(renderer.pid as i32, libc::SIGCONT);
            }
        }
        if renderer.pid > 1 {
            // SAFETY: Sending `SIGTERM` to our own child PID (`> 1`).
            unsafe {
                let _ = libc::kill(renderer.pid as i32, libc::SIGTERM);
            }
        }
        let waited = tokio::time::timeout(
            Duration::from_millis(600),
            renderer.child.wait(),
        )
        .await;
        if waited.is_err() {
            let _ = renderer.child.kill().await;
        }
        if let Some(sock) = renderer.mpv_ipc_socket {
            let _ = fs::remove_file(sock);
        }
        let _ = fs::remove_file(runtime_renderer_pid_path());
    }

    async fn shutdown_wallpaperd_daemon(&mut self, include_external_active: bool) {
        if let Some(task) = self.wallpaperd_sub_task.take() {
            task.abort();
        }
        if let Ok(mut slot) = self.wallpaperd_pending_eof.lock() {
            *slot = None;
        }
        let spawned_by_self = self.wallpaperd_spawned_by_self;
        let spawned_pid = self.wallpaperd_spawned_pid;
        let active = self.wallpaperd_active.take();
        let should_send_shutdown =
            spawned_by_self || (include_external_active && active.is_some());

        if should_send_shutdown {
            let client = self.wallpaperd_client().with_timeout(Duration::from_millis(450));
            let _ = client.shutdown().await;

            if spawned_by_self {
                if let Some(pid) = spawned_pid
                    && pid > 1
                    && pid != std::process::id()
                {
                    let deadline = Instant::now() + Duration::from_millis(350);
                    while Instant::now() < deadline && is_process_alive(pid) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    if is_process_alive(pid) {
                        // Never SIGSTOP `selandia-wallpaperd`; SIGTERM triggers clean teardown.
                        // SAFETY: `pid` is our own self-spawned `selandia-wallpaperd` process (`> 1`, != self).
                        unsafe {
                            let _ = libc::kill(pid as i32, libc::SIGTERM);
                        }
                        let term_deadline = Instant::now() + Duration::from_millis(200);
                        while Instant::now() < term_deadline && is_process_alive(pid) {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                    if !is_process_alive(pid) {
                        remove_stale_non_symlink_socket(&self.wallpaperd_socket);
                    }
                }
                let _ = fs::remove_file(runtime_renderer_pid_path());
            }
        }

        if spawned_by_self {
            self.wallpaperd_spawned_by_self = false;
            self.wallpaperd_spawned_pid = None;
        }
    }

    /// Terminate any active live wallpaper renderer (`selandia-wallpaperd`, `mpvpaper`, or
    /// `linux-wallpaperengine`) cleanly so a static backdrop or replacement renderer can take over.
    pub async fn stop_external_renderer(&mut self) {
        self.stop_legacy_child_renderer().await;
        self.shutdown_wallpaperd_daemon(true).await;
    }

    /// Graceful teardown intended for `selandia-shell` daemon exit: stops any managed legacy child
    /// renderer, aborts the `selandia-wallpaperd` event subscriber, and sends `Shutdown` to
    /// `selandia-wallpaperd` if this controller spawned it (leaving zero orphan sockets).
    pub async fn shutdown_on_exit(&mut self) {
        self.stop_legacy_child_renderer().await;
        self.shutdown_wallpaperd_daemon(false).await;
    }

    async fn ensure_wallpaperd_running(
        &mut self,
        target_layer: WallpaperdLayer,
        hwdec: &str,
        crossfade_ms: u64,
    ) -> Result<u32, WallpaperError> {
        let probe_client = self
            .wallpaperd_client()
            .with_timeout(Duration::from_millis(350));
        if let Ok((pid, _ver)) = probe_client.ping().await {
            return Ok(pid);
        }

        let Some(bin) = self.resolve_wallpaperd_binary() else {
            return Err(WallpaperError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "selandia-wallpaperd binary not found in sibling dir or $PATH",
            )));
        };

        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("--socket")
            .arg(&self.wallpaperd_socket)
            .arg("--layer")
            .arg(target_layer.as_str())
            .arg("--hwdec")
            .arg(hwdec)
            .arg("--crossfade-ms")
            .arg(crossfade_ms.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: `setsid()` is async-signal-safe and detaches `selandia-wallpaperd` into its own
        // session so clean IPC `Shutdown` controls its lifecycle without terminal signal hazards.
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }

        let mut child = cmd.spawn()?;
        let spawned_pid = child.id();
        let exited_early = Arc::new(AtomicBool::new(false));
        let exited_flag = Arc::clone(&exited_early);
        let _ = std::thread::Builder::new()
            .name("selandia-wallpaperd-reap".to_string())
            .spawn(move || {
                let _ = child.wait();
                exited_flag.store(true, Ordering::SeqCst);
            });

        let deadline = Instant::now() + Duration::from_millis(2500);
        let ready_client = self
            .wallpaperd_client()
            .with_timeout(Duration::from_millis(200));
        while Instant::now() < deadline {
            if let Ok((pid, _ver)) = ready_client.ping().await {
                self.wallpaperd_spawned_by_self = true;
                self.wallpaperd_spawned_pid = Some(pid);
                write_runtime_renderer_pid(pid);
                return Ok(pid);
            }
            if exited_early.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        if !exited_early.load(Ordering::SeqCst) && spawned_pid > 1 {
            // SAFETY: Terminate unresponsive self-spawned `selandia-wallpaperd` cleanly.
            unsafe {
                let _ = libc::kill(spawned_pid as i32, libc::SIGTERM);
            }
        }
        Err(WallpaperError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "selandia-wallpaperd did not answer Ping at {}",
                self.wallpaperd_socket.display()
            ),
        )))
    }

    async fn ensure_wallpaperd_subscriber(&mut self) {
        if self
            .wallpaperd_sub_task
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return;
        }
        let client = self
            .wallpaperd_client()
            .with_timeout(Duration::from_secs(2));
        let Ok(mut subscriber) = client.subscribe().await else {
            return;
        };

        let pending_eof = Arc::clone(&self.wallpaperd_pending_eof);
        let eof_notify = Arc::clone(&self.wallpaperd_eof_notify);
        let recent_events = Arc::clone(&self.wallpaperd_recent_events);

        self.wallpaperd_sub_task = Some(tokio::spawn(async move {
            while let Ok(Some(event)) = subscriber.next_event().await {
                let is_shutdown = matches!(event, WallpaperdEvent::ShuttingDown);
                if let WallpaperdEvent::VideoEof { ref path, .. } = event {
                    if let Ok(mut slot) = pending_eof.lock() {
                        *slot = Some(path.clone());
                    }
                    eof_notify.notify_one();
                }
                if let Ok(mut q) = recent_events.lock() {
                    if q.len() >= MAX_WALLPAPERD_RECENT_EVENTS {
                        q.pop_front();
                    }
                    q.push_back(event);
                }
                if is_shutdown {
                    break;
                }
            }
        }));
    }

    async fn apply_video_via_wallpaperd(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        let target_layer = to_wallpaperd_layer(&self.state.engine);
        let hwdec = {
            let raw = self.state.engine.hwdec.trim();
            if raw.is_empty() {
                "vaapi".to_string()
            } else {
                self.state.engine.sanitized_hwdec().to_string()
            }
        };
        let crossfade_ms = if effective_display
            .transition
            .trim()
            .eq_ignore_ascii_case("none")
        {
            0
        } else {
            WALLPAPERD_DEFAULT_CROSSFADE_MS
        };

        let pid = self
            .ensure_wallpaperd_running(target_layer, &hwdec, crossfade_ms)
            .await?;

        // Subscribe BEFORE `Load` so zero fast `VideoEof` or `MediaLoaded` events can race past.
        self.ensure_wallpaperd_subscriber().await;
        if let Ok(mut slot) = self.wallpaperd_pending_eof.lock() {
            *slot = None;
        }

        let target_output = normalize_output_target(output_name);
        let target_paused = self.state.manual_paused || !self.state.auto_pause_reasons.is_empty();
        self.state.paused = target_paused;
        let finite_playback = self.state.playlist.is_finite_playback();
        let speed = if self.state.engine.speed.is_finite() {
            self.state.engine.speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let effective_mode = resolve_effective_fit_mode(
            effective_display.fit_mode(),
            item.dimensions,
            output_dims,
        );

        let load_req = WallpaperdLoadRequest {
            path: item.media_path.to_string_lossy().into_owned(),
            output: target_output.clone(),
            fit_mode: Some(to_wallpaperd_fit_mode(effective_display.fit_mode())),
            align_x: Some(effective_display.clamped_align_x()),
            align_y: Some(effective_display.clamped_align_y()),
            zoom: Some(effective_display.clamped_zoom()),
            bg_color: Some(effective_display.sanitized_bg_hex()),
            blur_backdrop: Some(effective_display.blur_backdrop),
            finite_playback: Some(finite_playback),
            paused: Some(target_paused),
            volume: Some(self.state.audio.volume.min(100)),
            muted: Some(self.effective_muted),
            speed: Some(speed),
            hwdec: Some(hwdec),
            crossfade_ms: Some(crossfade_ms),
            layer: Some(target_layer),
            fallback_image: preview.as_ref().map(|p| p.to_string_lossy().into_owned()),
        };

        self.wallpaperd_client()
            .load(load_req)
            .await
            .map_err(|err| {
                WallpaperError::Io(std::io::Error::other(format!(
                    "selandia-wallpaperd Load failed: {err}"
                )))
            })?;

        // Tear down any legacy `mpvpaper`/`linux-wallpaperengine` child AFTER `Load` succeeds.
        self.stop_legacy_child_renderer().await;

        self.wallpaperd_active = Some(ActiveWallpaperdState {
            pid,
            item_key: item.canonical_key.clone(),
            video_path: item.media_path.clone(),
            output_name: target_output,
            effective_mode,
            layer: target_layer,
            backdrop_fallback: preview.clone(),
            last_eof_advance_attempt: None,
            paused: target_paused,
        });
        self.state.selection = Some(WallpaperSelectionEntry {
            path: item.canonical_key.clone(),
            mode: "live".to_string(),
            fallback: preview
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
        });
        let _ = self.save_state();

        Ok(WallpaperRenderAction::NativeWallpaperd {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Activate `item` (delegating static images to GTK4 crossfade, live videos primarily to
    /// `selandia-wallpaperd` with automatic `mpvpaper` fallback, and Steam Workshop scenes cleanly
    /// to their static preview image when `linux-wallpaperengine` is not installed).
    pub async fn apply_wallpaper(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        assets_dir: Option<&Path>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        self.apply_wallpaper_for_output(item, output_name, None, assets_dir)
            .await
    }

    /// Activate `item` with explicit output resolution `(width, height)` for accurate `auto` aspect adaptation.
    pub async fn apply_wallpaper_for_output(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        assets_dir: Option<&Path>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        let effective_display = self.state.effective_display_for(Some(&item.canonical_key));
        let preview = item.effective_preview_image().map(Path::to_path_buf);
        match item.kind {
            WallpaperKind::Image => {
                self.stop_external_renderer().await;
                self.state.selection = Some(WallpaperSelectionEntry {
                    path: item.media_path.to_string_lossy().into_owned(),
                    mode: "preview".to_string(),
                    fallback: preview
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                });
                let _ = self.save_state();
                Ok(WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: item.media_path.clone(),
                })
            }
            WallpaperKind::Video => {
                let wallpaperd_alive = self
                    .wallpaperd_client()
                    .with_timeout(Duration::from_millis(200))
                    .ping()
                    .await
                    .is_ok();
                let has_wallpaperd = wallpaperd_alive || self.resolve_wallpaperd_binary().is_some();

                if has_wallpaperd {
                    if !item.media_path.is_file() {
                        return Err(WallpaperError::Io(std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            format!("video wallpaper not found: {}", item.media_path.display()),
                        )));
                    }
                    match self
                        .apply_video_via_wallpaperd(
                            item,
                            output_name,
                            output_dims,
                            &effective_display,
                            preview.clone(),
                        )
                        .await
                    {
                        Ok(action) => return Ok(action),
                        Err(err) => {
                            tracing::warn!(
                                ?err,
                                "selandia-wallpaperd failed; attempting automatic mpvpaper fallback"
                            );
                        }
                    }
                }

                // Automatic fallback to legacy `mpvpaper` ONLY when `selandia-wallpaperd` is absent/unavailable.
                if !command_in_path("mpvpaper") {
                    self.stop_external_renderer().await;
                    self.state.selection = Some(WallpaperSelectionEntry {
                        path: item.canonical_key.clone(),
                        mode: "preview".to_string(),
                        fallback: preview
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned()),
                    });
                    let _ = self.save_state();
                    return Ok(WallpaperRenderAction::FallbackPreview {
                        preview_path: preview,
                        missing_backend: "selandia-wallpaperd".to_string(),
                        status_zh: "未找到 selandia-wallpaperd 或 mpvpaper，已自动回退至高清静态预览图"
                            .to_string(),
                        status_en: "Neither selandia-wallpaperd nor mpvpaper is available; displaying static preview backdrop"
                            .to_string(),
                        install_hint_command: String::new(),
                    });
                }

                if !item.media_path.is_file() {
                    return Err(WallpaperError::Io(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("video wallpaper not found: {}", item.media_path.display()),
                    )));
                }

                if let Some(action) = self
                    .try_hotswap_mpvpaper_video(
                        item,
                        output_name,
                        output_dims,
                        &effective_display,
                        preview.clone(),
                    )
                    .await
                {
                    return Ok(action);
                }

                // Workshop preview.jpg is often square-cropped; probe real video dimensions via mpv IPC for `Auto`.
                let initial_video_dims = if item.source == WallpaperSource::Local {
                    item.dimensions
                } else {
                    None
                };
                let effective_mode = resolve_effective_fit_mode(
                    effective_display.fit_mode(),
                    initial_video_dims,
                    output_dims,
                );
                let ipc_sock = runtime_mpv_socket_path();
                let _ = fs::remove_file(&ipc_sock);
                let finite_playback = self.state.playlist.is_finite_playback();
                let args = Self::build_mpvpaper_args_with_playback(
                    output_name,
                    &item.media_path,
                    &self.state.engine,
                    &self.state.audio,
                    &effective_display,
                    initial_video_dims,
                    output_dims,
                    self.effective_muted,
                    Some(&ipc_sock),
                    finite_playback,
                );
                // Spawn replacement BEFORE stopping the active renderer so a spawn failure never blanks the desktop.
                let child = Command::new("mpvpaper")
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()?;
                self.stop_external_renderer().await;
                let pid = child.id().unwrap_or(0);
                write_runtime_renderer_pid(pid);

                self.active_renderer = Some(ManagedExternalRenderer {
                    kind: ActiveExternalKind::Mpvpaper,
                    child,
                    pid,
                    item_key: item.canonical_key.clone(),
                    scene_kind: WallpaperKind::Video,
                    scene_args_fingerprint: Vec::new(),
                    media_dims: initial_video_dims,
                    effective_mode,
                    auto_probed_via_ipc: false,
                    output_name: output_name.map(ToOwned::to_owned),
                    project_dir: None,
                    assets_dir: None,
                    mpv_ipc_socket: Some(ipc_sock),
                    backdrop_fallback: preview.clone(),
                    spawned_at: Instant::now(),
                    last_eof_advance_attempt: None,
                    paused_via_ipc: false,
                    sigstopped: false,
                });
                self.state.selection = Some(WallpaperSelectionEntry {
                    path: item.canonical_key.clone(),
                    mode: "live".to_string(),
                    fallback: preview
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                });
                let _ = self.save_state();

                Ok(WallpaperRenderAction::ExternalMpvpaper {
                    pid,
                    video_path: item.media_path.clone(),
                    backdrop_fallback: preview,
                })
            }
            WallpaperKind::Scene | WallpaperKind::Web => {
                if !command_in_path("linux-wallpaperengine") {
                    self.stop_external_renderer().await;
                    self.state.selection = Some(WallpaperSelectionEntry {
                        path: item.canonical_key.clone(),
                        mode: "preview".to_string(),
                        fallback: preview
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned()),
                    });
                    let _ = self.save_state();
                    if let Some(preview_img) = preview.filter(|p| p.is_file()) {
                        return Ok(WallpaperRenderAction::NativeGtkCrossfade {
                            image_path: preview_img,
                        });
                    }
                    return Ok(WallpaperRenderAction::FallbackPreview {
                        preview_path: None,
                        missing_backend: String::new(),
                        status_zh: "工坊场景壁纸未包含静态预览图，已回退默认背景".to_string(),
                        status_en: "Workshop scene wallpaper has no static preview image"
                            .to_string(),
                        install_hint_command: String::new(),
                    });
                }

                let project_dir = item
                    .project_dir
                    .clone()
                    .unwrap_or_else(|| item.media_path.clone());
                if !project_dir.exists() {
                    return Err(WallpaperError::Io(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("scene wallpaper directory not found: {}", project_dir.display()),
                    )));
                }
                let resolved_assets = assets_dir.map(Path::to_path_buf).or_else(|| {
                    self.state
                        .assets
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                });
                // Workshop Scene/Web `preview.jpg` is almost always a square thumbnail (e.g. 512x512 /
                // 1024x1024) even for widescreen 3D scenes; only auto-fit as `Contain` when tags explicitly
                // indicate portrait/mobile framing, otherwise fill (`Cover`). Explicit user overrides always win.
                let scene_aspect_dims = if item.source == WallpaperSource::SteamWorkshop {
                    let tags_lower = item.tags.join(" ").to_ascii_lowercase();
                    if tags_lower.contains("portrait") || tags_lower.contains("mobile") {
                        Some((1080, 1920))
                    } else {
                        output_dims.or(Some((1920, 1080)))
                    }
                } else {
                    item.dimensions
                };
                let effective_mode = resolve_effective_fit_mode(
                    effective_display.fit_mode(),
                    scene_aspect_dims,
                    output_dims,
                );
                let resolved_output = output_name
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(detect_first_connected_drm_output);
                let scene_props = self.state.scene_properties_for(&item.canonical_key);
                let args = Self::build_scene_engine_args_full(
                    resolved_output.as_deref(),
                    &project_dir,
                    item.kind,
                    resolved_assets.as_deref(),
                    &self.state.engine,
                    &self.state.audio,
                    effective_mode,
                    self.effective_muted,
                    &scene_props,
                );
                // Spawn replacement BEFORE stopping active renderer so failed spawns leave the desktop intact.
                let child = spawn_scene_engine_process(&args, item.kind)?;
                self.stop_external_renderer().await;
                let pid = child.id().unwrap_or(0);
                write_runtime_renderer_pid(pid);

                self.active_renderer = Some(ManagedExternalRenderer {
                    kind: ActiveExternalKind::LinuxWallpaperEngine,
                    child,
                    pid,
                    item_key: item.canonical_key.clone(),
                    scene_kind: item.kind,
                    scene_args_fingerprint: args,
                    media_dims: scene_aspect_dims,
                    effective_mode,
                    auto_probed_via_ipc: true,
                    output_name: resolved_output,
                    project_dir: Some(project_dir.clone()),
                    assets_dir: resolved_assets,
                    mpv_ipc_socket: None,
                    backdrop_fallback: preview.clone(),
                    spawned_at: std::time::Instant::now(),
                    last_eof_advance_attempt: None,
                    paused_via_ipc: false,
                    sigstopped: false,
                });
                self.state.selection = Some(WallpaperSelectionEntry {
                    path: item.canonical_key.clone(),
                    mode: "live".to_string(),
                    fallback: preview
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                });
                let _ = self.save_state();

                Ok(WallpaperRenderAction::ExternalSceneEngine {
                    pid,
                    project_dir,
                    backdrop_fallback: preview,
                })
            }
        }
    }

    /// Hot-swap a new video onto an already-running `mpvpaper` instance on the same output via
    /// JSON IPC (`loadfile ... replace` + live `set_property` updates), avoiding GPU teardown/flash.
    /// Returns `None` if no matching live renderer exists or any IPC call fails so caller falls back
    /// cleanly to spawning a replacement `mpvpaper`.
    async fn try_hotswap_mpvpaper_video(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Option<WallpaperRenderAction> {
        let sock = {
            let r = self.active_renderer.as_mut()?;
            if r.kind != ActiveExternalKind::Mpvpaper
                || r.sigstopped
                || r.output_name.as_deref() != output_name
                || r.child.try_wait().ok().flatten().is_some()
            {
                return None;
            }
            let sock = r.mpv_ipc_socket.as_ref()?;
            if !sock.exists() {
                return None;
            }
            sock.clone()
        };

        let loadfile_cmd = serde_json::json!({
            "command": [
                "loadfile",
                item.media_path.to_string_lossy().as_ref(),
                "replace",
            ]
        })
        .to_string();
        if !send_mpv_ipc_command(&sock, &loadfile_cmd)
            .await
            .unwrap_or(false)
        {
            return None;
        }

        let initial_video_dims = if item.source == WallpaperSource::Local {
            item.dimensions
        } else {
            None
        };
        let finite_playback = self.state.playlist.is_finite_playback();
        let (props_ok, effective_mode) = send_mpv_display_properties(
            &sock,
            effective_display,
            initial_video_dims,
            output_dims,
            finite_playback,
        )
        .await;
        if !props_ok {
            return None;
        }

        if !send_mpv_audio_and_speed_properties(
            &sock,
            self.state.audio.volume,
            self.effective_muted,
            self.state.engine.speed,
        )
        .await
        {
            return None;
        }
        let target_paused = self.state.paused;
        let pause_cmd = format!(r#"{{"command":["set_property","pause",{target_paused}]}}"#);
        if !send_mpv_ipc_command(&sock, &pause_cmd)
            .await
            .unwrap_or(false)
        {
            return None;
        }

        let pid = {
            let r = self.active_renderer.as_mut()?;
            r.item_key = item.canonical_key.clone();
            r.media_dims = initial_video_dims;
            r.effective_mode = effective_mode;
            r.auto_probed_via_ipc = false;
            r.backdrop_fallback = preview.clone();
            r.spawned_at = std::time::Instant::now();
            r.last_eof_advance_attempt = None;
            r.paused_via_ipc = target_paused;
            r.pid
        };
        self.state.selection = Some(WallpaperSelectionEntry {
            path: item.canonical_key.clone(),
            mode: "live".to_string(),
            fallback: preview
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
        });
        let _ = self.save_state();

        Some(WallpaperRenderAction::ExternalMpvpaper {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Push updated display scaling, alignment, zoom, background color, audio, speed, layer,
    /// finite-playback mode, and scene overrides to the live renderer (`selandia-wallpaperd`
    /// updates instantaneously over NDJSON IPC; `mpvpaper` updates via JSON IPC;
    /// `linux-wallpaperengine` restarts whenever its effective CLI arguments change).
    pub async fn apply_display_live(&mut self, output_dims: Option<(u32, u32)>) -> bool {
        if let Some((item_key, output_name)) = self
            .wallpaperd_active
            .as_ref()
            .map(|w| (w.item_key.clone(), w.output_name.clone()))
        {
            let display = self.state.effective_display_for(Some(&item_key));
            let finite_playback = self.state.playlist.is_finite_playback();
            let effective_mute = self.state.audio.muted
                || (self.state.engine.auto_mute && self.smart_auto_muted);
            self.effective_muted = effective_mute;
            let speed = if self.state.engine.speed.is_finite() {
                self.state.engine.speed.clamp(0.25, 4.0)
            } else {
                1.0
            };
            let target_layer = to_wallpaperd_layer(&self.state.engine);
            let client = self.wallpaperd_client();

            let fit_ok = client
                .set_fit_mode(WallpaperdSetFitModeRequest {
                    fit_mode: to_wallpaperd_fit_mode(display.fit_mode()),
                    align_x: Some(display.clamped_align_x()),
                    align_y: Some(display.clamped_align_y()),
                    zoom: Some(display.clamped_zoom()),
                    bg_color: Some(display.sanitized_bg_hex()),
                    blur_backdrop: Some(display.blur_backdrop),
                    finite_playback: Some(finite_playback),
                    output: output_name.clone(),
                })
                .await
                .is_ok();
            let audio_ok = client
                .set_audio(
                    Some(effective_mute),
                    Some(self.state.audio.volume.min(100)),
                    output_name.clone(),
                )
                .await
                .is_ok();
            let speed_ok = client
                .set_speed(speed, output_name.clone())
                .await
                .is_ok();
            let layer_ok = client
                .set_layer(target_layer, output_name)
                .await
                .is_ok();

            let ok = fit_ok && audio_ok && speed_ok && layer_ok;
            if ok && let Some(ref mut wd) = self.wallpaperd_active {
                wd.effective_mode = resolve_effective_fit_mode(
                    display.fit_mode(),
                    None,
                    output_dims,
                );
                wd.layer = target_layer;
                wd.last_eof_advance_attempt = None;
                if !finite_playback
                    && let Ok(mut slot) = self.wallpaperd_pending_eof.lock()
                {
                    *slot = None;
                }
            }
            return ok;
        }

        let Some((kind, item_key, cached_dims, sock_opt)) =
            self.active_renderer.as_ref().map(|r| {
                (
                    r.kind,
                    r.item_key.clone(),
                    r.media_dims,
                    r.mpv_ipc_socket.clone(),
                )
            })
        else {
            return false;
        };

        let display = self.state.effective_display_for(Some(&item_key));
        match kind {
            ActiveExternalKind::Mpvpaper => {
                let Some(sock) = sock_opt else {
                    return false;
                };
                let mut dims = cached_dims;
                if dims.is_none()
                    && let Some(probed) = query_mpv_video_dimensions(&sock).await
                {
                    dims = Some(probed);
                }
                let finite_playback = self.state.playlist.is_finite_playback();
                let (display_ok, effective) = send_mpv_display_properties(
                    &sock,
                    &display,
                    dims,
                    output_dims,
                    finite_playback,
                )
                .await;
                let effective_mute =
                    self.state.audio.muted || (self.state.engine.auto_mute && self.smart_auto_muted);
                self.effective_muted = effective_mute;
                let audio_ok = send_mpv_audio_and_speed_properties(
                    &sock,
                    self.state.audio.volume,
                    effective_mute,
                    self.state.engine.speed,
                )
                .await;
                let ok = display_ok && audio_ok;
                // If user switched back to looping while video was parked at EOF, resume cleanly.
                if ok
                    && !finite_playback
                    && !self.state.paused
                    && query_mpv_ipc_property_bool(&sock, "eof-reached").await == Some(true)
                {
                    let _ = send_mpv_ipc_command(&sock, r#"{"command":["seek",0,"absolute"]}"#).await;
                    let _ = send_mpv_ipc_command(&sock, r#"{"command":["set_property","pause",false]}"#).await;
                }
                if ok && let Some(ref mut r) = self.active_renderer {
                    r.media_dims = dims;
                    r.effective_mode = effective;
                    r.last_eof_advance_attempt = None;
                    if dims.is_some() {
                        r.auto_probed_via_ipc = true;
                    }
                }
                ok
            }
            ActiveExternalKind::LinuxWallpaperEngine => {
                let effective =
                    resolve_effective_fit_mode(display.fit_mode(), cached_dims, output_dims);
                let Some((out_name, proj_dir, assets_dir, fallback, scene_kind, old_args)) =
                    self.active_renderer.as_ref().and_then(|r| {
                        Some((
                            r.output_name.clone(),
                            r.project_dir.clone()?,
                            r.assets_dir.clone(),
                            r.backdrop_fallback.clone(),
                            r.scene_kind,
                            r.scene_args_fingerprint.clone(),
                        ))
                    })
                else {
                    return false;
                };
                let scene_props = self.state.scene_properties_for(&item_key);
                let args = Self::build_scene_engine_args_full(
                    out_name.as_deref(),
                    &proj_dir,
                    scene_kind,
                    assets_dir.as_deref(),
                    &self.state.engine,
                    &self.state.audio,
                    effective,
                    self.effective_muted,
                    &scene_props,
                );
                if args == old_args {
                    return true;
                }
                if !command_in_path("linux-wallpaperengine") || !proj_dir.exists() {
                    return false;
                }
                // Spawn replacement BEFORE stopping active renderer so failed respawn preserves active wallpaper.
                let Ok(child) = spawn_scene_engine_process(&args, scene_kind) else {
                    return false;
                };
                self.stop_external_renderer().await;
                let pid = child.id().unwrap_or(0);
                write_runtime_renderer_pid(pid);
                self.active_renderer = Some(ManagedExternalRenderer {
                    kind: ActiveExternalKind::LinuxWallpaperEngine,
                    child,
                    pid,
                    item_key,
                    scene_kind,
                    scene_args_fingerprint: args,
                    media_dims: cached_dims,
                    effective_mode: effective,
                    auto_probed_via_ipc: true,
                    output_name: out_name,
                    project_dir: Some(proj_dir),
                    assets_dir,
                    mpv_ipc_socket: None,
                    backdrop_fallback: fallback,
                    spawned_at: std::time::Instant::now(),
                    last_eof_advance_attempt: None,
                    paused_via_ipc: false,
                    sigstopped: false,
                });
                true
            }
        }
    }

    /// After a video starts in `Auto` mode, query its decoded `(width, height)` once over mpv IPC
    /// and apply the exact aspect-matched fit mode (`Cover` vs `Contain`).
    pub async fn probe_and_apply_auto_mpv_fit(&mut self, output_dims: Option<(u32, u32)>) {
        let needs_probe = self.active_renderer.as_ref().is_some_and(|r| {
            r.kind == ActiveExternalKind::Mpvpaper
                && !r.auto_probed_via_ipc
                && r.spawned_at.elapsed() >= std::time::Duration::from_millis(350)
        });
        if !needs_probe {
            return;
        }
        let item_key = self
            .active_renderer
            .as_ref()
            .map(|r| r.item_key.clone())
            .unwrap_or_default();
        if self.state.effective_display_for(Some(&item_key)).fit_mode() != WallpaperFitMode::Auto {
            if let Some(ref mut r) = self.active_renderer {
                r.auto_probed_via_ipc = true;
            }
            return;
        }
        let _ = self.apply_display_live(output_dims).await;
    }

    /// Toggle or explicitly set manual wallpaper pause (uses native `SetPaused` on `selandia-wallpaperd`).
    pub async fn set_manual_paused(
        &mut self,
        manual_paused: bool,
    ) -> WallpaperPauseState {
        self.state.manual_paused = manual_paused;
        self.apply_effective_pause_state().await
    }

    /// Update screen-lock pause state (`"lock"` reason) so `selandia-wallpaperd` immediately
    /// freezes at ~0% CPU/GPU while the session lockscreen is active and resumes upon unlock.
    pub async fn set_screen_locked(&mut self, locked: bool) -> WallpaperPauseState {
        self.screen_locked = locked;
        if locked {
            if !self.state.auto_pause_reasons.iter().any(|r| r == "lock") {
                self.state.auto_pause_reasons.push("lock".to_string());
            }
        } else {
            self.state.auto_pause_reasons.retain(|r| r != "lock");
        }
        self.apply_effective_pause_state().await
    }

    /// Re-evaluate smart fullscreen/maximized occlusion & `PerfMode::Gaming` auto-pause.
    ///
    /// IMPORTANT: Only pauses when `output_occluded` is true (a fullscreen/maximized window covers
    /// the wallpaper and Overview is closed). Switching manually to `PerfMode::Gaming` while viewing
    /// an empty workspace or half-screen desktop window NEVER freezes the visible dynamic wallpaper.
    pub async fn sync_smart_pause(
        &mut self,
        output_occluded: bool,
        perf_mode: PerfMode,
        gaming_pause_wallpaper: bool,
    ) -> WallpaperPauseState {
        let mut reasons = Vec::new();
        if output_occluded && self.state.engine.pause_fullscreen {
            reasons.push("fullscreen".to_string());
        }
        if output_occluded && perf_mode == PerfMode::Gaming && gaming_pause_wallpaper {
            reasons.push("gaming".to_string());
        }
        if self.screen_locked {
            reasons.push("lock".to_string());
        }
        self.state.auto_pause_reasons = reasons;
        self.apply_effective_pause_state().await
    }

    async fn apply_effective_pause_state(&mut self) -> WallpaperPauseState {
        let should_pause = self.state.manual_paused || !self.state.auto_pause_reasons.is_empty();
        self.state.paused = should_pause;

        // Native `selandia-wallpaperd` zero-CPU/GPU freeze via `SetPaused` (NEVER `SIGSTOP`!).
        if let Some((was_paused, output_name)) = self
            .wallpaperd_active
            .as_ref()
            .map(|w| (w.paused, w.output_name.clone()))
            && was_paused != should_pause
        {
            let client = self
                .wallpaperd_client()
                .with_timeout(Duration::from_millis(600));
            if client.set_paused(should_pause, output_name).await.is_ok() {
                if let Some(ref mut wd) = self.wallpaperd_active {
                    wd.paused = should_pause;
                }
                if !should_pause
                    && self
                        .wallpaperd_pending_eof
                        .lock()
                        .is_ok_and(|slot| slot.is_some())
                {
                    self.wallpaperd_eof_notify.notify_one();
                }
            }
        }

        if let Some(ref mut renderer) = self.active_renderer
            && renderer.pid > 1
        {
            // Give a freshly spawned renderer a brief grace window to decode & present its first
            // Wayland frame and bind its IPC socket before applying an automatic occlusion pause.
            let within_boot_grace = !self.state.manual_paused
                && renderer.spawned_at.elapsed() < std::time::Duration::from_millis(1200);
            match renderer.kind {
                ActiveExternalKind::Mpvpaper => {
                    if should_pause && !within_boot_grace {
                        if !renderer.paused_via_ipc
                            && let Some(ref sock) = renderer.mpv_ipc_socket
                            && send_mpv_ipc_command(
                                sock,
                                r#"{"command":["set_property","pause",true]}"#,
                            )
                            .await
                            .unwrap_or(false)
                        {
                            renderer.paused_via_ipc = true;
                        }
                    } else if !should_pause
                        && renderer.paused_via_ipc
                        && let Some(ref sock) = renderer.mpv_ipc_socket
                        && send_mpv_ipc_command(
                            sock,
                            r#"{"command":["set_property","pause",false]}"#,
                        )
                        .await
                        .unwrap_or(false)
                    {
                        renderer.paused_via_ipc = false;
                    }
                }
                ActiveExternalKind::LinuxWallpaperEngine => {
                    // `linux-wallpaperengine` handles fullscreen occlusion pause natively via
                    // `--fullscreen-pause-only-active` inside its own Wayland loop. Never send
                    // automatic `SIGSTOP` (which leaves its Wayland EGL client frozen in `Tl`
                    // state and unresponsive to configure/frame callbacks). Only use `SIGSTOP`
                    // when the user explicitly activates `manual_paused`.
                    if self.state.manual_paused {
                        if !renderer.sigstopped {
                            // SAFETY: `renderer.pid` is our live child renderer PID (`> 1`).
                            let rc = unsafe { libc::kill(renderer.pid as i32, libc::SIGSTOP) };
                            if rc == 0 {
                                renderer.sigstopped = true;
                            }
                        }
                    } else if renderer.sigstopped {
                        // SAFETY: `renderer.pid` is our live child renderer PID (`> 1`).
                        let rc = unsafe { libc::kill(renderer.pid as i32, libc::SIGCONT) };
                        if rc == 0 {
                            renderer.sigstopped = false;
                        }
                    }
                }
            }
        }

        WallpaperPauseState {
            paused: should_pause,
            manual_paused: self.state.manual_paused,
            auto_pause_reasons: self.state.auto_pause_reasons.clone(),
            renderer_pid: self.active_renderer_pid(),
        }
    }

    /// Re-evaluate smart audio mute against active PipeWire `SinkInput`s and `PerfMode::Gaming`.
    /// Automatically mutes/unmutes wallpaper audio streams and returns the new `effective_muted` state.
    pub async fn sync_smart_mute(
        &mut self,
        audio: &AudioController,
        snapshot: &AudioSnapshot,
        perf_mode: PerfMode,
        gaming_mute_wallpaper: bool,
    ) -> bool {
        let wp_pid = self.active_renderer_pid();
        let auto_triggered = should_auto_mute_wallpaper(
            false,
            self.state.engine.auto_mute,
            perf_mode,
            gaming_mute_wallpaper,
            &snapshot.sink_inputs,
            wp_pid,
        );
        self.smart_auto_muted = auto_triggered;
        let mute_now = self.state.audio.muted || auto_triggered;
        self.effective_muted = mute_now;

        // 1. Update native `selandia-wallpaperd` audio mute over NDJSON IPC
        if let Some(output_name) = self
            .wallpaperd_active
            .as_ref()
            .map(|w| w.output_name.clone())
        {
            let client = self
                .wallpaperd_client()
                .with_timeout(Duration::from_millis(600));
            let _ = client
                .set_audio(
                    Some(mute_now),
                    Some(self.state.audio.volume.min(100)),
                    output_name,
                )
                .await;
        }

        // 2. Update mpv IPC mute state if legacy `mpvpaper` is running and not SIGSTOPped
        if let Some(ref renderer) = self.active_renderer
            && renderer.kind == ActiveExternalKind::Mpvpaper
            && !renderer.sigstopped
            && let Some(ref sock) = renderer.mpv_ipc_socket
        {
            let cmd = if mute_now {
                r#"{"command":["set_property","mute",true]}"#
            } else {
                r#"{"command":["set_property","mute",false]}"#
            };
            let _ = send_mpv_ipc_command(sock, cmd).await;
        }

        // 3. Sync PipeWire `SinkInput` mute on any wallpaper audio stream
        for stream in &snapshot.sink_inputs {
            if is_wallpaper_sink_input(stream, wp_pid) && stream.muted != mute_now {
                let _ = audio.set_sink_input_mute(stream.index, mute_now).await;
            }
        }

        mute_now
    }

    /// Configure playlist rotation settings (timer mode) and persist `wallpaper.json`.
    pub fn configure_playlist(
        &mut self,
        enabled: bool,
        interval: PlaylistInterval,
        order: PlaylistOrder,
    ) -> Result<(), WallpaperError> {
        self.configure_playlist_with_trigger(enabled, PlaylistTrigger::Timer, interval, order)
    }

    /// Configure playlist rotation settings including trigger mode (`Timer` vs `Finished`) and persist `wallpaper.json`.
    pub fn configure_playlist_with_trigger(
        &mut self,
        enabled: bool,
        trigger: PlaylistTrigger,
        interval: PlaylistInterval,
        order: PlaylistOrder,
    ) -> Result<(), WallpaperError> {
        self.state.playlist.enabled = enabled;
        self.state.playlist.trigger = trigger.as_legacy_str().to_string();
        self.state.playlist.minutes = interval.minutes();
        self.state.playlist.order = order.as_legacy_str().to_string();
        self.save_state()
    }

    /// Select the next wallpaper according to `PlaylistOrder` (`Sequential` or `Shuffle`) and `filter`.
    pub fn select_next_wallpaper<'a>(
        &mut self,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        let filtered = filter_wallpaper_items(library, filter, &self.state.rating_filter);
        let candidates = if self.state.playlist.items.is_empty() {
            filtered
        } else {
            let mut curated = Vec::with_capacity(self.state.playlist.items.len());
            let mut seen_keys =
                std::collections::HashSet::with_capacity(self.state.playlist.items.len());
            for entry in &self.state.playlist.items {
                if let Some(item) = filtered.iter().copied().find(|c| {
                    c.canonical_key == entry.path
                        || c.media_path.to_string_lossy() == entry.path
                }) && seen_keys.insert(item.canonical_key.as_str())
                {
                    curated.push(item);
                }
            }
            if curated.is_empty() {
                filtered
            } else {
                curated
            }
        };
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() == 1 {
            self.playlist_cursor = 0;
            return Some(candidates[0]);
        }

        let current_path = self
            .state
            .selection
            .as_ref()
            .map(|s| s.path.as_str())
            .unwrap_or("");

        let order = PlaylistOrder::from_legacy(&self.state.playlist.order);
        let next_idx = match order {
            PlaylistOrder::Sequential => {
                if let Some(cur_pos) = candidates.iter().position(|c| {
                    c.canonical_key == current_path
                        || c.media_path.to_string_lossy() == current_path
                }) {
                    (cur_pos + 1) % candidates.len()
                } else {
                    let idx = self.playlist_cursor % candidates.len();
                    self.playlist_cursor = (idx + 1) % candidates.len();
                    idx
                }
            }
            PlaylistOrder::Shuffle => {
                let cur_pos = candidates.iter().position(|c| {
                    c.canonical_key == current_path
                        || c.media_path.to_string_lossy() == current_path
                });
                let history_window = (candidates.len() / 2).min(8);
                let recent_slice_start = self.recent_history.len().saturating_sub(history_window);
                let is_recent = |key: &str| {
                    self.recent_history
                        .iter()
                        .skip(recent_slice_start)
                        .any(|prev| prev == key)
                };
                let mut pool: Vec<usize> = (0..candidates.len())
                    .filter(|&i| {
                        Some(i) != cur_pos && !is_recent(&candidates[i].canonical_key)
                    })
                    .collect();
                if pool.is_empty() {
                    pool = (0..candidates.len())
                        .filter(|&i| Some(i) != cur_pos)
                        .collect();
                }
                if pool.is_empty() {
                    0
                } else {
                    let slot = (self.next_u64() as usize) % pool.len();
                    pool[slot]
                }
            }
        };

        self.playlist_cursor = next_idx;
        let chosen = candidates[next_idx];
        let max_hist = (candidates.len() / 2).clamp(1, 8);
        if self.recent_history.back().map(String::as_str) != Some(chosen.canonical_key.as_str()) {
            self.recent_history.push_back(chosen.canonical_key.clone());
        }
        while self.recent_history.len() > max_hist {
            self.recent_history.pop_front();
        }
        Some(chosen)
    }

    /// Check whether the playlist timer has elapsed at `now_ms`; if due, returns the next `WallpaperItem`.
    ///
    /// In `PlaylistTrigger::Finished` mode, actively playing video wallpapers (`mpvpaper`) are NEVER
    /// cut off by the timer (they advance via `poll_video_playback_finished` on EOF). Non-video items
    /// (static images and infinite 3D scenes) gracefully fall back to the configured `minutes` interval
    /// so rotation does not permanently stall when landing on a non-video item.
    pub fn poll_playlist_due<'a>(
        &mut self,
        now_ms: u64,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        if !self.state.playlist.enabled || self.is_effectively_paused() {
            return None;
        }
        if self.state.playlist.trigger_mode() == PlaylistTrigger::Finished
            && self.is_playing_video_renderer()
        {
            return None;
        }
        let interval = PlaylistInterval::from_minutes(self.state.playlist.minutes);
        if self.last_playlist_step_ms == 0 {
            self.last_playlist_step_ms = now_ms;
            return None;
        }
        if now_ms.saturating_sub(self.last_playlist_step_ms) < interval.duration_ms() {
            return None;
        }
        self.last_playlist_step_ms = now_ms;
        self.select_next_wallpaper(library, filter)
    }

    fn next_u64(&mut self) -> u64 {
        // Xorshift64* PRNG (deterministic, fast, zero external crate needed).
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

/// Resolve a Selandia suite binary (e.g. `selandia-wallpaperd`, `selandia-capture`) by checking
/// sibling to `current_exe()` first (so dev/release `target/` builds work seamlessly), then `$PATH`.
pub fn resolve_suite_binary(bin: &str) -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin);
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var)
        .map(|dir| dir.join(bin))
        .find(|p| is_executable_file(p))
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

fn is_process_alive(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` performs a side-effect-free existence check.
    let rc = unsafe { libc::kill(pid as i32, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn remove_stale_non_symlink_socket(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.file_type().is_symlink()
    {
        let _ = fs::remove_file(path);
    }
}

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(bin)))
}

fn format_mpv_ipc_server_opt(sock: &Path) -> Option<String> {
    let raw = sock.to_str()?;
    if raw.is_empty() || raw.bytes().any(|b| matches!(b, b'\n' | b'\r' | 0)) {
        return None;
    }
    if raw
        .bytes()
        .any(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'\\'))
    {
        let escaped = raw.replace('\\', "\\\\").replace('"', "\\\"");
        Some(format!("input-ipc-server=\"{escaped}\""))
    } else {
        Some(format!("input-ipc-server={raw}"))
    }
}

fn secure_runtime_dir() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return dir;
    }
    // SAFETY: `geteuid()` is infallible and thread-safe.
    let euid = unsafe { libc::geteuid() };
    let candidate = env::temp_dir().join(format!("selandia-runtime-{euid}"));
    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        if !meta.file_type().is_symlink()
            && meta.is_dir()
            && meta.uid() == euid
            && (meta.permissions().mode() & 0o077) == 0
        {
            return candidate;
        }
    } else if fs::DirBuilder::new().mode(0o700).create(&candidate).is_ok() {
        return candidate;
    }
    let fallback = env::temp_dir().join(format!("selandia-runtime-{euid}-{}", std::process::id()));
    let _ = fs::DirBuilder::new().mode(0o700).create(&fallback);
    fallback
}

fn runtime_mpv_socket_path() -> PathBuf {
    static SOCK_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SOCK_SEQ.fetch_add(1, Ordering::Relaxed);
    secure_runtime_dir().join(format!("selandia-mpvpaper-{}-{seq}.sock", std::process::id()))
}

fn runtime_renderer_pid_path() -> PathBuf {
    secure_runtime_dir().join("selandia-wallpaper-renderer.pid")
}

fn runtime_scene_engine_log_path() -> PathBuf {
    secure_runtime_dir().join("selandia-wallpaper-engine.log")
}

/// Probe `/sys/class/drm/card*-*/status` for the first connected output connector name
/// (e.g. `eDP-1`, `DP-1`, `HDMI-A-1`) so `linux-wallpaperengine` never falls back to a hardcoded connector.
fn first_connected_drm_output_in(drm_dir: &Path) -> Option<String> {
    let entries = fs::read_dir(drm_dir).ok()?;
    let mut candidates: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix("card")?;
            let (card_digits, connector) = rest.split_once('-')?;
            if card_digits.is_empty()
                || !card_digits.chars().all(|c| c.is_ascii_digit())
                || connector.is_empty()
            {
                return None;
            }
            Some((connector.to_string(), entry.path().join("status")))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    for (connector, status_path) in candidates {
        if let Ok(status) = fs::read_to_string(&status_path)
            && status.trim().eq_ignore_ascii_case("connected")
        {
            return Some(connector);
        }
    }
    None
}

fn detect_first_connected_drm_output() -> Option<String> {
    first_connected_drm_output_in(Path::new("/sys/class/drm"))
}

/// Spawn `linux-wallpaperengine` with PulseAudio SDL driver (avoids blocking ALSA probing),
/// Arch CEF `LD_PRELOAD` ordering for `Web` wallpapers, and truncated diagnostic stderr log.
fn spawn_scene_engine_process(args: &[String], kind: WallpaperKind) -> std::io::Result<Child> {
    let mut cmd = Command::new("linux-wallpaperengine");
    cmd.args(args)
        .env("SDL_AUDIODRIVER", "pulseaudio")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true);

    if kind == WallpaperKind::Web {
        const CEF_LIB: &str = "/opt/linux-wallpaperengine/libcef.so";
        if Path::new(CEF_LIB).is_file() {
            let existing = env::var("LD_PRELOAD").unwrap_or_default();
            let already_present = existing
                .split([':', ' ', '\t'])
                .any(|entry| entry == CEF_LIB);
            let next_preload = if already_present {
                existing
            } else if existing.trim().is_empty() {
                CEF_LIB.to_string()
            } else {
                format!("{CEF_LIB} {existing}")
            };
            cmd.env("LD_PRELOAD", next_preload);
        }
    }

    let log_path = runtime_scene_engine_log_path();
    let stderr_io = match fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&log_path)
    {
        Ok(file) => Stdio::from(file),
        Err(_) => Stdio::null(),
    };
    cmd.stderr(stderr_io);
    cmd.spawn()
}

fn write_runtime_renderer_pid(pid: u32) {
    if pid > 1 {
        let _ = atomic_write_private(&runtime_renderer_pid_path(), format!("{pid}\n").as_bytes());
    }
}

fn mpv_scale_params(mode: WallpaperFitMode) -> (f64, &'static str, &'static str) {
    match mode {
        WallpaperFitMode::Cover => (1.0, "yes", "no"),
        WallpaperFitMode::Contain | WallpaperFitMode::Auto => (0.0, "yes", "no"),
        WallpaperFitMode::Stretch => (0.0, "no", "no"),
        WallpaperFitMode::Center => (0.0, "yes", "downscale-big"),
    }
}

async fn send_mpv_display_properties(
    sock: &Path,
    display: &WallpaperDisplayPrefs,
    dims: Option<(u32, u32)>,
    output_dims: Option<(u32, u32)>,
    finite_playback: bool,
) -> (bool, WallpaperFitMode) {
    let effective = resolve_effective_fit_mode(display.fit_mode(), dims, output_dims);
    let (panscan, keepaspect, unscaled) = mpv_scale_params(effective);
    let align_x = display.clamped_align_x();
    let align_y = display.clamped_align_y();
    let video_zoom = display.clamped_zoom().log2();
    let bg_hex = display.sanitized_bg_hex();
    let keepaspect_bool = keepaspect == "yes";
    let loop_flag = if finite_playback { "no" } else { "inf" };
    let cmds = [
        r#"{"command":["set_property","background","color"]}"#.to_string(),
        format!(r#"{{"command":["set_property","background-color","{bg_hex}"]}}"#),
        format!(r#"{{"command":["set_property","panscan",{panscan:.3}]}}"#),
        format!(r#"{{"command":["set_property","keepaspect",{keepaspect_bool}]}}"#),
        format!(r#"{{"command":["set_property","video-unscaled","{unscaled}"]}}"#),
        format!(r#"{{"command":["set_property","video-align-x",{align_x:.3}]}}"#),
        format!(r#"{{"command":["set_property","video-align-y",{align_y:.3}]}}"#),
        format!(r#"{{"command":["set_property","video-zoom",{video_zoom:.4}]}}"#),
        format!(r#"{{"command":["set_property","loop-file","{loop_flag}"]}}"#),
        format!(r#"{{"command":["set_property","keep-open",{finite_playback}]}}"#),
    ];
    for cmd in &cmds {
        if !send_mpv_ipc_command(sock, cmd).await.unwrap_or(false) {
            return (false, effective);
        }
    }
    (true, effective)
}

async fn send_mpv_audio_and_speed_properties(
    sock: &Path,
    volume: u8,
    mute: bool,
    speed: f64,
) -> bool {
    let vol = volume.min(100);
    let clamped_speed = if speed.is_finite() {
        speed.clamp(0.25, 4.0)
    } else {
        1.0
    };
    for cmd in [
        format!(r#"{{"command":["set_property","volume",{vol}]}}"#),
        format!(r#"{{"command":["set_property","mute",{mute}]}}"#),
        format!(r#"{{"command":["set_property","speed",{clamped_speed:.2}]}}"#),
    ] {
        if !send_mpv_ipc_command(sock, &cmd).await.unwrap_or(false) {
            return false;
        }
    }
    true
}

async fn connect_mpv_ipc_stream(socket_path: &Path) -> Option<UnixStream> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(120);
    loop {
        let now = std::time::Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            return None;
        }
        match tokio::time::timeout(remaining, UnixStream::connect(socket_path)).await {
            Ok(Ok(stream)) => return Some(stream),
            Ok(Err(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::WouldBlock
                ) =>
            {
                let nap = remaining.min(std::time::Duration::from_millis(12));
                if nap.is_zero() {
                    return None;
                }
                tokio::time::sleep(nap).await;
            }
            _ => return None,
        }
    }
}

async fn send_mpv_ipc_command(socket_path: &Path, json_line: &str) -> std::io::Result<bool> {
    let Some(mut stream) = connect_mpv_ipc_stream(socket_path).await else {
        return Ok(false);
    };
    let mut payload = Vec::with_capacity(json_line.len() + 1);
    payload.extend_from_slice(json_line.as_bytes());
    payload.push(b'\n');
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(true)
}

async fn query_mpv_video_dimensions(socket_path: &Path) -> Option<(u32, u32)> {
    let w = query_mpv_ipc_property_u32(socket_path, "width").await?;
    let h = query_mpv_ipc_property_u32(socket_path, "height").await?;
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

async fn query_mpv_ipc_property_u32(socket_path: &Path, prop: &str) -> Option<u32> {
    let val = query_mpv_ipc_property_value(socket_path, prop).await?;
    let n = val
        .as_u64()
        .or_else(|| val.as_f64().map(|f| f.round() as u64))?;
    u32::try_from(n).ok().filter(|&x| x > 0)
}

async fn query_mpv_ipc_property_bool(socket_path: &Path, prop: &str) -> Option<bool> {
    let val = query_mpv_ipc_property_value(socket_path, prop).await?;
    val.as_bool()
}

async fn query_mpv_ipc_property_value(socket_path: &Path, prop: &str) -> Option<Value> {
    let stream = connect_mpv_ipc_stream(socket_path).await?;
    let (reader, mut writer) = stream.into_split();
    let req = format!(r#"{{"command":["get_property","{prop}"]}}"#);
    let mut payload = req.into_bytes();
    payload.push(b'\n');
    writer.write_all(&payload).await.ok()?;
    writer.flush().await.ok()?;

    let mut lines = BufReader::new(reader).lines();
    for _ in 0..8 {
        let line = tokio::time::timeout(std::time::Duration::from_millis(90), lines.next_line())
            .await
            .ok()?
            .ok()??;
        let val: Value = serde_json::from_str(&line).ok()?;
        if val.get("error").and_then(Value::as_str) == Some("success") {
            return val.get("data").cloned();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::niri::{NiriLogicalOutput, NiriWindow, NiriWindowLayout, NiriWorkspace};

    use super::*;

    #[test]
    fn parses_steam_vdf_workshop_431960_project_and_preserves_extra_wallpaper_json_fields() {
        let tmp = env::temp_dir().join(format!(
            "selandia-wp-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let workshop_item_dir = tmp.join("steamapps/workshop/content/431960/3031680243");
        fs::create_dir_all(&workshop_item_dir).unwrap();

        // Create a valid 3840x2160 PNG header as `preview.png` + `scene.pkg`
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&3840_u32.to_be_bytes());
        png.extend_from_slice(&2160_u32.to_be_bytes());
        fs::write(workshop_item_dir.join("preview.png"), &png).unwrap();
        fs::write(workshop_item_dir.join("scene.pkg"), b"PKGV001").unwrap();

        // UTF-8 BOM + Workshop `project.json`
        let project_json = "\u{feff}{\"title\":\"Miku Starlight 4K\",\"type\":\"Scene\",\"file\":\"scene.pkg\",\"preview\":\"preview.png\",\"tags\":[\"Anime\",\"3840 x 2160\"],\"contentrating\":\"Everyone\"}";
        fs::write(workshop_item_dir.join("project.json"), project_json).unwrap();

        // Verify `application` type is rejected safely
        let app_dir = tmp.join("steamapps/workshop/content/431960/9999999");
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(
            app_dir.join("project.json"),
            r#"{"title":"Untrusted App","type":"application","file":"app.exe"}"#,
        )
        .unwrap();

        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "/home/user/.local/share/Steam"
    }
    "1"
    {
        "path"      "/mnt/games/SteamLibrary"
    }
}
"#;
        assert_eq!(
            parse_vdf_library_paths(vdf),
            vec![
                "/home/user/.local/share/Steam".to_string(),
                "/mnt/games/SteamLibrary".to_string()
            ]
        );

        // Verify lossless round-trip of extra 174KB fields (`scene_properties`, `playlists`)
        let raw_state = serde_json::json!({
            "roots": [],
            "assets": "/mnt/games/SteamLibrary/steamapps/common/wallpaper_engine/assets",
            "favorites": [workshop_item_dir.to_string_lossy()],
            "scene_properties": {
                "/mnt/games/SteamLibrary/steamapps/workshop/content/431960/3031680243": {
                    "bloom": 1.25
                }
            }
        });
        let state_file_path = tmp.join("wallpaper.json");
        fs::write(&state_file_path, serde_json::to_vec(&raw_state).unwrap()).unwrap();

        let loaded = WallpaperStateFile::load_from(&state_file_path).unwrap();
        assert!(loaded.extra.contains_key("scene_properties"));

        let snap = scan_wallpaper_roots_isolated(
            &loaded,
            &[tmp.join("steamapps/workshop/content/431960")],
        );
        assert_eq!(snap.items.len(), 1, "Scene parsed and Application skipped");
        let item = &snap.items[0];
        assert_eq!(item.workshop_id.as_deref(), Some("3031680243"));
        assert_eq!(item.title, "Miku Starlight 4K");
        assert_eq!(item.kind, WallpaperKind::Scene);
        assert_eq!(item.resolution, WallpaperResolution::Uhd4K);
        assert_eq!(item.aspect, AspectCategory::Standard16x9);
        assert!(item.favorite);

        // Round-trip save must preserve `scene_properties`
        loaded.save_to(&state_file_path).unwrap();
        let reloaded = WallpaperStateFile::load_from(&state_file_path).unwrap();
        assert_eq!(reloaded.extra.get("scene_properties"), loaded.extra.get("scene_properties"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn smart_occlusion_and_smart_audio_mute_decisions_are_accurate() {
        let mut outputs = HashMap::new();
        outputs.insert(
            "DP-6".to_string(),
            NiriOutput {
                name: "DP-6".to_string(),
                make: "LG".to_string(),
                model: "4K".to_string(),
                serial: None,
                physical_size: None,
                modes: vec![],
                current_mode: Some(0),
                is_custom_mode: false,
                vrr_supported: true,
                vrr_enabled: true,
                logical: Some(NiriLogicalOutput {
                    x: 0,
                    y: 0,
                    width: 3072,
                    height: 1728,
                    scale: 1.25,
                    transform: "normal".to_string(),
                }),
            },
        );

        let mut live = NiriLiveState {
            connected: true,
            workspaces: vec![NiriWorkspace {
                id: 1,
                idx: 1,
                name: None,
                output: Some("DP-6".to_string()),
                is_urgent: false,
                is_active: true,
                is_focused: true,
                active_window_id: Some(10),
            }],
            ..NiriLiveState::default()
        };

        // Half-width window (1500x1680 on 3072x1728) -> NOT occluded
        live.windows.insert(
            10,
            NiriWindow {
                id: 10,
                title: Some("Terminal".to_string()),
                app_id: Some("Alacritty".to_string()),
                pid: Some(500),
                workspace_id: Some(1),
                is_focused: true,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout {
                    pos_in_scrolling_layout: Some([1, 1]),
                    tile_size: [1500.0, 1680.0],
                    window_size: [1500, 1680],
                    tile_pos_in_workspace_view: None,
                    window_offset_in_tile: [0.0, 0.0],
                },
                focus_timestamp: None,
            },
        );
        assert!(!compute_output_occlusion(&live, &outputs, Some("DP-6")));

        // Maximized / Fullscreen window (3000x1680 on 3072x1728) -> OCCLUDED!
        live.windows.get_mut(&10).unwrap().layout.tile_size = [3000.0, 1680.0];
        assert!(compute_output_occlusion(&live, &outputs, Some("DP-6")));

        // Opening Niri Overview reveals backdrop -> NOT occluded!
        live.overview_open = true;
        assert!(!compute_output_occlusion(&live, &outputs, Some("DP-6")));

        // Smart Auto-Mute:
        // Only mpvpaper itself playing -> do NOT mute
        let wp_stream = SinkInputInfo {
            index: 1,
            sink_index: 0,
            app_name: "mpvpaper".to_string(),
            binary_name: Some("mpvpaper".to_string()),
            media_name: None,
            icon_name: None,
            pid: Some(777),
            volume_percent: 80,
            muted: false,
            corked: false,
        };
        assert!(!should_auto_mute_wallpaper(
            false,
            true,
            PerfMode::Balanced,
            true,
            std::slice::from_ref(&wp_stream),
            Some(777),
        ));

        // Firefox starts playing uncorked audio -> auto-mute wallpaper!
        let browser_stream = SinkInputInfo {
            index: 2,
            sink_index: 0,
            app_name: "Firefox".to_string(),
            binary_name: Some("firefox".to_string()),
            media_name: Some("Video".to_string()),
            icon_name: None,
            pid: Some(888),
            volume_percent: 100,
            muted: false,
            corked: false,
        };
        assert!(should_auto_mute_wallpaper(
            false,
            true,
            PerfMode::Balanced,
            true,
            &[wp_stream.clone(), browser_stream],
            Some(777),
        ));

        // Gaming mode with `gaming_mute_wallpaper = true` -> auto-mute even without other audio!
        assert!(should_auto_mute_wallpaper(
            false,
            true,
            PerfMode::Gaming,
            true,
            &[wp_stream],
            Some(777),
        ));
    }

    #[test]
    fn mpvpaper_args_and_playlist_scheduler_intervals_work() {
        let args = WallpaperBackendController::build_mpvpaper_args(
            Some("DP-6"),
            Path::new("/wallpapers/nyx.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            false,
            None,
        );
        assert_eq!(args[0], "-l");
        assert_eq!(args[1], "background");
        assert_eq!(args[2], "-o");
        assert!(args[3].contains("no-config"));
        assert!(args[3].contains("loop-file=inf"));
        assert!(args[3].contains("hwdec=auto"));
        assert!(args[3].contains("background=color"));
        assert!(args[3].contains("background-color=#0b0f14"));
        assert!(args[3].contains("panscan=1.0"));
        assert!(args[3].contains("video-align-x=0.000"));
        assert!(args[3].contains("video-align-y=0.000"));
        assert_eq!(args[4], "DP-6");
        assert_eq!(args[5], "/wallpapers/nyx.mp4");

        // Multi-resolution `Auto` fit mode adaptation:
        // 16:9 / 16:10 on 4K 16:9 -> Cover (full-bleed)
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((2560, 1440)), Some((3840, 2160))),
            WallpaperFitMode::Cover
        );
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1920, 1200)), Some((3840, 2160))),
            WallpaperFitMode::Cover
        );
        // Portrait (747x1200) and square (703x703) on 4K 16:9 -> Contain (never cropped!)
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((747, 1200)), Some((3840, 2160))),
            WallpaperFitMode::Contain
        );
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((703, 703)), Some((3840, 2160))),
            WallpaperFitMode::Contain
        );
        // Portrait (1080x1920) on rotated vertical monitor (2160x3840) -> Cover!
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1080, 1920)), Some((2160, 3840))),
            WallpaperFitMode::Cover
        );

        // Draw rect alignment sign check (align_y = -1.0 anchors top when Cover crops vertically)
        let cover_top = WallpaperDisplayPrefs {
            mode: "cover".to_string(),
            align_y: -1.0,
            ..Default::default()
        };
        let (x, y, dw, dh, eff) = compute_wallpaper_draw_rect(1920.0, 1080.0, 1000.0, 2000.0, &cover_top);
        assert_eq!(eff, WallpaperFitMode::Cover);
        assert!((dw - 1920.0).abs() < 0.1 && (dh - 3840.0).abs() < 0.1);
        assert!(x.abs() < 0.1 && y.abs() < 0.1);

        // Per-wallpaper alignment override merges over global display losslessly
        let mut st = WallpaperStateFile::default();
        st.display.mode = "auto".to_string();
        st.set_per_wallpaper_alignment("/wp/portrait.mp4", Some(WallpaperFitMode::Cover));
        assert_eq!(
            st.effective_display_for(Some("/wp/portrait.mp4")).fit_mode(),
            WallpaperFitMode::Cover
        );
        assert_eq!(
            st.effective_display_for(Some("/wp/other.mp4")).fit_mode(),
            WallpaperFitMode::Auto
        );
        st.set_per_wallpaper_alignment("/wp/portrait.mp4", None);
        assert_eq!(st.per_wallpaper_alignment("/wp/portrait.mp4"), None);

        // Local wallpapers must never be hidden by Steam Workshop mature-only rating filters
        let local_item = WallpaperItem {
            id: "local1".to_string(),
            workshop_id: None,
            title: "My Local BG".to_string(),
            kind: WallpaperKind::Image,
            source: WallpaperSource::Local,
            canonical_key: "/home/u/Pictures/bg.png".to_string(),
            project_dir: None,
            media_path: PathBuf::from("/home/u/Pictures/bg.png"),
            preview_path: Some(PathBuf::from("/home/u/Pictures/bg.png")),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".to_string(),
            favorite: false,
            file_size_bytes: 1024,
            modified_unix_secs: 0,
        };
        let mature_only = WallpaperRatingFilter {
            everyone: false,
            questionable: false,
            mature: true,
            unrated: false,
        };
        let all_filter = WallpaperLibraryFilter::default();
        assert!(all_filter.matches(&local_item, &mature_only));
        let local_only = WallpaperLibraryFilter {
            source: Some(WallpaperSource::Local),
            ..Default::default()
        };
        assert!(local_only.matches(&local_item, &mature_only));
        let workshop_only = WallpaperLibraryFilter {
            source: Some(WallpaperSource::SteamWorkshop),
            ..Default::default()
        };
        assert!(!workshop_only.matches(&local_item, &mature_only));

        assert_eq!(PlaylistInterval::Min5.duration_ms(), 300_000);
        assert_eq!(PlaylistInterval::Min15.duration_ms(), 900_000);
        assert_eq!(PlaylistInterval::Min30.duration_ms(), 1_800_000);
        assert_eq!(PlaylistInterval::Hour1.duration_ms(), 3_600_000);

        // `linux-wallpaperengine` defaults to `--layer bottom` (preserves `wl_pointer` X-Ray input),
        // uses valid `--disable-particles`, passes `--set-property`, and binds `--bg` to `--screen-root`.
        let mut custom_prefs = WallpaperEnginePrefs::default();
        assert_eq!(custom_prefs.sanitized_layer(), "bottom");
        custom_prefs.particles = false;
        custom_prefs.mouse = true;
        custom_prefs.auto_mute = false;
        let lwe_props = vec![
            ("newproperty2".to_string(), "A1".to_string()),
            ("xray".to_string(), "1".to_string()),
        ];
        let lwe_args = WallpaperBackendController::build_scene_engine_args_full(
            Some("DP-6"),
            Path::new("/wp/3093693276"),
            WallpaperKind::Scene,
            None,
            &custom_prefs,
            &WallpaperAudioConfig::default(),
            WallpaperFitMode::Center,
            false,
            &lwe_props,
        );
        assert_eq!(lwe_args[0], "--layer");
        assert_eq!(lwe_args[1], "bottom");
        assert!(lwe_args.contains(&"--hwdec".to_string()));
        assert!(lwe_args.contains(&"--noautomute".to_string()));
        assert!(lwe_args.contains(&"--disable-particles".to_string()));
        assert!(!lwe_args.contains(&"--no-particles".to_string()));
        assert!(lwe_args.contains(&"--fullscreen-pause-only-active".to_string()));
        assert!(lwe_args.windows(2).any(|w| w == ["--set-property", "xray=1"]));
        assert!(lwe_args.windows(2).any(|w| w == ["--set-property", "newproperty2=A1"]));
        assert!(lwe_args.windows(4).any(|w| {
            w == ["--screen-root", "DP-6", "--bg", "/wp/3093693276"]
        }));
        assert!(lwe_args.windows(4).any(|w| w == ["--scaling", "fit", "--clamp", "border"]));

        // Background overview layer opt-in + Web flags when muted
        custom_prefs.layer = "background".to_string();
        let web_args = WallpaperBackendController::build_scene_engine_args_full(
            Some("DP-6"),
            Path::new("/wp/web1"),
            WallpaperKind::Web,
            None,
            &custom_prefs,
            &WallpaperAudioConfig::default(),
            WallpaperFitMode::Cover,
            true,
            &[],
        );
        assert!(web_args.windows(2).any(|w| w == ["--layer", "background"]));
        assert!(web_args.contains(&"--silent".to_string()));
        assert!(web_args.contains(&"--no-audio-processing".to_string()));
        assert!(web_args.contains(&"--ozone-platform=wayland".to_string()));
        assert!(web_args.contains(&"--mute-audio".to_string()));

        // Visible desktop in Gaming mode must NEVER freeze dynamic wallpaper
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut ctrl =
            WallpaperBackendController::new(env::temp_dir().join("unused-wp.json"), st);
        let unoccluded = rt.block_on(ctrl.sync_smart_pause(false, PerfMode::Gaming, true));
        assert!(!unoccluded.paused);
        let occluded = rt.block_on(ctrl.sync_smart_pause(true, PerfMode::Gaming, true));
        assert!(occluded.paused);
    }

    #[test]
    fn hardcoded_local_dir_sha256_import_dedup_and_scene_properties_work() {
        assert!(default_local_wallpapers_dir().ends_with("Pictures/Wallpapers"));

        let tmp = env::temp_dir().join(format!(
            "selandia-wp-dedup-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dest = tmp.join("Wallpapers");
        let src_dir = tmp.join("Incoming");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(&src_dir).unwrap();

        let src_a = src_dir.join("miku-a.png");
        let src_b_dup = src_dir.join("miku-copy.png");
        let src_c_unique = src_dir.join("miku-b.png");
        fs::write(&src_a, b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
        fs::write(&src_b_dup, b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
        fs::write(&src_c_unique, b"PNG_PAYLOAD_DIFFERENT_002").unwrap();

        let (first_path, copied1) = import_file_to_wallpapers_dir(&src_a, &dest).unwrap();
        assert!(copied1);
        assert!(first_path.is_file());

        // Importing byte-identical file under a different filename skips copy & returns existing!
        let (dup_path, copied2) = import_file_to_wallpapers_dir(&src_b_dup, &dest).unwrap();
        assert!(!copied2);
        assert_eq!(dup_path, first_path);

        let (_, copied3) = import_file_to_wallpapers_dir(&src_c_unique, &dest).unwrap();
        assert!(copied3);

        // Manual duplicate dropped inside dir is removed by `deduplicate_local_wallpapers_dir`
        fs::write(dest.join("z-manual-dup.png"), b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
        assert_eq!(deduplicate_local_wallpapers_dir(&dest).unwrap(), 1);
        assert!(first_path.is_file());
        assert!(!dest.join("z-manual-dup.png").exists());

        // `parse_scene_properties` parses BOM JSON, strips HTML, keeps bool/combo/slider/color/textinput
        let scene_dir = tmp.join("scene_xray");
        fs::create_dir_all(&scene_dir).unwrap();
        let pj = "\u{feff}{
            \"title\": \"XRay Demo\",
            \"type\": \"scene\",
            \"general\": {
                \"properties\": {
                    \"schemecolor\": {\"order\": 0, \"text\": \"ui_browse_properties_scheme_color\", \"type\": \"color\", \"value\": \"0.5 0.6 0.7\"},
                    \"xray\": {\"order\": 100, \"index\": 1, \"text\": \"<b>X-ray</b> &amp; Peek\", \"type\": \"bool\", \"value\": true},
                    \"variant\": {\"order\": 101, \"index\": 2, \"text\": \"差分\", \"type\": \"combo\", \"value\": \"B1\", \"options\": [{\"label\": \"白丝\", \"value\": \"B1\"}, {\"label\": \"黑丝\", \"value\": \"A1\"}]},
                    \"radius\": {\"order\": 102, \"index\": 3, \"text\": \"\", \"type\": \"slider\", \"min\": 0, \"max\": 1, \"step\": 0.1, \"precision\": 2, \"fraction\": true, \"value\": 0.3},
                    \"banner\": {\"order\": 103, \"text\": \"<img src='spam.png'>\", \"type\": \"text\"}
                }
            }
        }";
        fs::write(scene_dir.join("project.json"), pj).unwrap();
        let props = parse_scene_properties(&scene_dir);
        assert_eq!(props.len(), 4);
        assert_eq!(props[0].key, "schemecolor");
        assert_eq!(props[1].key, "xray");
        assert_eq!(props[1].label, "X-ray & Peek");
        assert_eq!(props[2].key, "variant");
        assert_eq!(props[3].key, "radius");
        assert_eq!(props[3].label, "radius");

        // `WallpaperStateFile` scene property round-trip + reset
        let mut st = WallpaperStateFile::default();
        st.set_scene_property("/wp/3093693276", "xray", "1");
        st.set_scene_property("/wp/3093693276", "variant", "A1");
        assert_eq!(
            st.scene_properties_for("/wp/3093693276"),
            vec![
                ("variant".to_string(), "A1".to_string()),
                ("xray".to_string(), "1".to_string()),
            ]
        );
        assert!(st.reset_scene_properties("/wp/3093693276"));
        assert!(st.scene_properties_for("/wp/3093693276").is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn playlist_finished_trigger_mpv_args_and_ipc_eof_detection_work() {
        assert_eq!(PlaylistTrigger::from_legacy("finished"), PlaylistTrigger::Finished);
        assert_eq!(PlaylistTrigger::from_legacy("eof"), PlaylistTrigger::Finished);
        assert_eq!(PlaylistTrigger::from_legacy("timer"), PlaylistTrigger::Timer);
        assert_eq!(PlaylistTrigger::from_legacy(""), PlaylistTrigger::Timer);
        assert_eq!(PlaylistTrigger::Finished.as_legacy_str(), "finished");
        assert_eq!(PlaylistTrigger::Timer.as_legacy_str(), "timer");

        let mut cfg = WallpaperPlaylistConfig::default();
        assert!(!cfg.is_finite_playback());
        cfg.enabled = true;
        cfg.trigger = "timer".to_string();
        assert!(!cfg.is_finite_playback());
        cfg.trigger = "finished".to_string();
        assert!(cfg.is_finite_playback());

        let finite_args = WallpaperBackendController::build_mpvpaper_args_with_playback(
            Some("DP-6"),
            Path::new("/wallpapers/demo.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            &WallpaperDisplayPrefs::default(),
            Some((3840, 2160)),
            Some((3840, 2160)),
            false,
            None,
            true,
        );
        assert!(finite_args[3].contains("loop-file=no"));
        assert!(finite_args[3].contains("keep-open=yes"));

        let loop_args = WallpaperBackendController::build_mpvpaper_args_with_playback(
            Some("DP-6"),
            Path::new("/wallpapers/demo.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            &WallpaperDisplayPrefs::default(),
            Some((3840, 2160)),
            Some((3840, 2160)),
            false,
            None,
            false,
        );
        assert!(loop_args[3].contains("loop-file=inf"));
        assert!(loop_args[3].contains("keep-open=no"));

        // Verify `configure_playlist_with_trigger` persists `"finished"` and `poll_playlist_due`
        // honors `paused` and non-video fallback interval.
        let tmp_state = env::temp_dir().join(format!(
            "selandia-wp-pl-test-{}.json",
            std::process::id()
        ));
        let mut ctrl = WallpaperBackendController::new(&tmp_state, WallpaperStateFile::default());
        ctrl.configure_playlist_with_trigger(
            true,
            PlaylistTrigger::Finished,
            PlaylistInterval::Min5,
            PlaylistOrder::Shuffle,
        )
        .unwrap();
        let reloaded = WallpaperStateFile::load_from(&tmp_state).unwrap();
        assert!(reloaded.playlist.enabled);
        assert_eq!(reloaded.playlist.trigger, "finished");
        assert_eq!(reloaded.playlist.minutes, 5);
        assert_eq!(reloaded.playlist.order, "random");
        let _ = fs::remove_file(&tmp_state);

        let items = vec![
            WallpaperItem {
                id: "v1".to_string(),
                workshop_id: None,
                title: "Video 1".to_string(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/wp/v1.mp4".to_string(),
                project_dir: None,
                media_path: PathBuf::from("/wp/v1.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".to_string(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            },
            WallpaperItem {
                id: "v2".to_string(),
                workshop_id: None,
                title: "Video 2".to_string(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/wp/v2.mp4".to_string(),
                project_dir: None,
                media_path: PathBuf::from("/wp/v2.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".to_string(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            },
        ];

        // Paused controller never fires timer rotation
        ctrl.state_mut().paused = true;
        ctrl.note_playlist_step(1_000);
        assert!(
            ctrl.poll_playlist_due(1_000 + 600_000, &items, &WallpaperLibraryFilter::default())
                .is_none()
        );
        ctrl.state_mut().paused = false;
        // When no mpvpaper video renderer is active (e.g. static image), fallback timer fires cleanly
        assert!(
            ctrl.poll_playlist_due(1_000 + 300_000, &items, &WallpaperLibraryFilter::default())
                .is_some()
        );

        // Verify `query_mpv_ipc_property_bool` against a local mock Unix socket mpv IPC server.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let sock_path = env::temp_dir().join(format!(
                "selandia-mock-mpv-{}-{}.sock",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let _ = fs::remove_file(&sock_path);
            let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
            let server = tokio::spawn(async move {
                if let Ok((stream, _)) = listener.accept().await {
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    if let Ok(Some(req)) = lines.next_line().await
                        && req.contains("eof-reached")
                    {
                        let _ = w
                            .write_all(b"{\"data\":true,\"request_id\":0,\"error\":\"success\"}\n")
                            .await;
                        let _ = w.flush().await;
                    }
                }
            });
            let eof = query_mpv_ipc_property_bool(&sock_path, "eof-reached").await;
            assert_eq!(eof, Some(true));
            let _ = server.await;
            let _ = fs::remove_file(&sock_path);
        });
    }

    #[test]
    fn loads_live_user_wallpaper_json_and_steam_workshop_431960_readonly() {
        let wp_path = WallpaperStateFile::default_path();
        if !wp_path.is_file() {
            return;
        }
        let state = WallpaperStateFile::load_from(&wp_path).expect("parse user 174KB wallpaper.json");
        let snap = scan_wallpaper_library(&state, &[]);
        // When user has Workshop 431960 or local wallpapers, scanner discovers them cleanly
        assert!(
            !snap.scanned_roots.is_empty() || !snap.items.is_empty(),
            "expected live wallpaper scan to inspect configured roots"
        );
    }

    #[test]
    fn mpvpaper_ipc_option_quotes_spaces_and_preflight_keeps_active_renderer() {
        let spaced = Path::new("/tmp/selandia space dir/mpv.sock");
        let args = WallpaperBackendController::build_mpvpaper_args(
            Some("DP-6"),
            Path::new("/wallpapers/nyx.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            false,
            Some(spaced),
        );
        assert_eq!(args[0], "-l");
        assert_eq!(args[1], "background");
        assert!(args[3].contains("input-ipc-server=\"/tmp/selandia space dir/mpv.sock\""));

        let ctl_injected = Path::new("/tmp/bad\nline.sock");
        assert!(format_mpv_ipc_server_opt(ctl_injected).is_none());

        // Streaming 64 KiB SHA-256 fingerprint across multi-chunk payload matches in-memory sha256_hex.
        let tmp_hash_file = env::temp_dir().join(format!(
            "selandia-stream-sha256-{}.bin",
            std::process::id()
        ));
        let payload = vec![0x5A_u8; 200 * 1024 + 137];
        fs::write(&tmp_hash_file, &payload).unwrap();
        let (len, digest, exact) = file_content_fingerprint_sha256(&tmp_hash_file).unwrap();
        assert!(exact);
        assert_eq!(len, payload.len() as u64);
        assert_eq!(digest, sha256_hex(&payload));
        let _ = fs::remove_file(&tmp_hash_file);
    }

    #[test]
    fn corrupt_wallpaper_json_dry_run_duplicates_and_apply_display_live_ipc_work() {
        let unique_dir = env::temp_dir().join(format!(
            "selandia-wp-fault-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&unique_dir).unwrap();

        // 1. Corrupt / truncated wallpaper.json returns explicit JSON error
        let corrupt_path = unique_dir.join("wallpaper.json");
        fs::write(&corrupt_path, b"{\"active_wallpaper\": ").unwrap();
        assert!(WallpaperStateFile::load_from(&corrupt_path).is_err());

        // 2. Dry-run `find_local_wallpaper_duplicates` previews exact duplicate & bytes without deleting
        let wp_dir = unique_dir.join("local");
        fs::create_dir_all(&wp_dir).unwrap();
        let orig = wp_dir.join("01-nyx.png");
        let dup = wp_dir.join("02-nyx-copy.png");
        let dup_bytes = b"DUP_PAYLOAD_123456789";
        fs::write(&orig, dup_bytes).unwrap();
        fs::write(&dup, dup_bytes).unwrap();

        let preview = find_local_wallpaper_duplicates(&wp_dir).unwrap();
        assert_eq!(preview, vec![(dup.clone(), dup_bytes.len() as u64)]);
        assert!(dup.is_file(), "dry-run must not delete duplicates");

        assert_eq!(deduplicate_local_wallpapers_dir(&wp_dir).unwrap(), 1);
        assert!(!dup.exists());
        assert!(find_local_wallpaper_duplicates(&wp_dir).unwrap().is_empty());

        // 3. `apply_display_live` mock mpv IPC: finite loop-file/keep-open toggle + EOF resume
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let sock_path = unique_dir.join("mock-mpv.sock");
            let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = std::sync::Arc::clone(&received);

            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let rec = std::sync::Arc::clone(&rec_srv);
                    tokio::spawn(async move {
                        let (r, mut w) = stream.into_split();
                        let mut lines = BufReader::new(r).lines();
                        while let Ok(Some(req)) = lines.next_line().await {
                            rec.lock().unwrap().push(req.clone());
                            let reply = if req.contains("eof-reached") {
                                "{\"data\":true,\"request_id\":0,\"error\":\"success\"}\n"
                            } else {
                                "{\"data\":null,\"request_id\":0,\"error\":\"success\"}\n"
                            };
                            if w.write_all(reply.as_bytes()).await.is_err() {
                                break;
                            }
                            let _ = w.flush().await;
                        }
                    });
                }
            });

            let child = tokio::process::Command::new("true")
                .spawn()
                .expect("spawn dummy exited child");
            let mut ctrl = WallpaperBackendController::new(
                unique_dir.join("ctrl-state.json"),
                WallpaperStateFile::default(),
            );
            ctrl.set_wallpaperd_binary_override(Some(None));
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid: 0,
                item_key: "test-video".to_string(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((1920, 1080)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: false,
                output_name: Some("DP-6".to_string()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: Instant::now(),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });

            // Finite playback: `loop-file` = "no", `keep-open` = true
            ctrl.state.playlist.enabled = true;
            ctrl.state.playlist.trigger = "finished".to_string();
            assert!(ctrl.apply_display_live(Some((1920, 1080))).await);

            let wait_for_cmd = |needle: &str| {
                let rec = std::sync::Arc::clone(&received);
                let needle = needle.to_string();
                async move {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
                    loop {
                        if rec.lock().unwrap().iter().any(|c| c.contains(&needle)) {
                            return;
                        }
                        assert!(
                            tokio::time::Instant::now() < deadline,
                            "timed out waiting for mock mpv IPC command containing {needle}"
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                }
            };

            wait_for_cmd(r#""loop-file","no""#).await;
            wait_for_cmd(r#""keep-open",true"#).await;
            received.lock().unwrap().clear();

            // Toggle back to infinite loop while paused/parked at EOF -> resumes cleanly
            ctrl.state.playlist.trigger = "timer".to_string();
            ctrl.state.paused = false;
            assert!(ctrl.apply_display_live(Some((1920, 1080))).await);

            wait_for_cmd(r#""loop-file","inf""#).await;
            wait_for_cmd(r#""keep-open",false"#).await;
            wait_for_cmd(r#"["seek",0,"absolute"]"#).await;
            wait_for_cmd(r#""pause",false"#).await;

            server.abort();
        });

        let _ = fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn oversized_project_json_and_symlink_cycles_are_safely_rejected() {
        use std::os::unix::fs::symlink;

        let unique = env::temp_dir().join(format!(
            "selandia-wp-symlinks-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);

        // 1. Oversized (> 2_000_000 bytes) project.json rejected safely
        let big_dir = unique.join("big_proj");
        fs::create_dir_all(&big_dir).unwrap();
        let big_json = big_dir.join("project.json");
        let padding = " ".repeat(2_050_000);
        fs::write(&big_json, format!("{{\"title\":\"Huge\",{padding}\"type\":\"scene\"}}")).unwrap();
        let state = WallpaperStateFile::default();
        assert!(parse_workshop_project_dir(&big_dir, &big_json, &state).is_none());
        assert!(parse_scene_properties(&big_dir).is_empty());

        // 2. Symlinked project.json (pointing outside) rejected safely
        let outside_secret = unique.join("outside.json");
        fs::write(&outside_secret, r#"{"title":"Escape","type":"scene"}"#).unwrap();
        let sym_dir = unique.join("sym_proj");
        fs::create_dir_all(&sym_dir).unwrap();
        let sym_json = sym_dir.join("project.json");
        symlink(&outside_secret, &sym_json).unwrap();
        assert!(parse_workshop_project_dir(&sym_dir, &sym_json, &state).is_none());
        assert!(parse_scene_properties(&sym_dir).is_empty());

        // 3. Symlink directory cycle does not hang or loop in `scan_dir_recursive`
        let root = unique.join("scan_root");
        let sub_a = root.join("sub_a");
        fs::create_dir_all(&sub_a).unwrap();
        fs::write(sub_a.join("safe.png"), b"PNG_DATA").unwrap();
        symlink(&root, sub_a.join("cycle_back")).unwrap();

        let mut visited = HashSet::new();
        let mut out = HashMap::new();
        scan_dir_recursive(&root, 0, &state, &mut visited, &mut out);
        assert_eq!(out.len(), 1);

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn hotswap_mpvpaper_video_sends_loadfile_and_updates_renderer_without_respawn() {
        let unique_dir = env::temp_dir().join(format!(
            "selandia-wp-hotswap-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique_dir);
        fs::create_dir_all(&unique_dir).unwrap();

        let video_a = unique_dir.join("a.mp4");
        let video_b = unique_dir.join("b \"spaced\".mp4");
        fs::write(&video_a, b"vid-a").unwrap();
        fs::write(&video_b, b"vid-b").unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let sock_path = unique_dir.join("mock-mpv-hotswap.sock");
            let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = std::sync::Arc::clone(&received);

            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    // Read each short single-command connection inline in FIFO accept order.
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    while let Ok(Some(req)) = lines.next_line().await {
                        rec_srv.lock().unwrap().push(req);
                        if w.write_all(b"{\"data\":null,\"request_id\":0,\"error\":\"success\"}\n")
                            .await
                            .is_err()
                        {
                            break;
                        }
                        let _ = w.flush().await;
                    }
                }
            });

            // Long-lived dummy child so `child.try_wait()` sees a running process
            let child = tokio::process::Command::new("sleep")
                .arg("30")
                .kill_on_drop(true)
                .spawn()
                .expect("spawn dummy running child");
            let original_pid = child.id().unwrap();

            let mut ctrl = WallpaperBackendController::new(
                unique_dir.join("ctrl-state.json"),
                WallpaperStateFile::default(),
            );
            ctrl.set_wallpaperd_binary_override(Some(None));
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid: original_pid,
                item_key: video_a.to_string_lossy().into_owned(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((1920, 1080)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: false,
                output_name: Some("DP-6".to_string()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: Instant::now(),
                last_eof_advance_attempt: Some(Instant::now()),
                paused_via_ipc: false,
                sigstopped: false,
            });

            let item_b = WallpaperItem {
                id: "vid-b".into(),
                workshop_id: None,
                title: "Video B".into(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: video_b.to_string_lossy().into_owned(),
                project_dir: None,
                media_path: video_b.clone(),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 5,
                modified_unix_secs: 0,
            };

            let action = ctrl
                .try_hotswap_mpvpaper_video(
                    &item_b,
                    Some("DP-6"),
                    Some((3840, 2160)),
                    &WallpaperDisplayPrefs::default(),
                    None,
                )
                .await
                .expect("video-to-video hot-swap must succeed via mock mpv IPC");
            assert_eq!(
                action,
                WallpaperRenderAction::ExternalMpvpaper {
                    pid: original_pid,
                    video_path: video_b.clone(),
                    backdrop_fallback: None,
                }
            );
            assert_eq!(ctrl.active_renderer_pid(), Some(original_pid));
            assert_eq!(
                ctrl.state().selection.as_ref().map(|s| s.path.as_str()),
                Some(item_b.canonical_key.as_str())
            );

            let wait_for_cmd = |needle: &str| {
                let rec = std::sync::Arc::clone(&received);
                let needle = needle.to_string();
                async move {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
                    loop {
                        if rec.lock().unwrap().iter().any(|c| c.contains(&needle)) {
                            return;
                        }
                        assert!(
                            tokio::time::Instant::now() < deadline,
                            "timed out waiting for mock mpv command containing {needle}"
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                }
            };
            wait_for_cmd("\"loadfile\"").await;
            wait_for_cmd("b \\\"spaced\\\".mp4").await;
            wait_for_cmd("\"set_property\",\"volume\"").await;
            wait_for_cmd("\"set_property\",\"pause\",false").await;

            // Verify strict EOF ordering: `loadfile` first, display/audio props next, `pause:false` last
            {
                let cmds = received.lock().unwrap();
                let load_pos = cmds.iter().position(|c| c.contains("\"loadfile\"")).unwrap();
                let keep_open_pos = cmds.iter().position(|c| c.contains("\"keep-open\"")).unwrap();
                let pause_pos = cmds
                    .iter()
                    .rposition(|c| c.contains("\"set_property\",\"pause\",false"))
                    .unwrap();
                assert_eq!(load_pos, 0, "loadfile must be sent FIRST on EOF hot-swap");
                assert!(keep_open_pos > load_pos && keep_open_pos < pause_pos);
                assert_eq!(
                    pause_pos,
                    cmds.len() - 1,
                    "pause:false must be sent LAST after loop-file/keep-open updates"
                );
            }
            received.lock().unwrap().clear();

            // Manual paused state sends `pause:true` rather than force-unpausing
            ctrl.state.paused = true;
            assert!(
                ctrl.try_hotswap_mpvpaper_video(
                    &item_b,
                    Some("DP-6"),
                    Some((3840, 2160)),
                    &WallpaperDisplayPrefs::default(),
                    None,
                )
                .await
                .is_some()
            );
            wait_for_cmd("\"set_property\",\"pause\",true").await;
            ctrl.state.paused = false;

            // Output mismatch falls back (`None`) instead of hijacking another display's mpvpaper
            assert!(
                ctrl.try_hotswap_mpvpaper_video(
                    &item_b,
                    Some("HDMI-A-1"),
                    Some((1920, 1080)),
                    &WallpaperDisplayPrefs::default(),
                    None,
                )
                .await
                .is_none()
            );

        ctrl.stop_external_renderer().await;
        server.abort();
    });

    let _ = fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn shuffle_avoids_back_to_back_repeats_via_recent_history() {
        let items: Vec<WallpaperItem> = (0..6)
            .map(|i| WallpaperItem {
                id: format!("id-{i}"),
                workshop_id: None,
                title: format!("Item {i}"),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: format!("/tmp/wp-{i}.png"),
                project_dir: None,
                media_path: PathBuf::from(format!("/tmp/wp-{i}.png")),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            })
            .collect();

        let mut state = WallpaperStateFile::default();
        state.playlist.enabled = true;
        state.playlist.order = "shuffle".to_string();
        let mut ctrl = WallpaperBackendController::new(PathBuf::from("/tmp/none.json"), state);
        ctrl.rng_state = 0x1234_5678_9ABC_DEF1;

        let filter = WallpaperLibraryFilter::default();
        let mut drawn: Vec<String> = Vec::with_capacity(20);
        for _ in 0..20 {
            let next = ctrl.select_next_wallpaper(&items, &filter).unwrap();
            ctrl.state.selection = Some(WallpaperSelectionEntry {
                path: next.canonical_key.clone(),
                mode: "preview".into(),
                fallback: None,
            });
            drawn.push(next.canonical_key.clone());
        }

        // With 6 items and window=min(8, 6/2)=3, no item may repeat within 3 steps (zero A->B->A loops!)
        for i in 1..drawn.len() {
            assert_ne!(drawn[i], drawn[i - 1], "consecutive repeat at {i}");
            if i >= 2 {
                assert_ne!(drawn[i], drawn[i - 2], "A->B->A repeat at {i}");
            }
        }
    }

    #[test]
    fn curated_playlist_queue_toggle_order_anti_repeat_and_fallback() {
        let items: Vec<WallpaperItem> = (0..5)
            .map(|i| WallpaperItem {
                id: format!("id-{i}"),
                workshop_id: None,
                title: format!("Item {i}"),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: format!("/tmp/curated-{i}.png"),
                project_dir: None,
                media_path: PathBuf::from(format!("/tmp/curated-{i}.png")),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            })
            .collect();

        let mut state = WallpaperStateFile::default();
        assert!(!state.is_in_playlist("/tmp/curated-3.png"));
        assert!(state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
        assert!(state.is_in_playlist("/tmp/curated-3.png"));
        // Seed a legacy duplicate entry and confirm removal deduplicates all occurrences cleanly
        state.playlist.items.push(WallpaperPlaylistEntry {
            path: "/tmp/curated-3.png".into(),
            mode: "live".into(),
        });
        assert!(!state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
        assert!(!state.is_in_playlist("/tmp/curated-3.png"));

        // Curated queue in reverse/custom order [3, 1, 4]
        assert!(state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
        assert!(state.toggle_playlist_item("/tmp/curated-1.png", "live"));
        assert!(state.toggle_playlist_item("/tmp/curated-4.png", "preview"));
        state.playlist.enabled = true;
        state.playlist.order = "sequential".to_string();
        let mut ctrl = WallpaperBackendController::new(PathBuf::from("/tmp/none.json"), state);
        let filter = WallpaperLibraryFilter::default();

        let mut seq_order = Vec::new();
        for _ in 0..4 {
            let next = ctrl.select_next_wallpaper(&items, &filter).unwrap();
            ctrl.state.selection = Some(WallpaperSelectionEntry {
                path: next.canonical_key.clone(),
                mode: "preview".into(),
                fallback: None,
            });
            seq_order.push(next.canonical_key.clone());
        }
        assert_eq!(
            seq_order,
            vec![
                "/tmp/curated-3.png",
                "/tmp/curated-1.png",
                "/tmp/curated-4.png",
                "/tmp/curated-3.png",
            ]
        );

        // Shuffle over curated queue never picks unqueued items (0 or 2) and avoids back-to-back repeats
        ctrl.state.playlist.order = "shuffle".to_string();
        ctrl.rng_state = 0xCAFE_BABE_1337_0001;
        for step in 0..15 {
            let prev = ctrl
                .state
                .selection
                .as_ref()
                .map(|s| s.path.clone())
                .unwrap();
            let next = ctrl.select_next_wallpaper(&items, &filter).unwrap();
            assert!(
                ctrl.state.is_in_playlist(&next.canonical_key),
                "shuffle step {step} selected unqueued item {}",
                next.canonical_key
            );
            assert_ne!(next.canonical_key, prev, "back-to-back repeat at step {step}");
            ctrl.state.selection = Some(WallpaperSelectionEntry {
                path: next.canonical_key.clone(),
                mode: "preview".into(),
                fallback: None,
            });
        }

        // If playlist.items references only missing/filtered-out paths, falls back cleanly to filtered library
        ctrl.state.playlist.order = "sequential".to_string();
        ctrl.state.selection = None;
        ctrl.playlist_cursor = 0;
        ctrl.state.playlist.items = vec![WallpaperPlaylistEntry {
            path: "/tmp/nonexistent-item.png".into(),
            mode: "preview".into(),
        }];
        let fallback = ctrl.select_next_wallpaper(&items, &filter).unwrap();
        assert_eq!(fallback.canonical_key, "/tmp/curated-0.png");
    }

    #[test]
    fn apply_display_live_pushes_volume_mute_and_speed_over_mpv_ipc() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::UnixListener;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let unique_dir = env::temp_dir().join(format!(
            "selandia-mpv-live-audio-speed-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique_dir);
        fs::create_dir_all(&unique_dir).unwrap();
        let sock_path = unique_dir.join("mpv.sock");

        rt.block_on(async {
            let listener = UnixListener::bind(&sock_path).unwrap();
            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = received.clone();
            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let rec = rec_srv.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(stream).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            rec.lock().unwrap().push(line);
                        }
                    });
                }
            });

            let child = tokio::process::Command::new("true").spawn().unwrap();
            let pid = child.id().unwrap_or(0);
            let mut state = WallpaperStateFile::default();
            state.audio.volume = 42;
            state.audio.muted = true;
            state.engine.speed = 1.75;
            let mut ctrl = WallpaperBackendController::new(unique_dir.join("state.json"), state);
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid,
                item_key: "/tmp/a.mp4".into(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((1920, 1080)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: true,
                output_name: Some("DP-6".into()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: std::time::Instant::now(),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });

            assert!(ctrl.apply_display_live(Some((3840, 2160))).await);
            for _ in 0..40 {
                let ready = {
                    let cmds = received.lock().unwrap();
                    cmds.iter().any(|c| c.contains("\"set_property\",\"volume\",42"))
                        && cmds.iter().any(|c| c.contains("\"set_property\",\"mute\",true"))
                        && cmds.iter().any(|c| c.contains("\"set_property\",\"speed\",1.75"))
                };
                if ready {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let cmds = received.lock().unwrap().clone();
            assert!(
                cmds.iter()
                    .any(|c| c.contains("\"set_property\",\"volume\",42")),
                "missing live volume IPC: {cmds:?}"
            );
            assert!(
                cmds.iter()
                    .any(|c| c.contains("\"set_property\",\"mute\",true")),
                "missing live mute IPC: {cmds:?}"
            );
            assert!(
                cmds.iter()
                    .any(|c| c.contains("\"set_property\",\"speed\",1.75")),
                "missing live speed IPC: {cmds:?}"
            );

            // Reset speed to 1.0 & unmute cleanly
            received.lock().unwrap().clear();
            ctrl.state.audio.volume = 85;
            ctrl.state.audio.muted = false;
            ctrl.state.engine.speed = 1.0;
            assert!(ctrl.apply_display_live(Some((3840, 2160))).await);
            for _ in 0..40 {
                let ready = {
                    let cmds2 = received.lock().unwrap();
                    cmds2.iter().any(|c| c.contains("\"set_property\",\"volume\",85"))
                        && cmds2.iter().any(|c| c.contains("\"set_property\",\"mute\",false"))
                        && cmds2.iter().any(|c| c.contains("\"set_property\",\"speed\",1.00"))
                };
                if ready {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let cmds2 = received.lock().unwrap().clone();
            assert!(cmds2
                .iter()
                .any(|c| c.contains("\"set_property\",\"volume\",85")));
            assert!(cmds2
                .iter()
                .any(|c| c.contains("\"set_property\",\"mute\",false")));
            assert!(cmds2
                .iter()
                .any(|c| c.contains("\"set_property\",\"speed\",1.00")));

            ctrl.stop_external_renderer().await;
            server.abort();
        });
        let _ = fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn fuzz_parse_vdf_library_paths_never_panics() {
        let mut seed: u64 = 0x5E1A_D1A9_0001_0001;
        let corpus = [
            "\"path\"\t\t\"/mnt/Games\"\n\"invalid\\",
            "\"path\" \"\"\"\" \"unclosed",
            "\"path\"   \"C:\\\\SteamLibrary\"\r\n\0\u{1F431}",
            "{{{{}}}}\"\"\"\n\t\"path\" \"/a/b/\u{3042}\"",
        ];
        for sample in corpus {
            let _ = parse_vdf_library_paths(sample);
        }
        let tokens = [
            "\"path\"", " ", "\t", "\n", "\"", "\\", "{", "}", "/", "libraryfolders",
            "\"mounted\"", "\u{65e5}", "\u{1F600}", "0", "\"/mnt/data\"",
        ];
        for _ in 0..600 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let len = ((seed >> 32) as usize % 24) + 1;
            let mut s = String::new();
            for _ in 0..len {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let idx = (seed >> 40) as usize % tokens.len();
                s.push_str(tokens[idx]);
            }
            let _ = parse_vdf_library_paths(&s);
        }
    }

    #[test]
    fn mixed_media_finished_trigger_and_broken_symlink_scan_resilience_work() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let dir = env::temp_dir().join(format!(
            "selandia-wp-resilience-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Valid image + broken symlink + non-UTF8 filename in isolated scan root
        let good_png = dir.join("alpha.png");
        fs::write(&good_png, b"\x89PNG\r\n\x1a\n").unwrap();
        let non_utf8 = dir.join(std::ffi::OsStr::from_bytes(b"bad_\xff_name.png"));
        fs::write(&non_utf8, b"\x89PNG\r\n\x1a\n").unwrap();
        let broken_link = dir.join("broken.png");
        let _ = symlink(dir.join("does-not-exist.png"), &broken_link);

        let mut state = WallpaperStateFile::default();
        state.playlist.enabled = true;
        state.playlist.trigger = "finished".to_string();
        state.playlist.minutes = 5;
        state.playlist.order = "sequential".to_string();
        state.playlist.items = vec![
            WallpaperPlaylistEntry {
                path: "/deleted/missing-entry.png".into(),
                mode: "preview".into(),
            },
            WallpaperPlaylistEntry {
                path: good_png.to_string_lossy().into_owned(),
                mode: "preview".into(),
            },
        ];

        let snap = scan_wallpaper_roots_isolated(&state, std::slice::from_ref(&dir));
        assert!(snap.items.iter().any(|i| i.media_path == good_png));
        assert!(!snap.items.iter().any(|i| i.media_path == broken_link));

        let mut ctrl = WallpaperBackendController::new(dir.join("state.json"), state);
        let filter = WallpaperLibraryFilter::default();
        // Deleted playlist entry is skipped cleanly -> resolves valid curated item
        let next = ctrl.select_next_wallpaper(&snap.items, &filter).unwrap();
        assert_eq!(next.media_path, good_png);

        // In `PlaylistTrigger::Finished`: static image / non-video advances via interval timer fallback
        assert!(ctrl.poll_playlist_due(1_000, &snap.items, &filter).is_none());
        let stepped = ctrl
            .poll_playlist_due(1_000 + 5 * 60_000 + 1, &snap.items, &filter)
            .unwrap();
        assert_eq!(stepped.media_path, good_png);

        // When an active Mpvpaper video renderer is running, timer does NOT cut off the video
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let child = tokio::process::Command::new("true").spawn().unwrap();
            let pid = child.id().unwrap_or(0);
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid,
                item_key: "vid.mp4".into(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: None,
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: false,
                output_name: Some("DP-6".into()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: None,
                backdrop_fallback: None,
                spawned_at: std::time::Instant::now(),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });
            assert!(
                ctrl.poll_playlist_due(1_000 + 20 * 60_000, &snap.items, &filter)
                    .is_none()
            );
            ctrl.stop_external_renderer().await;
        });

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fullscreen_pause_suppresses_finished_playlist_and_mpv_ipc_recovers_from_startup_enoent() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::UnixListener;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let unique = env::temp_dir().join(format!(
            "selandia-wp-wave15c-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();
        let sock_path = unique.join("late-mpv.sock");

        rt.block_on(async {
            // 1. Fullscreen auto-pause suppresses both `poll_playlist_due` and `poll_video_playback_finished`
            let mut state = WallpaperStateFile::default();
            state.playlist.enabled = true;
            state.playlist.trigger = "finished".to_string();
            state.playlist.minutes = 1;
            state.engine.pause_fullscreen = true;
            state.audio.volume = 68;
            let mut ctrl = WallpaperBackendController::new(unique.join("state.json"), state);

            let items = vec![WallpaperItem {
                id: "v1".into(),
                workshop_id: None,
                title: "Video 1".into(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/tmp/v1.mp4".into(),
                project_dir: None,
                media_path: PathBuf::from("/tmp/v1.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            }];
            let filter = WallpaperLibraryFilter::default();

            let pause_st = ctrl.sync_smart_pause(true, PerfMode::Balanced, false).await;
            assert!(pause_st.paused);
            assert!(ctrl.is_effectively_paused());
            assert!(ctrl.poll_playlist_due(1_000, &items, &filter).is_none());
            assert!(
                ctrl.poll_playlist_due(1_000 + 120_000, &items, &filter)
                    .is_none()
            );
            assert!(!ctrl.poll_video_playback_finished().await);

            // Even if `state.paused` lags behind `auto_pause_reasons`, `is_effectively_paused()` still protects
            ctrl.state.paused = false;
            assert!(ctrl.is_effectively_paused());
            assert!(!ctrl.poll_video_playback_finished().await);
            ctrl.sync_smart_pause(false, PerfMode::Balanced, false).await;

            // 2. Transient `ENOENT` on freshly spawned `mpvpaper` socket recovers when bound within 120ms
            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = received.clone();
            let delayed_sock = sock_path.clone();
            let delayed_srv = tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                let listener = UnixListener::bind(&delayed_sock).unwrap();
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let rec = rec_srv.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(stream).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            rec.lock().unwrap().push(line);
                        }
                    });
                }
            });

            let ok = send_mpv_audio_and_speed_properties(&sock_path, 68, false, 1.25).await;
            assert!(ok, "transient startup ENOENT must retry and deliver live audio/speed IPC");
            for _ in 0..25 {
                let ready = {
                    let cmds = received.lock().unwrap();
                    cmds.iter().any(|c| c.contains("\"set_property\",\"speed\",1.25"))
                };
                if ready {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert!(
                received
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|c| c.contains("\"set_property\",\"volume\",68"))
            );
            delayed_srv.abort();
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn finished_trigger_curated_playlist_mpv_ipc_hotswap_and_live_ordering_work_end_to_end() {
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let unique = env::temp_dir().join(format!(
            "selandia-wp-wave18a-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();

        let state_path = unique.join("wallpaper.json");
        let video_a = unique.join("video_a.mp4");
        let video_b = unique.join("video_b.mp4");
        fs::write(&video_a, b"dummy-mp4-a").unwrap();
        fs::write(&video_b, b"dummy-mp4-b").unwrap();

        let make_video_item = |id: &str, path: &Path| WallpaperItem {
            id: id.into(),
            workshop_id: None,
            title: id.into(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::Local,
            canonical_key: path.to_string_lossy().into_owned(),
            project_dir: None,
            media_path: path.to_path_buf(),
            preview_path: None,
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 11,
            modified_unix_secs: 0,
        };
        let item_a = make_video_item("video_a", &video_a);
        let item_b = make_video_item("video_b", &video_b);
        let library = vec![item_a.clone(), item_b.clone()];
        let filter = WallpaperLibraryFilter::default();

        // 1. Configure & persist `wallpaper.json` with curated playlist (`Finished` + `Sequential`), then reload.
        let mut init_state = WallpaperStateFile::default();
        init_state.playlist.items = vec![
            WallpaperPlaylistEntry {
                path: item_a.canonical_key.clone(),
                mode: "live".into(),
            },
            WallpaperPlaylistEntry {
                path: item_b.canonical_key.clone(),
                mode: "live".into(),
            },
        ];
        init_state.selection = Some(WallpaperSelectionEntry {
            path: item_a.canonical_key.clone(),
            mode: "live".into(),
            fallback: None,
        });
        init_state.audio.volume = 64;
        init_state.audio.muted = false;
        init_state.engine.speed = 1.35;
        init_state.display.mode = "auto".into();

        let mut writer_ctrl = WallpaperBackendController::new(&state_path, init_state);
        writer_ctrl
            .configure_playlist_with_trigger(
                true,
                PlaylistTrigger::Finished,
                PlaylistInterval::Min5,
                PlaylistOrder::Sequential,
            )
            .unwrap();

        let reloaded = WallpaperStateFile::load_from(&state_path).unwrap();
        assert!(reloaded.playlist.enabled);
        assert_eq!(reloaded.playlist.trigger_mode(), PlaylistTrigger::Finished);
        assert_eq!(reloaded.playlist.items.len(), 2);
        assert_eq!(reloaded.audio.volume, 64);
        assert!(!reloaded.audio.muted);
        assert!((reloaded.engine.speed - 1.35).abs() < 1e-6);

        let sock_path = unique.join("mpv-lifecycle.sock");

        rt.block_on(async {
            // Bind Unix socket before spawning so there is zero startup race.
            let listener = UnixListener::bind(&sock_path).unwrap();
            let eof_reached = std::sync::Arc::new(AtomicBool::new(false));
            let recorded_cmds = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let eof_srv = eof_reached.clone();
            let rec_srv = recorded_cmds.clone();

            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let (reader, mut writer) = stream.into_split();
                    let mut lines = BufReader::new(reader).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if line.contains("\"get_property\"") && line.contains("\"eof-reached\"") {
                            let val = eof_srv.load(AtomicOrdering::SeqCst);
                            let resp = format!("{{\"data\":{val},\"error\":\"success\"}}\n");
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.flush().await;
                        } else if line.contains("\"get_property\"") && line.contains("\"width\"") {
                            let _ = writer
                                .write_all(br#"{"data":3840,"error":"success"}"#.iter().chain(b"\n").copied().collect::<Vec<u8>>().as_slice())
                                .await;
                            let _ = writer.flush().await;
                        } else if line.contains("\"get_property\"") && line.contains("\"height\"") {
                            let _ = writer
                                .write_all(br#"{"data":2160,"error":"success"}"#.iter().chain(b"\n").copied().collect::<Vec<u8>>().as_slice())
                                .await;
                            let _ = writer.flush().await;
                        } else {
                            rec_srv.lock().unwrap().push(line);
                        }
                    }
                }
            });

            let child = tokio::process::Command::new("sleep")
                .arg("30")
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let initial_pid = child.id().unwrap();
            let mut ctrl = WallpaperBackendController::new(&state_path, reloaded);
            // Isolate this legacy mpvpaper fallback test from any host `selandia-wallpaperd` socket/binary.
            ctrl.set_wallpaperd_socket_path(unique.join("absent-wallpaperd.sock"));
            ctrl.set_wallpaperd_binary_override(Some(None));
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid: initial_pid,
                item_key: item_a.canonical_key.clone(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((3840, 2160)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: true,
                output_name: Some("DP-6".into()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: std::time::Instant::now() - std::time::Duration::from_millis(650),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });

            // 2. While `Mpvpaper` plays in `Finished` mode, timer never preempts the video, and `eof=false` does not advance.
            assert!(ctrl.poll_playlist_due(5_000_000, &library, &filter).is_none());
            assert!(!ctrl.poll_video_playback_finished().await);

            // 3. Mock `eof-reached=true` -> `poll_video_playback_finished` triggers advance once (with cooldown guard).
            eof_reached.store(true, AtomicOrdering::SeqCst);
            assert!(ctrl.poll_video_playback_finished().await);
            assert!(
                !ctrl.poll_video_playback_finished().await,
                "cooldown must prevent duplicate advance before swap completes"
            );

            // 4. Advance curated playlist to `video_b` and hot-swap via `loadfile replace` + live properties.
            let next = ctrl.select_next_wallpaper(&library, &filter).unwrap().clone();
            assert_eq!(next.media_path, video_b);

            let action = if command_in_path("mpvpaper") {
                ctrl.apply_wallpaper_for_output(&next, Some("DP-6"), Some((3840, 2160)), None)
                    .await
                    .unwrap()
            } else {
                let eff = ctrl.state().effective_display_for(Some(&next.canonical_key));
                ctrl.try_hotswap_mpvpaper_video(
                    &next,
                    Some("DP-6"),
                    Some((3840, 2160)),
                    &eff,
                    None,
                )
                .await
                .unwrap()
            };
            match action {
                WallpaperRenderAction::ExternalMpvpaper {
                    pid, video_path, ..
                } => {
                    assert_eq!(pid, initial_pid, "hot-swap must reuse live mpvpaper PID");
                    assert_eq!(video_path, video_b);
                }
                other => panic!("expected ExternalMpvpaper hotswap, got {other:?}"),
            }

            let persisted_after = WallpaperStateFile::load_from(&state_path).unwrap();
            assert_eq!(
                persisted_after.selection.as_ref().map(|s| s.path.as_str()),
                Some(item_b.canonical_key.as_str())
            );

            // Wait briefly for the async mock server to accept & read the final `pause` IPC connection.
            for _ in 0..40 {
                let ready = recorded_cmds
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|c| c.contains(r#""set_property","pause",false"#));
                if ready {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }

            // Verify strict IPC command ordering: `loadfile replace` -> display -> volume/mute/speed -> pause.
            let cmds = recorded_cmds.lock().unwrap().clone();
            let pos = |needle: &str| {
                cmds.iter()
                    .position(|c| c.contains(needle))
                    .unwrap_or_else(|| panic!("missing IPC cmd matching `{needle}` in {cmds:?}"))
            };
            let idx_load = pos("\"loadfile\"");
            assert!(cmds[idx_load].contains("video_b.mp4") && cmds[idx_load].contains("\"replace\""));
            let idx_loop = pos(r#""set_property","loop-file","no""#);
            let idx_keep = pos(r#""set_property","keep-open",true"#);
            let idx_vol = pos(r#""set_property","volume",64"#);
            let idx_mute = pos(r#""set_property","mute",false"#);
            let idx_speed = pos(r#""set_property","speed",1.35"#);
            let idx_pause = pos(r#""set_property","pause",false"#);
            assert!(
                idx_load < idx_loop
                    && idx_loop < idx_keep
                    && idx_keep < idx_vol
                    && idx_vol < idx_mute
                    && idx_mute < idx_speed
                    && idx_speed < idx_pause,
                "unexpected IPC command order: {cmds:?}"
            );

            // 5. Subsequent live audio/speed update reaches mock IPC server in order.
            recorded_cmds.lock().unwrap().clear();
            ctrl.state_mut().audio.volume = 35;
            ctrl.state_mut().audio.muted = true;
            ctrl.state_mut().engine.speed = 1.75;
            assert!(ctrl.apply_display_live(Some((2560, 1440))).await);
            for _ in 0..40 {
                let ready = recorded_cmds
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|c| c.contains(r#""set_property","speed",1.75"#));
                if ready {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let live_cmds = recorded_cmds.lock().unwrap().clone();
            let pos_live = |needle: &str| {
                live_cmds
                    .iter()
                    .position(|c| c.contains(needle))
                    .unwrap_or_else(|| {
                        panic!("missing live IPC cmd `{needle}` in {live_cmds:?}")
                    })
            };
            let v2 = pos_live(r#""set_property","volume",35"#);
            let m2 = pos_live(r#""set_property","mute",true"#);
            let s2 = pos_live(r#""set_property","speed",1.75"#);
            assert!(v2 < m2 && m2 < s2, "unexpected live order: {live_cmds:?}");

            ctrl.stop_external_renderer().await;
            server.abort();
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn selandia_wallpaperd_primary_load_pause_live_updates_eof_and_teardown_work_end_to_end() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let unique = env::temp_dir().join(format!(
            "selandia-wallpaperd-wire-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();

        let sock_path = unique.join("selandia-wallpaperd.sock");
        let state_path = unique.join("wallpaper.json");
        let video_a = unique.join("clip_a.mp4");
        let video_b = unique.join("clip_b.mp4");
        let preview_png = unique.join("preview.png");
        fs::write(&video_a, b"mp4-a").unwrap();
        fs::write(&video_b, b"mp4-b").unwrap();
        fs::write(&preview_png, b"\x89PNG\r\n\x1a\n").unwrap();

        let make_video = |id: &str, path: &Path| WallpaperItem {
            id: id.into(),
            workshop_id: None,
            title: id.into(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::Local,
            canonical_key: path.to_string_lossy().into_owned(),
            project_dir: None,
            media_path: path.to_path_buf(),
            preview_path: Some(preview_png.clone()),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 5,
            modified_unix_secs: 0,
        };
        let item_a = make_video("clip-a", &video_a);
        let item_b = make_video("clip-b", &video_b);
        let library = vec![item_a.clone(), item_b.clone()];
        let filter = WallpaperLibraryFilter::default();

        rt.block_on(async {
            let harness = selandia_wallpaperd::HeadlessDaemonHarness::start(sock_path.clone())
                .await
                .expect("start headless selandia-wallpaperd harness");

            let mut init_state = WallpaperStateFile::default();
            init_state.playlist.enabled = true;
            init_state.playlist.trigger = "finished".to_string();
            init_state.playlist.order = "sequential".to_string();
            init_state.playlist.items = vec![
                WallpaperPlaylistEntry {
                    path: item_a.canonical_key.clone(),
                    mode: "live".into(),
                },
                WallpaperPlaylistEntry {
                    path: item_b.canonical_key.clone(),
                    mode: "live".into(),
                },
            ];
            init_state.audio.volume = 72;
            init_state.audio.muted = false;
            init_state.engine.speed = 1.25;
            init_state.engine.layer = "background".to_string();

            let mut ctrl = WallpaperBackendController::new(&state_path, init_state);
            ctrl.set_wallpaperd_socket_path(&sock_path);
            let eof_notify = ctrl.wallpaperd_eof_notifier();

            // 1. Primary video apply uses `selandia-wallpaperd` (`NativeWallpaperd`, not `mpvpaper`)
            let action = ctrl
                .apply_wallpaper_for_output(&item_a, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .expect("apply video_a via selandia-wallpaperd");
            match action {
                WallpaperRenderAction::NativeWallpaperd {
                    pid,
                    video_path,
                    backdrop_fallback,
                } => {
                    assert_eq!(pid, std::process::id());
                    assert_eq!(video_path, video_a);
                    assert_eq!(backdrop_fallback.as_deref(), Some(preview_png.as_path()));
                }
                other => panic!("expected NativeWallpaperd, got {other:?}"),
            }
            assert!(ctrl.is_using_wallpaperd());
            assert!(ctrl.has_external_renderer());
            assert!(ctrl.is_playing_video_renderer());

            let st0 = ctrl.wallpaperd_client().status().await.unwrap();
            assert_eq!(st0.outputs[0].active_path.as_deref(), Some(video_a.to_string_lossy().as_ref()));
            assert!(st0.outputs[0].finite_playback);
            assert_eq!(st0.outputs[0].volume, 72);
            assert!(!st0.outputs[0].muted);
            assert!((st0.outputs[0].speed - 1.25).abs() < 1e-6);
            assert_eq!(st0.outputs[0].layer, WallpaperdLayer::Background);
            assert!(!st0.outputs[0].paused);
            assert!(st0.outputs[0].frame_callbacks_active);

            // 2. Native `SetPaused` on fullscreen occlusion AND screen lock (zero SIGSTOP!)
            let paused_fs = ctrl.sync_smart_pause(true, PerfMode::Balanced, true).await;
            assert!(paused_fs.paused);
            assert!(ctrl.is_renderer_paused());
            let st_fs = ctrl.wallpaperd_client().status().await.unwrap();
            assert!(st_fs.outputs[0].paused);
            assert!(!st_fs.outputs[0].frame_callbacks_active);

            // Lock while fullscreen -> both reasons tracked; un-occluding fullscreen stays paused until unlock!
            let paused_lock = ctrl.set_screen_locked(true).await;
            assert!(paused_lock.paused);
            assert!(paused_lock.auto_pause_reasons.iter().any(|r| r == "lock"));
            let still_locked = ctrl.sync_smart_pause(false, PerfMode::Balanced, true).await;
            assert!(still_locked.paused);
            assert_eq!(still_locked.auto_pause_reasons, vec!["lock".to_string()]);

            let resumed = ctrl.set_screen_locked(false).await;
            assert!(!resumed.paused);
            assert!(!ctrl.is_renderer_paused());
            let st_resumed = ctrl.wallpaperd_client().status().await.unwrap();
            assert!(!st_resumed.outputs[0].paused);
            assert!(st_resumed.outputs[0].frame_callbacks_active);

            // 3. Live `SetFitMode` + `SetAudio` + `SetSpeed` + `SetLayer` via `apply_display_live`
            ctrl.state_mut().display.mode = "contain".to_string();
            ctrl.state_mut().audio.volume = 40;
            ctrl.state_mut().audio.muted = true;
            ctrl.state_mut().engine.speed = 1.5;
            ctrl.state_mut().engine.layer = "bottom".to_string();
            assert!(ctrl.apply_display_live(Some((3840, 2160))).await);

            let st_live = ctrl.wallpaperd_client().status().await.unwrap();
            assert_eq!(st_live.outputs[0].requested_fit_mode, WallpaperdFitMode::Contain);
            assert_eq!(st_live.outputs[0].volume, 40);
            assert!(st_live.outputs[0].muted);
            assert!((st_live.outputs[0].speed - 1.5).abs() < 1e-6);
            assert_eq!(st_live.outputs[0].layer, WallpaperdLayer::Bottom);

            // 4. Smart mute updates `selandia-wallpaperd` audio stream cleanly & recognizes `selandia-wallpaperd` sink input
            let wd_stream = SinkInputInfo {
                index: 10,
                sink_index: 0,
                app_name: "selandia-wallpaperd".to_string(),
                binary_name: Some("selandia-wallpaperd".to_string()),
                media_name: None,
                icon_name: None,
                pid: Some(std::process::id()),
                volume_percent: 40,
                muted: false,
                corked: false,
            };
            assert!(is_wallpaper_sink_input(&wd_stream, Some(std::process::id())));
            assert!(is_wallpaper_sink_input(&wd_stream, None));

            // 5. Instant `VideoEof` event wakes `wallpaperd_eof_notifier` and advances playlist to `video_b`!
            assert!(ctrl.poll_playlist_due(9_999_999, &library, &filter).is_none());
            let notified = eof_notify.notified();
            harness.emit_video_eof("DP-6", video_a.to_string_lossy().as_ref());
            tokio::time::timeout(Duration::from_secs(2), notified)
                .await
                .expect("VideoEof must wake notifier instantaneously");
            assert!(ctrl.poll_video_playback_finished().await);
            assert!(
                !ctrl.poll_video_playback_finished().await,
                "cooldown must prevent duplicate advance before Load completes"
            );

            let next = ctrl.select_next_wallpaper(&library, &filter).unwrap().clone();
            assert_eq!(next.media_path, video_b);
            let act_b = ctrl
                .apply_wallpaper_for_output(&next, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .expect("load video_b via selandia-wallpaperd");
            assert!(matches!(act_b, WallpaperRenderAction::NativeWallpaperd { ref video_path, .. } if video_path == &video_b));

            let st_b = ctrl.wallpaperd_client().status().await.unwrap();
            assert_eq!(st_b.outputs[0].active_path.as_deref(), Some(video_b.to_string_lossy().as_ref()));

            // Stale `VideoEof` carrying `video_a` path must NOT advance `video_b`!
            harness.emit_video_eof("DP-6", video_a.to_string_lossy().as_ref());
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(!ctrl.poll_video_playback_finished().await);

            // 6. Externally-owned daemon survives `shutdown_on_exit` (since `spawned_by_self == false`),
            // while switching to a static image calls `stop_external_renderer` -> `Shutdown`.
            assert!(!ctrl.wallpaperd_spawned_by_self());
            ctrl.shutdown_on_exit().await;
            assert!(
                ctrl.wallpaperd_client().ping().await.is_ok(),
                "externally owned daemon must not be terminated on shell exit"
            );

            // Re-attach and verify `stop_external_renderer()` sends `Shutdown` cleanly.
            let _ = ctrl
                .apply_wallpaper_for_output(&item_b, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            let img_item = WallpaperItem {
                id: "img1".into(),
                workshop_id: None,
                title: "Static".into(),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: preview_png.to_string_lossy().into_owned(),
                project_dir: None,
                media_path: preview_png.clone(),
                preview_path: Some(preview_png.clone()),
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 8,
                modified_unix_secs: 0,
            };
            let img_act = ctrl
                .apply_wallpaper_for_output(&img_item, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            assert_eq!(
                img_act,
                WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: preview_png.clone(),
                }
            );
            assert!(!ctrl.is_using_wallpaperd());
            harness.stop().await;

            // 7. When `wallpaperd_spawned_by_self == true`, `shutdown_on_exit()` sends `Shutdown`
            // and leaves zero orphan socket behind.
            let owned_sock = unique.join("owned-wallpaperd.sock");
            let owned_harness =
                selandia_wallpaperd::HeadlessDaemonHarness::start(owned_sock.clone())
                    .await
                    .expect("start second headless harness");
            ctrl.set_wallpaperd_socket_path(&owned_sock);
            let _ = ctrl
                .apply_wallpaper_for_output(&item_a, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            ctrl.wallpaperd_spawned_by_self = true;
            ctrl.wallpaperd_spawned_pid = None;
            ctrl.shutdown_on_exit().await;
            assert!(!ctrl.wallpaperd_spawned_by_self());
            assert!(!ctrl.is_using_wallpaperd());
            for _ in 0..30 {
                if !owned_sock.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            assert!(
                !owned_sock.exists(),
                "self-spawned selandia-wallpaperd shutdown must unlink socket cleanly"
            );
            owned_harness.stop().await;
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn workshop_scene_fallback_uses_static_preview_without_aur_install_nag_and_toolchain_is_backcompat() {
        // Legacy JSON missing new `selandia_wallpaperd` / `selandia_capture` fields deserializes cleanly!
        let legacy: WallpaperToolchain =
            serde_json::from_str(r#"{"mpvpaper":true,"linux_wallpaperengine":false,"ffmpeg":true}"#)
                .unwrap();
        assert!(!legacy.selandia_wallpaperd);
        assert!(!legacy.selandia_capture);
        assert!(legacy.mpvpaper);
        assert!(legacy.has_video_backend());
        assert_eq!(WallpaperBackendController::backend_install_hint("linux-wallpaperengine"), "");
        assert_eq!(WallpaperBackendController::backend_install_hint("selandia-wallpaperd"), "");

        if command_in_path("linux-wallpaperengine") {
            return;
        }
        let unique = env::temp_dir().join(format!(
            "selandia-scene-preview-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();
        let preview_png = unique.join("preview.png");
        fs::write(&preview_png, b"\x89PNG\r\n\x1a\n").unwrap();

        let scene_item = WallpaperItem {
            id: "scene-1".into(),
            workshop_id: Some("3031680243".into()),
            title: "Miku 3D Scene".into(),
            kind: WallpaperKind::Scene,
            source: WallpaperSource::SteamWorkshop,
            canonical_key: unique.to_string_lossy().into_owned(),
            project_dir: Some(unique.clone()),
            media_path: unique.join("scene.pkg"),
            preview_path: Some(preview_png.clone()),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 10,
            modified_unix_secs: 0,
        };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut ctrl = WallpaperBackendController::new(
                unique.join("wallpaper.json"),
                WallpaperStateFile::default(),
            );
            let act = ctrl
                .apply_wallpaper_for_output(&scene_item, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            assert_eq!(
                act,
                WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: preview_png.clone(),
                }
            );
            assert_eq!(
                ctrl.state().selection.as_ref().map(|s| s.mode.as_str()),
                Some("preview")
            );
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn scene_engine_output_resolution_never_hardcodes_dp6() {
        let drm_dir = std::env::temp_dir().join(format!("selandia-drm-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&drm_dir);
        fs::create_dir_all(drm_dir.join("card0-HDMI-A-1")).unwrap();
        fs::create_dir_all(drm_dir.join("card0-eDP-1")).unwrap();
        fs::write(drm_dir.join("card0-HDMI-A-1/status"), "disconnected\n").unwrap();
        fs::write(drm_dir.join("card0-eDP-1/status"), "connected\n").unwrap();
        assert_eq!(
            first_connected_drm_output_in(&drm_dir).as_deref(),
            Some("eDP-1")
        );
        let _ = fs::remove_dir_all(&drm_dir);

        // Passing an explicit output name always uses that output directly.
        let args = WallpaperBackendController::build_scene_engine_args_full(
            Some("eDP-1"),
            Path::new("/wp/scene"),
            WallpaperKind::Scene,
            None,
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            WallpaperFitMode::Cover,
            false,
            &[],
        );
        assert!(args.windows(2).any(|w| w == ["--screen-root", "eDP-1"]));
    }
}
