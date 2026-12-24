//! Read-only `$XDG_STATE_HOME/niridesk/*.json` state hydration and idempotent one-shot
//! SQLite `notification_history.json` migrator.
//!
//! - **What this file owns**: `UserDesktopState`, `MigratedLanguageState`,
//!   `MigratedAppearanceState`, `MigratedWallpaperState` (+ `WallpaperSelection`,
//!   `WallpaperAudioPrefs`, `WallpaperPlaylistItem`, `WallpaperPlaylist`),
//!   `MigratedPerformanceState`, `MigratedPowerState`, `MigratedNightLightState`,
//!   `load_user_desktop_state`, `load_user_desktop_state_from`, and
//!   `load_and_migrate_legacy_state`.
//! - **Explicitly does NOT own**: Mutating user JSON state files (`system_ops`,
//!   `wallpaper_engine`) or SQLite schema/WAL lifecycle (`db.rs`).
//! - **Safety & degradation invariants**: Missing or corrupt JSON files degrade cleanly to typed
//!   defaults (`read_json_or_default`) without creating, truncating, or deleting host files;
//!   notification migration is gated by `LEGACY_NOTIF_MIGRATION_KEY` in SQLite metadata so
//!   repeated invocations remain strictly idempotent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use niridesk_ipc::{DockEdge, PerfMode, RailStyle};
use serde::{Deserialize, Serialize};

use crate::db::{NewNotification, StateStore, state_root_dir};

use super::{AppsStoreError, GpuLaunchMode};

const LEGACY_NOTIF_MIGRATION_KEY: &str = "migrated_legacy_notification_history_v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MigratedLanguageState {
    #[serde(default = "default_zh_cn")]
    pub ui_language: String,
    #[serde(default)]
    pub session_locale: String,
}

fn default_zh_cn() -> String {
    "zh_CN".to_string()
}

impl Default for MigratedLanguageState {
    fn default() -> Self {
        Self {
            ui_language: default_zh_cn(),
            session_locale: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MigratedAppearanceState {
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default = "default_dark")]
    pub color_mode: String,
    #[serde(default = "default_comfort")]
    pub eye_care: String,
    #[serde(default)]
    pub corner_profile: Option<String>,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default = "default_ui_font")]
    pub font: String,
    #[serde(default = "default_font_size")]
    pub font_size: f64,
    #[serde(default = "default_font_scale_f32")]
    pub font_scale: f32,
    #[serde(default = "default_mono_font")]
    pub mono_font: String,
    #[serde(default = "default_mono_size")]
    pub mono_size: f64,
    #[serde(default)]
    pub icon_theme: Option<String>,
    #[serde(default)]
    pub audio_overamp: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(default = "default_true_flag")]
    pub wallpaper_colors: bool,
    #[serde(default)]
    pub wallpaper_seed: Option<String>,
    #[serde(default)]
    pub dynamic_palette_active: bool,
    #[serde(default)]
    pub dynamic_variant: Option<String>,
    #[serde(default)]
    pub dynamic_seeds: Vec<String>,
    #[serde(default)]
    pub optical_frost_ring: Option<bool>,
    #[serde(default)]
    pub hue_nudge_deg: Option<f32>,
    #[serde(default)]
    pub chroma_scale: Option<f32>,
    #[serde(default)]
    pub rail_edge: DockEdge,
    #[serde(default)]
    pub rail_style: RailStyle,
    #[serde(default = "default_true_flag")]
    pub rail_show_telemetry: bool,
    #[serde(default)]
    pub custom_opacity: Option<bool>,
    #[serde(default = "default_stage_ui_residence")]
    pub stage_ui_residence: String,
    #[serde(default = "default_ui_gtk_renderer")]
    pub ui_gtk_renderer: String,
}

fn default_stage_ui_residence() -> String {
    "balanced_resident".into()
}

fn default_ui_gtk_renderer() -> String {
    "vulkan_first".into()
}

fn default_true_flag() -> bool {
    true
}

fn default_font_scale_f32() -> f32 {
    1.0
}

fn default_preset() -> String {
    "niridesk_architectural".into()
}
fn default_dark() -> String {
    "dark".into()
}
fn default_comfort() -> String {
    "comfort".into()
}
fn default_ui_font() -> String {
    "Noto Sans CJK SC".into()
}
fn default_font_size() -> f64 {
    14.0
}
fn default_mono_font() -> String {
    "JetBrainsMono Nerd Font".into()
}
fn default_mono_size() -> f64 {
    11.5
}
fn default_opacity() -> f64 {
    0.95
}

