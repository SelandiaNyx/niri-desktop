//! Lossless `~/.local/state/niridesk/wallpaper.json` state schema, per-output connector
//! overrides (`outputs.<connector>`), playlist queue operations, and `WallpaperFitMode` geometry
//! math.
//!
//! - **What this file owns**:
//!   - All serde data types persisted in `wallpaper.json` (`WallpaperStateFile`,
//!     `WallpaperSelectionEntry`, `WallpaperAudioConfig`, `WallpaperPlaylistConfig`,
//!     `WallpaperEnginePrefs`, `WallpaperDisplayPrefs`, `WallpaperRatingFilter`,
//!     `WallpaperOutputOverride`) with `#[serde(default)]` and `#[serde(flatten)]` `extra` so
//!     existing user configs and unknown Workshop fields round-trip losslessly.
//!   - Pure aspect/alignment/zoom geometry helpers (`WallpaperFitMode`,
//!     `resolve_effective_fit_mode`, `compute_wallpaper_draw_rect`) matching `niridesk-wallpaperd`.
//! - **Explicitly does NOT own**: Directory scanning (`scanner.rs`), `project.json` property parsing
//!   (`scene_props.rs`), occlusion/mute scheduling (`policies.rs`), or daemon IPC (`controller.rs`).
//! - **Fault-isolation & backward-compatibility boundaries**: Legacy `wallpaper.json` files
//!   missing `outputs` deserialize cleanly with empty `BTreeMap`; corrupt JSON returns an explicit
//!   `WallpaperError::Json` rather than overwriting user files on read.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::db::state_root_dir;

use super::policies::PlaylistTrigger;
use super::{WallpaperError, atomic_write_private};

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
        let trimmed = canonical_key.trim();
        if trimmed.is_empty() || max_entries == 0 {
            return;
        }
        if self.recent_history.last().map(String::as_str) != Some(trimmed) {
            self.recent_history.push(trimmed.to_string());
        }
        if self.recent_history.len() > max_entries {
            let drain = self.recent_history.len() - max_entries;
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
        !has_sel
            && !has_fit
            && self.align_x.is_none()
            && self.align_y.is_none()
            && self.zoom.is_none()
    }
}

