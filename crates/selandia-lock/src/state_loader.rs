//! User theme & wallpaper state reader (`~/.local/state/selandia-niri/{appearance,wallpaper}.json`)
//! and zero-dependency POSIX wall-clock / bilingual date formatter.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use selandia_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset, find_preset};
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
struct AppearanceJson {
    preset: Option<String>,
    color_mode: Option<String>,
    eye_care: Option<String>,
    reduced_motion: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct WallpaperSelectionJson {
    path: Option<String>,
    fallback: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WallpaperJson {
    selection: Option<WallpaperSelectionJson>,
}

/// Resolved user visual context for `selandia-lock`.
#[derive(Debug, Clone)]
pub struct LockVisualConfig {
    pub theme: ResolvedTheme,
    pub wallpaper_path: Option<PathBuf>,
}

fn state_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("selandia-niri");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".local/state/selandia-niri");
    }
    PathBuf::from("/tmp/selandia-niri")
}

fn is_supported_image_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp"
    )
}

fn probe_workshop_preview(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    for candidate in ["preview.jpg", "preview.png", "preview.jpeg", "preview.webp"] {
        let p = dir.join(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Load the user's active `ResolvedTheme` and active wallpaper image path, applying optional CLI overrides.
pub fn load_visual_config(
    preset_override: Option<&str>,
    mode_override: Option<ColorMode>,
    wallpaper_override: Option<&Path>,
) -> LockVisualConfig {
    let dir = state_dir();
    let app_json: AppearanceJson = fs::read_to_string(dir.join("appearance.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    let preset = preset_override
        .and_then(find_preset)
        .or_else(|| app_json.preset.as_deref().and_then(find_preset))
        .unwrap_or_else(default_preset);

    let mode = mode_override.unwrap_or_else(|| {
        match app_json
            .color_mode
            .as_deref()
            .unwrap_or("dark")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "light" => ColorMode::Light,
            _ => ColorMode::Dark,
        }
    });

    let eye_care = match app_json
        .eye_care
        .as_deref()
        .unwrap_or("comfort")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "standard" | "off" => EyeCareMode::Standard,
        "night_warm" | "warm" | "night" => EyeCareMode::NightWarm,
        _ => EyeCareMode::Comfort,
    };

    let reduced_motion = app_json.reduced_motion.unwrap_or(false);
    let theme = preset.resolve(mode, eye_care, reduced_motion);

    let wallpaper_path = wallpaper_override
        .filter(|p| is_supported_image_file(p))
        .map(Path::to_path_buf)
        .or_else(|| resolve_active_wallpaper(&dir, mode));

    LockVisualConfig {
        theme,
        wallpaper_path,
    }
}

fn resolve_active_wallpaper(state_dir: &Path, mode: ColorMode) -> Option<PathBuf> {
    if let Ok(raw) = fs::read_to_string(state_dir.join("wallpaper.json"))
        && let Ok(wp) = serde_json::from_str::<WallpaperJson>(&raw)
        && let Some(sel) = wp.selection
    {
        if let Some(fb) = sel.fallback.as_deref() {
            let fb_path = Path::new(fb);
            if is_supported_image_file(fb_path) {
                return Some(fb_path.to_path_buf());
            }
        }
        if let Some(primary) = sel.path.as_deref() {
            let p = Path::new(primary);
            if is_supported_image_file(p) {
                return Some(p.to_path_buf());
            }
            if let Some(preview) = probe_workshop_preview(p) {
                return Some(preview);
            }
        }
    }

    // Check bundled Miku editorial lock backdrops if available in config or workspace.
    let asset_filename = match mode {
        ColorMode::Dark => "niri/assets/miku/miku-lock-dark.png",
        ColorMode::Light => "niri/assets/miku/miku-lock-light.png",
    };
    if let Some(home) = env::var_os("HOME") {
        let cfg_asset = PathBuf::from(&home)
            .join(".config")
            .join(asset_filename);
        if cfg_asset.is_file() {
            return Some(cfg_asset);
        }
    }
    let repo_asset = PathBuf::from(asset_filename);
    if repo_asset.is_file() {
        return Some(repo_asset);
    }

    None
}

/// Formatted local wall-clock & bilingual Chinese/English date strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockSnapshot {
    pub hh_mm: String,
    pub seconds: u8,
    pub date_subtitle: String,
}

impl ClockSnapshot {
    /// Capture current local wall-clock time via reentrant `libc::localtime_r`.
    pub fn now() -> Self {
        let epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        Self::from_unix_timestamp(epoch_secs)
    }

    /// Format an explicit Unix timestamp in local timezone.
    pub fn from_unix_timestamp(epoch_secs: libc::time_t) -> Self {
        let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
        // SAFETY: `epoch_secs` and `tm` are valid stack variables for reentrant `localtime_r`.
        let ptr = unsafe { libc::localtime_r(&raw const epoch_secs, &raw mut tm) };
        if ptr.is_null() {
            return Self {
                hh_mm: "00:00".to_string(),
                seconds: 0,
                date_subtitle: "01月01日 星期四  ·  THU 01 JAN".to_string(),
            };
        }

        let hour = tm.tm_hour.clamp(0, 23);
        let min = tm.tm_min.clamp(0, 59);
        let sec = tm.tm_sec.clamp(0, 59) as u8;
        let month = (tm.tm_mon + 1).clamp(1, 12);
        let mday = tm.tm_mday.clamp(1, 31);
        let wday = tm.tm_wday.clamp(0, 6) as usize;

        const ZH_WDAYS: [&str; 7] = [
            "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
        ];
        const EN_WDAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
        const EN_MONTHS: [&str; 12] = [
            "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
        ];

        let zh_wday = ZH_WDAYS[wday];
        let en_wday = EN_WDAYS[wday];
        let en_mon = EN_MONTHS[(month - 1) as usize];

        Self {
            hh_mm: format!("{hour:02}:{min:02}"),
            seconds: sec,
            date_subtitle: format!("{month:02}月{mday:02}日 {zh_wday}  ·  {en_wday} {mday:02} {en_mon}"),
        }
    }
}