impl Default for MigratedAppearanceState {
    fn default() -> Self {
        Self {
            preset: default_preset(),
            color_mode: default_dark(),
            eye_care: default_comfort(),
            corner_profile: None,
            reduced_motion: false,
            font: default_ui_font(),
            font_size: default_font_size(),
            font_scale: default_font_scale_f32(),
            mono_font: default_mono_font(),
            mono_size: default_mono_size(),
            icon_theme: None,
            audio_overamp: false,
            opacity: default_opacity(),
            wallpaper_colors: true,
            wallpaper_seed: None,
            dynamic_palette_active: false,
            dynamic_variant: None,
            dynamic_seeds: Vec::new(),
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
            rail_edge: DockEdge::Left,
            rail_style: RailStyle::FloatingIslands,
            rail_show_telemetry: true,
            custom_opacity: None,
            stage_ui_residence: default_stage_ui_residence(),
            ui_gtk_renderer: default_ui_gtk_renderer(),
        }
    }
}

impl MigratedAppearanceState {
    pub fn is_dark(&self) -> bool {
        !self.color_mode.eq_ignore_ascii_case("light")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperSelection {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperAudioPrefs {
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_vol_100")]
    pub volume: u8,
}

fn default_vol_100() -> u8 {
    100
}

impl Default for WallpaperAudioPrefs {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 100,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylistItem {
    pub path: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylist {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub minutes: u32,
    #[serde(default)]
    pub order: String,
    #[serde(default)]
    pub items: Vec<WallpaperPlaylistItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedWallpaperState {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(default)]
    pub selection: WallpaperSelection,
    #[serde(default)]
    pub audio: WallpaperAudioPrefs,
    #[serde(default)]
    pub playlist: WallpaperPlaylist,
}

impl MigratedWallpaperState {
    /// Resolve the best static image path for `niridesk-shell` `Background` layer & `niridesk-lock`
    /// (returning the cached Workshop PNG `fallback` when `selection.mode == "live"`).
    pub fn resolved_static_backdrop(&self) -> Option<PathBuf> {
        if let Some(ref fb) = self.selection.fallback
            && !fb.is_empty()
            && Path::new(fb).is_file()
        {
            return Some(PathBuf::from(fb));
        }
        if !self.selection.path.is_empty() && Path::new(&self.selection.path).is_file() {
            return Some(PathBuf::from(&self.selection.path));
        }
        self.selection
            .fallback
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedPerformanceState {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub work_mode: String,
    #[serde(default = "default_true")]
    pub auto_dynamic: bool,
    #[serde(default = "default_true")]
    pub gaming_vrr: bool,
    #[serde(default = "default_true")]
    pub gaming_low_latency_audio: bool,
    #[serde(default = "default_true")]
    pub gaming_auto_dnd: bool,
    #[serde(default = "default_true")]
    pub gaming_mute_wallpaper: bool,
    #[serde(default = "default_true")]
    pub gaming_pause_wallpaper: bool,
    #[serde(default)]
    pub custom_game_app_ids: Vec<String>,
}

fn default_true() -> bool {
    true
}

impl Default for MigratedPerformanceState {
    fn default() -> Self {
        Self {
            mode: "balanced".into(),
            work_mode: "balanced".into(),
            auto_dynamic: true,
            gaming_vrr: true,
            gaming_low_latency_audio: true,
            gaming_auto_dnd: true,
            gaming_mute_wallpaper: true,
            gaming_pause_wallpaper: true,
            custom_game_app_ids: Vec::new(),
        }
    }
}

impl MigratedPerformanceState {
    pub fn resolved_perf_mode(&self) -> PerfMode {
        PerfMode::from_slug(&self.mode).unwrap_or(PerfMode::Balanced)
    }

    pub fn resolved_work_mode(&self) -> PerfMode {
        PerfMode::from_slug(&self.work_mode).unwrap_or(PerfMode::Balanced)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedPowerState {
    #[serde(default = "default_lock_min")]
    pub lock_minutes: u32,
    #[serde(default = "default_screen_min")]
    pub screen_minutes: u32,
    #[serde(default = "default_suspend_min")]
    pub suspend_minutes: u32,
}

fn default_lock_min() -> u32 {
    10
}
fn default_screen_min() -> u32 {
    15
}
fn default_suspend_min() -> u32 {
    30
}

impl Default for MigratedPowerState {
    fn default() -> Self {
        Self {
            lock_minutes: 10,
            screen_minutes: 15,
            suspend_minutes: 30,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedNightLightState {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_kelvin")]
    pub kelvin: u16,
    #[serde(default)]
    pub schedule: bool,
    #[serde(default = "default_start_hour")]
    pub start_hour: u8,
    #[serde(default = "default_end_hour")]
    pub end_hour: u8,
}

fn default_kelvin() -> u16 {
    4200
}
fn default_start_hour() -> u8 {
    21
}
fn default_end_hour() -> u8 {
    7
}

impl Default for MigratedNightLightState {
    fn default() -> Self {
        Self {
            enabled: false,
            kelvin: 4200,
            schedule: false,
            start_hour: 21,
            end_hour: 7,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UserDesktopState {
    pub language: MigratedLanguageState,
    pub appearance: MigratedAppearanceState,
    pub wallpaper: MigratedWallpaperState,
    pub performance: MigratedPerformanceState,
    pub power: MigratedPowerState,
    pub night_light: MigratedNightLightState,
    pub gpu_app_prefs: HashMap<String, GpuLaunchMode>,
}

#[derive(Deserialize)]
struct LegacyGpuPrefItem {
    #[serde(default)]
    mode: String,
}

#[derive(Deserialize)]
struct LegacyNotificationItem {
    #[serde(default)]
    id: Option<u32>,
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    urgency: u8,
    #[serde(default)]
    timestamp: f64,
}

fn read_json_or_default<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(path, 4 * 1024 * 1024, true) else {
        return T::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Safely load all existing user JSON settings from `~/.local/state/niridesk/` (read-only;
/// never modifies, truncates, or deletes user files).
pub fn load_user_desktop_state() -> UserDesktopState {
    load_user_desktop_state_from(&state_root_dir())
}

/// Safely load all user desktop state JSON files from an explicit `state_dir`.
pub fn load_user_desktop_state_from(state_dir: &Path) -> UserDesktopState {
    let language = read_json_or_default(&state_dir.join("language.json"));
    let appearance = read_json_or_default(&state_dir.join("appearance.json"));
    let wallpaper = read_json_or_default(&state_dir.join("wallpaper.json"));
    let performance = read_json_or_default(&state_dir.join("performance.json"));
    let power = read_json_or_default(&state_dir.join("power.json"));
    let night_light = read_json_or_default(&state_dir.join("night-light.json"));

    let raw_gpu: HashMap<String, LegacyGpuPrefItem> =
        read_json_or_default(&state_dir.join("gpu_app_prefs.json"));
    let gpu_app_prefs = raw_gpu
        .into_iter()
        .map(|(k, v)| (k, GpuLaunchMode::from_legacy_str(&v.mode)))
        .collect();

    UserDesktopState {
        language,
        appearance,
        wallpaper,
        performance,
        power,
        night_light,
        gpu_app_prefs,
    }
}

/// Idempotently migrate legacy `notification_history.json` into the SQLite WAL `notifications` table
/// while loading the user's `zh_CN`, `wallpaper.json`, `performance.json`, and `power.json` state.
/// Returns `(UserDesktopState, imported_notification_count)`.
pub fn load_and_migrate_legacy_state(
    state_dir: &Path,
    store: &StateStore,
) -> Result<(UserDesktopState, usize), AppsStoreError> {
    let desktop_state = load_user_desktop_state_from(state_dir);

    // Check migration sentinel first so subsequent boots never re-scan or duplicate legacy alerts.
    if store.get_meta(LEGACY_NOTIF_MIGRATION_KEY)?.is_some() {
        return Ok((desktop_state, 0));
    }

    let notif_path = state_dir.join("notification_history.json");
    let mut imported = 0_usize;
    if let Ok(bytes) =
        crate::fs_safe::read_bytes_bounded_strict(&notif_path, 16 * 1024 * 1024, true)
        && let Ok(items) = serde_json::from_slice::<Vec<LegacyNotificationItem>>(&bytes)
    {
        for item in items.into_iter().rev() {
            let ts_ms = if item.timestamp > 0.0 {
                (item.timestamp * 1000.0) as i64
            } else {
                0
            };
            store.insert_notification(&NewNotification {
                external_id: item.id,
                app_name: item.app_name,
                app_icon: item.icon,
                summary: item.summary,
                body: item.body,
                category: item.category,
                urgency: item.urgency,
                actions: Vec::new(),
                timestamp_ms: ts_ms,
                read: true,
            })?;
            imported += 1;
        }
    }

    store.set_meta(LEGACY_NOTIF_MIGRATION_KEY, &imported.to_string())?;
    Ok((desktop_state, imported))
}