/// Complete representation of `~/.local/state/niridesk/wallpaper.json`
/// preserving all Workshop `scene_properties`, `wallpaper_properties`, `playlists`, `outputs`,
/// and `presets`.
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
    /// Optional per-output wallpaper and display fit overrides keyed by dynamic Niri output name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, WallpaperOutputOverride>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl WallpaperStateFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("wallpaper.json")
    }

    pub fn load_from(path: &Path) -> Result<Self, WallpaperError> {
        const MAX_WALLPAPER_STATE_BYTES: usize = 4 * 1024 * 1024;
        let raw = match crate::fs_safe::read_string_bounded_strict(
            path,
            MAX_WALLPAPER_STATE_BYTES,
            true,
        ) {
            Ok(s) => s,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err.into()),
        };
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

    /// Reorder an item in `playlist.items` from `from_idx` to `to_idx`. Returns `true` when moved.
    pub fn move_playlist_item(&mut self, from_idx: usize, to_idx: usize) -> bool {
        let len = self.playlist.items.len();
        if from_idx >= len || to_idx >= len || from_idx == to_idx {
            return false;
        }
        let item = self.playlist.items.remove(from_idx);
        self.playlist.items.insert(to_idx, item);
        true
    }

    /// Remove an entry at `idx` from `playlist.items`. Returns `true` if removed.
    pub fn remove_playlist_item_at(&mut self, idx: usize) -> bool {
        if idx >= self.playlist.items.len() {
            return false;
        }
        self.playlist.items.remove(idx);
        true
    }

    /// Remove all entries from `playlist.items`.
    pub fn clear_playlist_items(&mut self) {
        self.playlist.items.clear();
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

    /// Return the configured override for a specific Niri output connector (if any).
    pub fn output_override(&self, output_name: &str) -> Option<&WallpaperOutputOverride> {
        let trimmed = output_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.outputs.get(trimmed)
    }

    /// Pin or unpin (`None`) an explicit wallpaper selection on `output_name`.
    pub fn set_output_wallpaper(
        &mut self,
        output_name: &str,
        entry: Option<WallpaperSelectionEntry>,
    ) {
        let key = output_name.trim();
        if key.is_empty() || key.eq_ignore_ascii_case("all") {
            return;
        }
        let cleaned = entry.filter(|e| !e.path.trim().is_empty());
        if let Some(sel) = cleaned {
            self.outputs.entry(key.to_string()).or_default().selection = Some(sel);
        } else if let Some(ov) = self.outputs.get_mut(key) {
            ov.selection = None;
            if ov.is_empty() {
                self.outputs.remove(key);
            }
        }
    }

    /// Set or clear (`None`) a per-output fit mode override for `output_name`.
    pub fn set_output_fit_mode(
        &mut self,
        output_name: &str,
        mode_override: Option<WallpaperFitMode>,
    ) {
        let key = output_name.trim();
        if key.is_empty() || key.eq_ignore_ascii_case("all") {
            return;
        }
        match mode_override {
            Some(mode) => {
                self.outputs.entry(key.to_string()).or_default().fit_mode =
                    Some(mode.as_str().to_string());
            }
            None => {
                if let Some(ov) = self.outputs.get_mut(key) {
                    ov.fit_mode = None;
                    if ov.is_empty() {
                        self.outputs.remove(key);
                    }
                }
            }
        }
    }

    /// Clear all per-output overrides for `output_name`, returning `true` if an entry existed.
    pub fn clear_output_override(&mut self, output_name: &str) -> bool {
        let key = output_name.trim();
        if key.is_empty() {
            return false;
        }
        self.outputs.remove(key).is_some()
    }

    /// Resolve the effective wallpaper selection for `output_name`, falling back to global `selection`.
    pub fn effective_selection_for_output(
        &self,
        output_name: Option<&str>,
    ) -> Option<&WallpaperSelectionEntry> {
        if let Some(out) = output_name
            && let Some(ov) = self.output_override(out)
            && let Some(ref sel) = ov.selection
            && !sel.path.trim().is_empty()
        {
            return Some(sel);
        }
        self.selection.as_ref()
    }

    /// Merge global `display`, per-wallpaper `wallpaper_properties[canonical_key]`, and optional
    /// per-output connector override `outputs[output_name]` in strictly increasing precedence.
    pub fn effective_display_for_output(
        &self,
        canonical_key: Option<&str>,
        output_name: Option<&str>,
    ) -> WallpaperDisplayPrefs {
        let mut out = self.effective_display_for(canonical_key);
        let Some(name) = output_name.map(str::trim).filter(|s| !s.is_empty()) else {
            return out;
        };
        let Some(ov) = self.output_override(name) else {
            return out;
        };
        if let Some(fit) = ov.parsed_fit_mode() {
            out.mode = fit.as_str().to_string();
        }
        if let Some(ax) = ov.align_x
            && ax.is_finite()
        {
            out.align_x = ax.clamp(-1.0, 1.0);
        }
        if let Some(ay) = ov.align_y
            && ay.is_finite()
        {
            out.align_y = ay.clamp(-1.0, 1.0);
        }
        if let Some(z) = ov.zoom
            && z.is_finite()
            && z > 0.0
        {
            out.zoom = z.clamp(0.5, 2.5);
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

#[cfg(test)]
mod tests {
    use std::env;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn fit_mode_auto_resolution_draw_rect_and_per_wallpaper_alignment_work() {
        // 16:9 / 16:10 on 4K 16:9 -> Cover (full-bleed)
        assert_eq!(
            resolve_effective_fit_mode(
                WallpaperFitMode::Auto,
                Some((2560, 1440)),
                Some((3840, 2160))
            ),
            WallpaperFitMode::Cover
        );
        assert_eq!(
            resolve_effective_fit_mode(
                WallpaperFitMode::Auto,
                Some((1920, 1200)),
                Some((3840, 2160))
            ),
            WallpaperFitMode::Cover
        );
        // Portrait (747x1200) and square (703x703) on 4K 16:9 -> Contain (never cropped!)
        assert_eq!(
            resolve_effective_fit_mode(
                WallpaperFitMode::Auto,
                Some((747, 1200)),
                Some((3840, 2160))
            ),
            WallpaperFitMode::Contain
        );
        assert_eq!(
            resolve_effective_fit_mode(
                WallpaperFitMode::Auto,
                Some((703, 703)),
                Some((3840, 2160))
            ),
            WallpaperFitMode::Contain
        );
        // Portrait (1080x1920) on rotated vertical monitor (2160x3840) -> Cover!
        assert_eq!(
            resolve_effective_fit_mode(
                WallpaperFitMode::Auto,
                Some((1080, 1920)),
                Some((2160, 3840))
            ),
            WallpaperFitMode::Cover
        );

        let cover_top = WallpaperDisplayPrefs {
            mode: "cover".to_string(),
            align_y: -1.0,
            ..Default::default()
        };
        let (x, y, dw, dh, eff) =
            compute_wallpaper_draw_rect(1920.0, 1080.0, 1000.0, 2000.0, &cover_top);
        assert_eq!(eff, WallpaperFitMode::Cover);
        assert!((dw - 1920.0).abs() < 0.1 && (dh - 3840.0).abs() < 0.1);
        assert!(x.abs() < 0.1 && y.abs() < 0.1);

        let mut st = WallpaperStateFile::default();
        st.display.mode = "auto".to_string();
        st.set_per_wallpaper_alignment("/wp/portrait.mp4", Some(WallpaperFitMode::Cover));
        assert_eq!(
            st.effective_display_for(Some("/wp/portrait.mp4"))
                .fit_mode(),
            WallpaperFitMode::Cover
        );
        assert_eq!(
            st.effective_display_for(Some("/wp/other.mp4")).fit_mode(),
            WallpaperFitMode::Auto
        );
        st.set_per_wallpaper_alignment("/wp/portrait.mp4", None);
        assert_eq!(st.per_wallpaper_alignment("/wp/portrait.mp4"), None);
    }

    #[test]
    fn per_output_overrides_playlist_reorder_and_legacy_json_roundtrip_work() {
        // Legacy JSON missing `outputs` deserializes cleanly.
        let legacy_json = r#"{"selection":{"path":"/wp/global.png","mode":"preview"},"display":{"mode":"cover"}}"#;
        let mut st: WallpaperStateFile = serde_json::from_str(legacy_json).unwrap();
        assert!(st.outputs.is_empty());
        assert_eq!(
            st.effective_selection_for_output(Some("eDP-1"))
                .map(|s| s.path.as_str()),
            Some("/wp/global.png")
        );

        // Per-output assignment & fit override take precedence over global & per-wallpaper.
        st.set_per_wallpaper_alignment("/wp/global.png", Some(WallpaperFitMode::Stretch));
        st.set_output_fit_mode("HDMI-A-1", Some(WallpaperFitMode::Contain));
        st.set_output_wallpaper(
            "HDMI-A-1",
            Some(WallpaperSelectionEntry {
                path: "/wp/secondary.mp4".to_string(),
                mode: "live".to_string(),
                fallback: None,
            }),
        );
        assert_eq!(
            st.effective_selection_for_output(Some("HDMI-A-1"))
                .map(|s| s.path.as_str()),
            Some("/wp/secondary.mp4")
        );
        assert_eq!(
            st.effective_display_for_output(Some("/wp/global.png"), Some("HDMI-A-1"))
                .fit_mode(),
            WallpaperFitMode::Contain
        );
        assert_eq!(
            st.effective_display_for_output(Some("/wp/global.png"), Some("eDP-1"))
                .fit_mode(),
            WallpaperFitMode::Stretch
        );

        // Clearing fields prunes empty entries cleanly.
        st.set_output_wallpaper("HDMI-A-1", None);
        assert!(st.output_override("HDMI-A-1").is_some());
        st.set_output_fit_mode("HDMI-A-1", None);
        assert!(st.output_override("HDMI-A-1").is_none());

        // Save/load round-trip preserves `outputs`.
        st.set_output_fit_mode("DP-2", Some(WallpaperFitMode::Center));
        let tmp = env::temp_dir().join(format!(
            "niridesk-wp-state-test-{}-{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        st.save_to(&tmp).unwrap();
        let reloaded = WallpaperStateFile::load_from(&tmp).unwrap();
        assert_eq!(
            reloaded.output_override("DP-2").and_then(|o| o.parsed_fit_mode()),
            Some(WallpaperFitMode::Center)
        );
        let _ = fs::remove_file(&tmp);

        // Playlist reorder and removal helpers.
        st.toggle_playlist_item("/wp/a.png", "preview");
        st.toggle_playlist_item("/wp/b.mp4", "live");
        st.toggle_playlist_item("/wp/c.png", "preview");
        assert!(st.move_playlist_item(2, 0));
        assert_eq!(
            st.playlist
                .items
                .iter()
                .map(|i| i.path.as_str())
                .collect::<Vec<_>>(),
            vec!["/wp/c.png", "/wp/a.png", "/wp/b.mp4"]
        );
        assert!(!st.move_playlist_item(0, 0));
        assert!(!st.move_playlist_item(0, 99));
        assert!(st.remove_playlist_item_at(1));
        assert_eq!(st.playlist.items.len(), 2);
        st.clear_playlist_items();
        assert!(st.playlist.items.is_empty());
    }
}
