//! Pure-Rust NDJSON Unix-domain socket IPC protocol contract for `niridesk-stage`.
//!
//! # Responsibilities
//! - Defines the shared wire types ([`StageRole`], [`StageWallpaperFitMode`],
//!   [`StageDisplayPrefs`], [`StageRequest`], [`StageResponse`], [`StageEvent`]) exchanged over
//!   newline-delimited JSON (`NDJSON`) between `niridesk-stage` and clients such as `niridesk-shell`
//!   or `niridesk-ctl`.
//! - Resolves private per-user runtime socket paths via [`resolve_default_stage_socket_path`]
//!   without ever falling back to world-writable `/tmp`.
//! - Provides strict input sanitization ([`StageDisplayPrefs::sanitized`]) so NaN, infinite, or
//!   out-of-range numeric preferences and malformed hex colors cannot poison shaders.
//!
//! # Non-Responsibilities
//! - Does NOT depend on `tokio`, spawn threads, bind sockets, or decode images (so
//!   `niridesk-stage` can consume this module with zero async runtime threads).
//! - Does NOT define `niridesk-shell`'s binary RPC framing (`framing.rs` / `protocol.rs`).
//!
//! # Safety & Invariants
//! - All socket path resolution strictly checks `$XDG_RUNTIME_DIR`, then verified owner-only
//!   `0700` `/run/user/<uid>`, then `$XDG_STATE_HOME/niridesk-stage/`, then
//!   `$HOME/.local/state/niridesk-stage/` (or `getpwuid_r`). Never `/tmp`.
//! - Single NDJSON request line cap is [`MAX_STAGE_IPC_LINE_BYTES`] (`64 KiB`).

use std::env;
use std::ffi::CStr;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr;

use serde::{Deserialize, Serialize};

/// Canonical Unix socket filename inside `$XDG_RUNTIME_DIR` (or private fallback dir).
pub const DEFAULT_STAGE_SOCKET_FILENAME: &str = "niridesk-stage.sock";

/// Hard safety cap for a single NDJSON IPC message line (64 KiB).
pub const MAX_STAGE_IPC_LINE_BYTES: usize = 64 * 1024;

/// Default backdrop hex color used when letterboxing or invalid hex colors are supplied.
pub const DEFAULT_STAGE_BG_COLOR: &str = "#0c1117";

/// Maximum physical edge dimension (in pixels) permitted for a hash-cached icon upload.
/// Combined with [`MAX_STAGE_ICON_PIXELS`] (`8,192` px -> `32 KiB` RGBA8, ~`43.7 KiB` base64),
/// supports both square HiDPI tray/symbolic icons (`<= 64×64`) and wide 2:1 brand emblems
/// (`<= 128×64`) while staying strictly below [`MAX_STAGE_IPC_LINE_BYTES`].
pub const MAX_STAGE_TRAY_ICON_PX: u16 = 128;

/// Hard safety cap on total `width × height` pixel area per uploaded icon (`32 KiB` raw RGBA8).
pub const MAX_STAGE_ICON_PIXELS: usize = 8192;

/// Maximum number of workspaces synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_WORKSPACES: usize = 12;

/// Maximum number of running application pills synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_APPS: usize = 8;

/// Maximum number of visible SNI tray icons synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_TRAY_ITEMS: usize = 8;

/// Maximum number of symbolic/brand UI icon slots synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_UI_ICONS: usize = 20;

/// Maximum number of declarative custom status capsules synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_CAPSULES: usize = 4;

/// Maximum number of reorderable end-zone control slots synced onto the Stage optical rail.
pub const MAX_STAGE_END_CONTROL_SLOTS: usize = 6;

/// Canonical ordering of the six reorderable end-zone control slots.
pub const CANONICAL_STAGE_END_CONTROLS: [&str; MAX_STAGE_END_CONTROL_SLOTS] =
    ["vol", "net", "bt", "batt", "perf", "notif"];

fn default_end_controls_order() -> Vec<String> {
    CANONICAL_STAGE_END_CONTROLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_one_u8() -> u8 {
    1
}

fn default_align_center() -> f64 {
    0.5
}

fn default_zoom_one() -> f64 {
    1.0
}

fn default_bg_color() -> String {
    DEFAULT_STAGE_BG_COLOR.to_string()
}

fn default_true() -> bool {
    true
}

fn default_rail_style() -> String {
    "floating_islands".to_string()
}

fn default_dock_edge() -> String {
    "left".to_string()
}

fn default_locale() -> String {
    "zh_CN".to_string()
}

fn default_perf_mode() -> String {
    "balanced".to_string()
}

fn default_stage_chroma_scale() -> f32 {
    1.0
}

fn default_scale_120() -> u32 {
    120
}

fn sanitize_label(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect()
}

/// Zero-dependency RFC 4648 base64 encoder for compact HiDPI RGBA8 tray icon payloads.
pub fn encode_rgba_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let (chunks, rem) = bytes.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Decode and validate a base64-encoded RGBA8 tray icon payload strictly matching `width × height × 4`.
pub fn decode_rgba_base64(b64: &str, width: u16, height: u16) -> Result<Vec<u8>, String> {
    if width == 0
        || height == 0
        || width > MAX_STAGE_TRAY_ICON_PX
        || height > MAX_STAGE_TRAY_ICON_PX
        || usize::from(width) * usize::from(height) > MAX_STAGE_ICON_PIXELS
    {
        return Err(format!(
            "tray icon dimensions {width}x{height} out of bounds (1..={MAX_STAGE_TRAY_ICON_PX}, area <= {MAX_STAGE_ICON_PIXELS})"
        ));
    }
    let expected_len = usize::from(width) * usize::from(height) * 4;
    let raw = b64.as_bytes();
    if !raw.len().is_multiple_of(4) || raw.len() > expected_len.div_ceil(3) * 4 + 4 {
        return Err("invalid base64 length for tray icon RGBA payload".to_string());
    }
    let decode_byte = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(expected_len);
    let (quads, _) = raw.as_chunks::<4>();
    for (idx, chunk) in quads.iter().enumerate() {
        let is_last = (idx + 1) * 4 == raw.len();
        let a = decode_byte(chunk[0]).ok_or_else(|| "invalid base64 character".to_string())?;
        let b = decode_byte(chunk[1]).ok_or_else(|| "invalid base64 character".to_string())?;
        let pad_c = chunk[2] == b'=';
        let pad_d = chunk[3] == b'=';
        if (pad_c || pad_d) && !is_last {
            return Err("unexpected base64 padding before final quantum".to_string());
        }
        if pad_c && !pad_d {
            return Err("malformed base64 padding".to_string());
        }
        out.push((a << 2) | (b >> 4));
        if !pad_c {
            let c = decode_byte(chunk[2]).ok_or_else(|| "invalid base64 character".to_string())?;
            out.push((b << 4) | (c >> 2));
            if !pad_d {
                let d =
                    decode_byte(chunk[3]).ok_or_else(|| "invalid base64 character".to_string())?;
                out.push((c << 6) | d);
            }
        }
    }
    if out.len() != expected_len {
        return Err(format!(
            "decoded RGBA length {} != expected {} ({width}x{height}x4)",
            out.len(),
            expected_len
        ));
    }
    Ok(out)
}

fn current_uid() -> u32 {
    // SAFETY: `getuid()` is thread-safe and infallible on POSIX systems.
    unsafe { libc::getuid() }
}

fn current_unix_home_dir() -> Option<PathBuf> {
    let uid = current_uid();
    // SAFETY: `libc::passwd` is plain C data safe to zero-initialize before `getpwuid_r`.
    let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut cap = 4096_usize;
    const MAX_CAP: usize = 1024 * 1024;
    loop {
        let mut buf = vec![0_u8; cap];
        // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers matching `getpwuid_r`.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut pwd,
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &raw mut result,
            )
        };
        if rc == libc::ERANGE {
            cap = cap.checked_mul(2)?;
            if cap > MAX_CAP {
                return None;
            }
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        // SAFETY: `pwd.pw_dir` points to a NUL-terminated string inside `buf`.
        let dir = unsafe { CStr::from_ptr(pwd.pw_dir) }
            .to_string_lossy()
            .into_owned();
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
}

fn is_verified_private_dir(path: &Path, expected_uid: u32) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            meta.file_type().is_dir() && meta.uid() == expected_uid && (meta.mode() & 0o077) == 0
        }
        Err(_) => false,
    }
}

fn resolve_stage_socket_path_from(
    xdg_runtime_dir: Option<PathBuf>,
    run_user_dir: &Path,
    xdg_state_home: Option<PathBuf>,
    home_dir: Option<PathBuf>,
    uid: u32,
) -> io::Result<PathBuf> {
    if let Some(dir) = xdg_runtime_dir.filter(|d| !d.as_os_str().is_empty()) {
        return Ok(dir.join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    if is_verified_private_dir(run_user_dir, uid) {
        return Ok(run_user_dir.join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    if let Some(state) = xdg_state_home.filter(|d| !d.as_os_str().is_empty()) {
        return Ok(state
            .join("niridesk-stage")
            .join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    if let Some(home) = home_dir.filter(|d| !d.as_os_str().is_empty()) {
        return Ok(home
            .join(".local/state/niridesk-stage")
            .join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "cannot resolve private niridesk-stage IPC socket directory (XDG_RUNTIME_DIR, /run/user/<uid>, XDG_STATE_HOME, and HOME are all unavailable)",
    ))
}

/// Strictly resolve a private per-user IPC socket path without ever falling back to `/tmp`.
///
/// Priority matches `niridesk-wallpaperd`:
/// `$XDG_RUNTIME_DIR` -> verified owner-only `0700` `/run/user/<uid>` ->
/// `$XDG_STATE_HOME/niridesk-stage/` -> `$HOME/.local/state/niridesk-stage/` (or `getpwuid_r`).
pub fn resolve_default_stage_socket_path() -> io::Result<PathBuf> {
    let uid = current_uid();
    let run_user = PathBuf::from(format!("/run/user/{uid}"));
    let xdg_runtime = env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    let xdg_state = env::var_os("XDG_STATE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    let home = env::var_os("HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(current_unix_home_dir);
    resolve_stage_socket_path_from(xdg_runtime, &run_user, xdg_state, home, uid)
}

/// Convenience wrapper returning the default private socket path, falling back to
/// `/run/user/<uid>/niridesk-stage.sock` (never shared `/tmp`).
pub fn default_stage_socket_path() -> PathBuf {
    resolve_default_stage_socket_path().unwrap_or_else(|_| {
        PathBuf::from(format!(
            "/run/user/{}/{DEFAULT_STAGE_SOCKET_FILENAME}",
            current_uid()
        ))
    })
}

/// Runtime surface role owned by a `niridesk-stage` daemon process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageRole {
    /// Owns ONLY the `Layer::Background` (`niridesk-wallpaper`) surface (zero rail surface).
    Wallpaper,
    /// Owns BOTH `niridesk-wallpaper` and the single tight-edge `niridesk-rail` surface.
    #[default]
    Full,
}

impl StageRole {
    pub const ALL: [Self; 2] = [Self::Wallpaper, Self::Full];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wallpaper => "wallpaper",
            Self::Full => "full",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "wallpaper" | "bg" | "background" => Some(Self::Wallpaper),
            "full" | "all" | "stage" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Aspect-ratio scaling strategy for static wallpapers rendered by `niridesk-stage`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageWallpaperFitMode {
    /// Picks `Cover` when image/viewport aspect ratio mismatch `<= 1.35`, else `Contain`.
    #[default]
    Auto,
    /// Proportional edge-to-edge fill (may crop overflowing edges).
    Cover,
    /// Proportional fit showing 100% of the image with optional blurred ambient backdrop.
    Contain,
    /// Non-proportional stretch matching viewport dimensions exactly.
    Stretch,
    /// Native 1:1 centered placement (scales down proportionally if larger than viewport).
    Center,
}

impl StageWallpaperFitMode {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Cover,
        Self::Contain,
        Self::Stretch,
        Self::Center,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cover => "cover",
            Self::Contain => "contain",
            Self::Stretch => "stretch",
            Self::Center => "center",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "auto" | "smart" | "adaptive" => Some(Self::Auto),
            "cover" | "fill" | "crop" => Some(Self::Cover),
            "contain" | "fit" | "letterbox" | "inside" => Some(Self::Contain),
            "stretch" | "distort" => Some(Self::Stretch),
            "center" | "original" | "unscaled" => Some(Self::Center),
            _ => None,
        }
    }

    /// Integer encoding passed directly to the GLSL `u_fit_mode` uniform.
    pub const fn as_shader_int(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::Cover => 1,
            Self::Contain => 2,
            Self::Stretch => 3,
            Self::Center => 4,
        }
    }
}

/// Sanitized wallpaper display preferences shared over IPC and consumed by `WALLPAPER_COVER_FS`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageDisplayPrefs {
    #[serde(default)]
    pub fit_mode: StageWallpaperFitMode,
    /// Normalized horizontal anchor (`0.0` = left, `0.5` = center, `1.0` = right).
    #[serde(default = "default_align_center")]
    pub align_x: f64,
    /// Normalized vertical anchor (`0.0` = top, `0.5` = center, `1.0` = bottom).
    #[serde(default = "default_align_center")]
    pub align_y: f64,
    /// Linear magnification factor (`0.5..=2.5`).
    #[serde(default = "default_zoom_one")]
    pub zoom: f64,
    /// Fallback solid backdrop color in `#rrggbb` hex format.
    #[serde(default = "default_bg_color")]
    pub bg_color: String,
    /// Whether `Contain`/`Center`/`Auto` letterbox margins render the Dual-Kawase blurred backdrop.
    #[serde(default = "default_true")]
    pub blur_backdrop: bool,
}

impl Default for StageDisplayPrefs {
    fn default() -> Self {
        Self {
            fit_mode: StageWallpaperFitMode::Auto,
            align_x: 0.5,
            align_y: 0.5,
            zoom: 1.0,
            bg_color: DEFAULT_STAGE_BG_COLOR.to_string(),
            blur_backdrop: true,
        }
    }
}

fn parse_rgb_hex(raw: &str) -> Option<[u8; 3]> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

impl StageDisplayPrefs {
    /// Return a defensive copy clamping NaN/inf/out-of-range coordinates and normalizing `bg_color`.
    pub fn sanitized(&self) -> Self {
        let align_x = if self.align_x.is_finite() {
            self.align_x.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let align_y = if self.align_y.is_finite() {
            self.align_y.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let zoom = if self.zoom.is_finite() {
            self.zoom.clamp(0.5, 2.5)
        } else {
            1.0
        };
        let bg_color = match parse_rgb_hex(&self.bg_color) {
            Some([r, g, b]) => format!("#{r:02x}{g:02x}{b:02x}"),
            None => DEFAULT_STAGE_BG_COLOR.to_string(),
        };
        Self {
            fit_mode: self.fit_mode,
            align_x,
            align_y,
            zoom,
            bg_color,
            blur_backdrop: self.blur_backdrop,
        }
    }

    /// Decode `bg_color` into normalized linear-input `[r, g, b]` floats in `0.0..=1.0`.
    pub fn bg_color_rgb_f32(&self) -> [f32; 3] {
        let [r, g, b] = parse_rgb_hex(&self.bg_color).unwrap_or([0x0c, 0x11, 0x17]);
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
        ]
    }
}

/// Compact workspace descriptor synced into `niridesk-stage`'s optical rail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailWorkspace {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub idx: u8,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub occupied: bool,
    #[serde(default)]
    pub column_count: u8,
}

/// Compact running application pill descriptor synced into `niridesk-stage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailApp {
    #[serde(default)]
    pub window_id: u64,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub title: String,
    /// Short 1–2 character monogram or compact fallback label rendered inside the app pill.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub focused: bool,
    /// Number of live windows grouped under this `app_id` (rendered as `1..=4` indicator pips).
    #[serde(default = "default_one_u8")]
    pub window_count: u8,
    /// Optional content hash for hash-incremental HiDPI app icon lookup.
    #[serde(default)]
    pub icon_hash: Option<u64>,
}

/// Compact symbolic/brand UI icon slot synced into `niridesk-stage` via hash-incremental upload.
///
/// Typical `slot` names: `"brand"`, `"vol"`, `"net"`, `"bt"`, `"batt"`, `"perf"`, `"notif"`,
/// `"ai"`, `"deck"`, `"power"`, `"media"`, `"mic_muted"`, `"awake"`, `"timer"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailUiIcon {
    #[serde(default)]
    pub slot: String,
    #[serde(default)]
    pub icon_hash: u64,
}

/// Compact SNI system tray item descriptor synced into `niridesk-stage`.
///
/// Strictly carries metadata + `icon_hash` (never raw pixel arrays) so routine `SyncRailState`
/// frames stay sub-2 KiB; Stage emits [`StageEvent::NeedTrayIcon`] only on texture cache miss
/// or output scale change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailTrayItem {
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub has_menu: bool,
    #[serde(default)]
    pub icon_hash: u64,
}

/// Compact declarative custom status capsule synced into `niridesk-stage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailCapsule {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub warn: bool,
}

/// Complete sanitized rail state snapshot pushed from `niridesk-shell` to `niridesk-stage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailState {
    #[serde(default = "default_true")]
    pub rail_visible: bool,
    #[serde(default = "default_rail_style")]
    pub rail_style: String,
    #[serde(default = "default_dock_edge")]
    pub dock_edge: String,
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default)]
    pub workspaces: Vec<StageRailWorkspace>,
    #[serde(default)]
    pub apps: Vec<StageRailApp>,
    #[serde(default)]
    pub clock_primary: String,
    #[serde(default)]
    pub clock_secondary: Option<String>,
    #[serde(default)]
    pub recording_active: bool,
    #[serde(default)]
    pub recording_label: Option<String>,
    #[serde(default)]
    pub focus_timer_label: Option<String>,
    /// `true` whenever any eligible MPRIS media player exists (Playing, Paused, or Stopped).
    #[serde(default)]
    pub media_present: bool,
    #[serde(default)]
    pub media_playing: bool,
    #[serde(default)]
    pub media_label: Option<String>,
    /// Normalized playback progress in permille (`0..=1000`, quantized to 1% steps for Idle 0 FPS).
    #[serde(default)]
    pub media_progress_permille: Option<u16>,
    /// `true` while the expanded Dynamic Island overlay (`niridesk-island`) is open.
    #[serde(default)]
    pub media_island_open: bool,
    #[serde(default = "default_true")]
    pub show_telemetry: bool,
    #[serde(default)]
    pub cpu_pct: u8,
    /// Optional rounded CPU package temperature in °C (`None` when sensor absent).
    #[serde(default)]
    pub cpu_temp_c: Option<i16>,
    #[serde(default)]
    pub gpu_pct: u8,
    /// Optional rounded primary GPU temperature in °C (`None` when sensor absent).
    #[serde(default)]
    pub gpu_temp_c: Option<i16>,
    #[serde(default)]
    pub mem_pct: u8,
    /// Optional rounded DIMM/memory temperature in °C (`spd5118`/`jc42`; `None` when sensor absent).
    #[serde(default)]
    pub mem_temp_c: Option<i16>,
    /// Legacy peak network load percentage (kept for wire compatibility; rail v3 no longer uses it).
    #[serde(default)]
    pub net_pct: u8,
    /// Optional compact memory used fallback label (e.g. `"9.6G"`, `"12G"`) when DIMM temp is absent.
    #[serde(default)]
    pub mem_used_label: Option<String>,
    /// Compact formatted peak throughput label (e.g. `"0K"`, `"2.4M"`).
    #[serde(default)]
    pub net_label: Option<String>,
    /// Compact formatted download throughput label (e.g. `"1.8M"`).
    #[serde(default)]
    pub net_rx_label: Option<String>,
    /// Compact formatted upload throughput label (e.g. `"320K"`).
    #[serde(default)]
    pub net_tx_label: Option<String>,
    /// `true` when download rate `>= NET_ACTIVE_BPS` (`64 KiB/s`).
    #[serde(default)]
    pub net_rx_active: bool,
    /// `true` when upload rate `>= NET_ACTIVE_BPS` (`64 KiB/s`).
    #[serde(default)]
    pub net_tx_active: bool,
    #[serde(default)]
    pub tray_items: Vec<StageRailTrayItem>,
    #[serde(default)]
    pub tray_total_count: u16,
    #[serde(default)]
    pub volume_pct: u8,
    #[serde(default)]
    pub volume_muted: bool,
    #[serde(default)]
    pub mic_muted: bool,
    #[serde(default)]
    pub net_connected: bool,
    #[serde(default)]
    pub net_wifi: bool,
    #[serde(default)]
    pub bt_enabled: bool,
    #[serde(default)]
    pub bt_connected: bool,
    #[serde(default)]
    pub idle_inhibited: bool,
    #[serde(default)]
    pub brightness_pct: Option<u8>,
    #[serde(default)]
    pub wireless_battery_pct: Option<u8>,
    #[serde(default)]
    pub unread_notifications: u16,
    #[serde(default)]
    pub dnd_enabled: bool,
    #[serde(default = "default_perf_mode")]
    pub perf_mode: String,
    /// Number of active screencast streams tracked from Niri 26.04 `EventStream` (`0` = pill hidden).
    #[serde(default)]
    pub active_cast_count: u8,
    /// `true` when at least one active screencast session has `is_dynamic_target == true`.
    #[serde(default)]
    pub active_cast_dynamic: bool,
    /// Optional compact target label for active screencast pill (e.g. `"CAST"` / `"WIN"` / `"DP-6"`).
    #[serde(default)]
    pub active_cast_label: Option<String>,
    /// Hash-only descriptors for themed HiDPI brand & symbolic UI icons (never raw pixels).
    #[serde(default)]
    pub ui_icons: Vec<StageRailUiIcon>,
    /// Per-island module visibility flags (backward-compatible `true` defaults).
    #[serde(default = "default_true")]
    pub show_workspaces: bool,
    #[serde(default = "default_true")]
    pub show_running_apps: bool,
    #[serde(default = "default_true")]
    pub show_media_capsule: bool,
    #[serde(default = "default_true")]
    pub show_activity_dots: bool,
    #[serde(default = "default_true")]
    pub show_tray: bool,
    #[serde(default = "default_true")]
    pub show_wireless_battery: bool,
    #[serde(default = "default_true")]
    pub show_perf_button: bool,
    #[serde(default = "default_true")]
    pub show_ai_button: bool,
    /// Ordered slug list of end-zone controls (`vol`, `net`, `bt`, `batt`, `perf`, `notif`).
    #[serde(default = "default_end_controls_order")]
    pub end_controls_order: Vec<String>,
    /// Evaluated zero-script declarative status capsules (`<= 4`).
    #[serde(default)]
    pub custom_capsules: Vec<StageRailCapsule>,
}

impl Default for StageRailState {
    fn default() -> Self {
        Self {
            rail_visible: true,
            rail_style: default_rail_style(),
            dock_edge: default_dock_edge(),
            locale: default_locale(),
            workspaces: vec![StageRailWorkspace {
                id: 1,
                idx: 1,
                name: None,
                active: true,
                occupied: false,
                column_count: 0,
            }],
            apps: Vec::new(),
            clock_primary: "00:00".to_string(),
            clock_secondary: None,
            recording_active: false,
            recording_label: None,
            focus_timer_label: None,
            media_present: false,
            media_playing: false,
            media_label: None,
            media_progress_permille: None,
            media_island_open: false,
            show_telemetry: true,
            cpu_pct: 0,
            cpu_temp_c: None,
            gpu_pct: 0,
            gpu_temp_c: None,
            mem_pct: 0,
            mem_temp_c: None,
            net_pct: 0,
            mem_used_label: None,
            net_label: None,
            net_rx_label: None,
            net_tx_label: None,
            net_rx_active: false,
            net_tx_active: false,
            tray_items: Vec::new(),
            tray_total_count: 0,
            volume_pct: 50,
            volume_muted: false,
            mic_muted: false,
            net_connected: true,
            net_wifi: false,
            bt_enabled: false,
            bt_connected: false,
            idle_inhibited: false,
            brightness_pct: None,
            wireless_battery_pct: None,
            unread_notifications: 0,
            dnd_enabled: false,
            perf_mode: default_perf_mode(),
            active_cast_count: 0,
            active_cast_dynamic: false,
            active_cast_label: None,
            ui_icons: Vec::new(),
            show_workspaces: true,
            show_running_apps: true,
            show_media_capsule: true,
            show_activity_dots: true,
            show_tray: true,
            show_wireless_battery: true,
            show_perf_button: true,
            show_ai_button: true,
            end_controls_order: default_end_controls_order(),
            custom_capsules: Vec::new(),
        }
    }
}

impl StageRailState {
    /// Look up the themed HiDPI icon hash for a named symbolic/brand slot (e.g. `"brand"`, `"vol"`).
    pub fn ui_icon_hash(&self, slot: &str) -> Option<u64> {
        self.ui_icons
            .iter()
            .find(|ic| ic.slot == slot && ic.icon_hash != 0)
            .map(|ic| ic.icon_hash)
    }
    /// Return a defensive copy bounding list sizes, string lengths, and numeric percentages.
    pub fn sanitized(&self) -> Self {
        let rail_style = match self.rail_style.trim().to_ascii_lowercase().as_str() {
            "unified_spine" | "unified-spine" | "spine" => "unified_spine".to_string(),
            _ => "floating_islands".to_string(),
        };
        let dock_edge = match self.dock_edge.trim().to_ascii_lowercase().as_str() {
            "right" => "right".to_string(),
            "top" => "top".to_string(),
            "bottom" => "bottom".to_string(),
            _ => "left".to_string(),
        };
        let locale = match self.locale.trim() {
            "en_US" | "en" | "en-US" => "en_US".to_string(),
            _ => "zh_CN".to_string(),
        };
        let perf_mode = match self.perf_mode.trim().to_ascii_lowercase().as_str() {
            "power_saver" | "powersaver" | "power-saver" => "power_saver".to_string(),
            "eco" => "eco".to_string(),
            "performance" => "performance".to_string(),
            "gaming" => "gaming".to_string(),
            _ => "balanced".to_string(),
        };

        let workspaces = self
            .workspaces
            .iter()
            .take(MAX_STAGE_RAIL_WORKSPACES)
            .map(|ws| StageRailWorkspace {
                id: ws.id,
                idx: ws.idx.clamp(1, 99),
                name: ws
                    .name
                    .as_deref()
                    .map(|n| sanitize_label(n, 24))
                    .filter(|s| !s.is_empty()),
                active: ws.active,
                occupied: ws.occupied,
                column_count: ws.column_count.min(12),
            })
            .collect();

        let apps = self
            .apps
            .iter()
            .take(MAX_STAGE_RAIL_APPS)
            .map(|app| StageRailApp {
                window_id: app.window_id,
                app_id: sanitize_label(&app.app_id, 64),
                title: sanitize_label(&app.title, 64),
                label: sanitize_label(&app.label, 4),
                focused: app.focused,
                window_count: app.window_count.clamp(1, 12),
                icon_hash: app.icon_hash.filter(|&h| h != 0),
            })
            .collect();

        let tray_items = self
            .tray_items
            .iter()
            .take(MAX_STAGE_RAIL_TRAY_ITEMS)
            .filter(|t| !t.item_id.is_empty())
            .map(|t| StageRailTrayItem {
                item_id: sanitize_label(&t.item_id, 128),
                label: sanitize_label(&t.label, 48),
                has_menu: t.has_menu,
                icon_hash: t.icon_hash,
            })
            .collect();

        let ui_icons = self
            .ui_icons
            .iter()
            .take(MAX_STAGE_RAIL_UI_ICONS)
            .filter(|ic| !ic.slot.is_empty() && ic.icon_hash != 0)
            .map(|ic| StageRailUiIcon {
                slot: sanitize_label(&ic.slot, 24),
                icon_hash: ic.icon_hash,
            })
            .collect();

        let mut end_controls_order: Vec<String> = Vec::with_capacity(MAX_STAGE_END_CONTROL_SLOTS);
        for raw in &self.end_controls_order {
            let norm = raw.trim().to_ascii_lowercase();
            if CANONICAL_STAGE_END_CONTROLS.contains(&norm.as_str())
                && !end_controls_order.iter().any(|s| s == &norm)
            {
                end_controls_order.push(norm);
            }
        }
        for canonical in CANONICAL_STAGE_END_CONTROLS {
            if !end_controls_order.iter().any(|s| s == canonical) {
                end_controls_order.push(canonical.to_string());
            }
        }

        let custom_capsules = self
            .custom_capsules
            .iter()
            .take(MAX_STAGE_RAIL_CAPSULES)
            .filter_map(|cap| {
                let id = sanitize_label(&cap.id, 24);
                let text = sanitize_label(&cap.text, 16);
                if id.is_empty() || text.is_empty() {
                    None
                } else {
                    Some(StageRailCapsule {
                        id,
                        text,
                        active: cap.active,
                        warn: cap.warn,
                    })
                }
            })
            .collect();

        Self {
            rail_visible: self.rail_visible,
            rail_style,
            dock_edge,
            locale,
            workspaces,
            apps,
            clock_primary: sanitize_label(&self.clock_primary, 16),
            clock_secondary: self
                .clock_secondary
                .as_deref()
                .map(|s| sanitize_label(s, 24))
                .filter(|s| !s.is_empty()),
            recording_active: self.recording_active,
            recording_label: self
                .recording_label
                .as_deref()
                .map(|s| sanitize_label(s, 16))
                .filter(|s| !s.is_empty()),
            focus_timer_label: self
                .focus_timer_label
                .as_deref()
                .map(|s| sanitize_label(s, 20))
                .filter(|s| !s.is_empty()),
            media_present: self.media_present || self.media_playing,
            media_playing: self.media_playing,
            media_label: self
                .media_label
                .as_deref()
                .map(|s| sanitize_label(s, 32))
                .filter(|s| !s.is_empty()),
            media_progress_permille: self.media_progress_permille.map(|v| v.min(1000)),
            media_island_open: self.media_island_open,
            show_telemetry: self.show_telemetry,
            cpu_pct: self.cpu_pct.min(100),
            cpu_temp_c: self.cpu_temp_c.map(|t| t.clamp(-40, 150)),
            gpu_pct: self.gpu_pct.min(100),
            gpu_temp_c: self.gpu_temp_c.map(|t| t.clamp(-40, 150)),
            mem_pct: self.mem_pct.min(100),
            mem_temp_c: self.mem_temp_c.map(|t| t.clamp(-40, 150)),
            net_pct: self.net_pct.min(100),
            mem_used_label: self
                .mem_used_label
                .as_deref()
                .map(|s| sanitize_label(s, 8))
                .filter(|s| !s.is_empty()),
            net_label: self
                .net_label
                .as_deref()
                .map(|s| sanitize_label(s, 12))
                .filter(|s| !s.is_empty()),
            net_rx_label: self
                .net_rx_label
                .as_deref()
                .map(|s| sanitize_label(s, 12))
                .filter(|s| !s.is_empty()),
            net_tx_label: self
                .net_tx_label
                .as_deref()
                .map(|s| sanitize_label(s, 12))
                .filter(|s| !s.is_empty()),
            net_rx_active: self.net_rx_active,
            net_tx_active: self.net_tx_active,
            tray_items,
            tray_total_count: self.tray_total_count.min(999),
            volume_pct: self.volume_pct.min(150),
            volume_muted: self.volume_muted,
            mic_muted: self.mic_muted,
            net_connected: self.net_connected,
            net_wifi: self.net_wifi,
            bt_enabled: self.bt_enabled,
            bt_connected: self.bt_connected,
            idle_inhibited: self.idle_inhibited,
            brightness_pct: self.brightness_pct.map(|v| v.min(100)),
            wireless_battery_pct: self.wireless_battery_pct.map(|v| v.min(100)),
            unread_notifications: self.unread_notifications.min(999),
            dnd_enabled: self.dnd_enabled,
            perf_mode,
            active_cast_count: self.active_cast_count.min(99),
            active_cast_dynamic: self.active_cast_dynamic && self.active_cast_count > 0,
            active_cast_label: self
                .active_cast_label
                .as_deref()
                .map(|s| sanitize_label(s, 16))
                .filter(|s| !s.is_empty()),
            ui_icons,
            show_workspaces: self.show_workspaces,
            show_running_apps: self.show_running_apps,
            show_media_capsule: self.show_media_capsule,
            show_activity_dots: self.show_activity_dots,
            show_tray: self.show_tray,
            show_wireless_battery: self.show_wireless_battery,
            show_perf_button: self.show_perf_button,
            show_ai_button: self.show_ai_button,
            end_controls_order,
            custom_capsules,
        }
    }
}

/// Interactive rail event forwarded from `niridesk-stage` back to `niridesk-shell` for execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StageRailAction {
    OpenLauncher,
    OpenStudioAppearance,
    BarToggle,
    FocusWorkspace {
        idx: u8,
    },
    StepWorkspace {
        delta: i8,
    },
    FocusWindow {
        window_id: u64,
    },
    CloseWindow {
        window_id: u64,
    },
    ToggleClockDrawer,
    ToggleRecording,
    /// Open the shell-hosted screencast quick control popover (Stage stays menu-free).
    OpenCastMenu,
    /// Toggle Niri's native Overview mode.
    ToggleOverview,
    MediaPlayPause,
    /// Click on the collapsed center media capsule: toggles/promotes the expanded Dynamic Island.
    ToggleMediaIsland,
    /// Pointer enter/leave transition on the collapsed center media capsule for hover-expand.
    HoverMediaIsland {
        entered: bool,
    },
    OpenQuickDeck,
    OpenQuickDeckSection {
        section: String,
    },
    OpenNotifications,
    ToggleDnd,
    OpenAiDrawer,
    OpenPowerMenu,
    OpenStudioCard {
        tab: String,
        card_id: String,
    },
    StepVolume {
        delta_pct: i8,
    },
    StepBrightness {
        delta_pct: i8,
    },
    ToggleMute,
    CyclePerfMode,
    /// Pointer hover entered/moved to a rail hit target (or left the rail when `target` is `None`).
    HoverTargetChanged {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        anchor_x: i32,
        #[serde(default)]
        anchor_y: i32,
    },
    ActivateTrayItem {
        item_id: String,
        x: i32,
        y: i32,
    },
    ContextMenuTrayItem {
        item_id: String,
        x: i32,
        y: i32,
    },
}

/// NDJSON request message sent from clients to `niridesk-stage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StageRequest {
    Ping,
    LoadWallpaper {
        path: String,
        #[serde(default)]
        display: StageDisplayPrefs,
    },
    /// Hide/clear the `Layer::Background` wallpaper surface so `niridesk-wallpaperd` can present
    /// live video without terminating a `StageRole::Full` daemon hosting the optical rail.
    ClearWallpaper,
    SetDisplayPrefs {
        display: StageDisplayPrefs,
    },
    SetTheme {
        preset_id: String,
        dark: bool,
        #[serde(default)]
        eye_care: Option<String>,
        #[serde(default)]
        corner_profile: Option<String>,
        #[serde(default)]
        reduced_motion: bool,
        #[serde(default)]
        opacity_override: Option<f32>,
        #[serde(default)]
        optical_frost_ring: bool,
        #[serde(default)]
        dynamic_seed_hex: Option<String>,
        #[serde(default)]
        dynamic_variant: Option<String>,
        #[serde(default)]
        hue_nudge_deg: f32,
        #[serde(default = "default_stage_chroma_scale")]
        chroma_scale: f32,
    },
    SetWindowAdjacent {
        adjacent: bool,
    },
    SetRailEdge {
        edge: String,
    },
    /// Push updated workspaces, running apps, clock, telemetry, and hash-only tray metadata.
    SyncRailState {
        state: Box<StageRailState>,
    },
    /// Upload HiDPI RGBA8 pixels for one hash-keyed tray/app icon strictly on cache miss.
    UploadTrayIcon {
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    },
    Subscribe,
    Shutdown,
}

/// NDJSON synchronous response emitted by `niridesk-stage` for each [`StageRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StageResponse {
    Pong {
        pid: u32,
        role: StageRole,
        bound_render_node: Option<String>,
        main_device_matches: bool,
        swap_interval: i32,
        active_wallpaper: Option<String>,
        window_adjacent: bool,
        adaptive_fade: f32,
        #[serde(default = "default_true")]
        wallpaper_visible: bool,
        #[serde(default)]
        rail_visible: bool,
        #[serde(default = "default_rail_style")]
        rail_style: String,
        #[serde(default = "default_dock_edge")]
        dock_edge: String,
        #[serde(default = "default_scale_120")]
        output_scale_120: u32,
    },
    Ok {
        #[serde(default)]
        message: Option<String>,
    },
    Subscribed,
    Error {
        message: String,
    },
}

/// Asynchronous NDJSON event broadcast to all clients that sent [`StageRequest::Subscribe`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StageEvent {
    WallpaperLoaded {
        path: String,
        width: u32,
        height: u32,
    },
    ColorFieldUpdated {
        path: String,
        seeds_hex: Vec<String>,
        /// Edge 95th-percentile relative luminance in permille (`0..=1000`),
        /// ordered `[top, right, bottom, left]` to match `ThemeUniformBlock::edge_luma_p95`.
        edge_luma_p95_permille: [u16; 4],
        mean_luma_permille: u16,
        scene_cut: bool,
    },
    AdaptiveFadeChanged {
        window_adjacent: bool,
        adaptive_fade: f32,
    },
    /// User interaction on the Stage optical rail delegated back to `niridesk-shell`.
    RailAction { action: StageRailAction },
    /// Emitted strictly on cache miss or HiDPI scale change to request physical-sized icon pixels.
    NeedTrayIcon {
        item_id: String,
        icon_hash: u64,
        target_px: u16,
    },
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn roundtrips_every_request_response_and_event_variant() {
        let requests = vec![
            StageRequest::Ping,
            StageRequest::LoadWallpaper {
                path: "/usr/share/backgrounds/sample.jpg".to_string(),
                display: StageDisplayPrefs {
                    fit_mode: StageWallpaperFitMode::Contain,
                    align_x: 0.25,
                    align_y: 0.75,
                    zoom: 1.4,
                    bg_color: "#112233".to_string(),
                    blur_backdrop: false,
                },
            },
            StageRequest::ClearWallpaper,
            StageRequest::SetDisplayPrefs {
                display: StageDisplayPrefs::default(),
            },
            StageRequest::SetTheme {
                preset_id: "miku_blueprint".to_string(),
                dark: true,
                eye_care: Some("comfort".to_string()),
                corner_profile: Some("soft_tactile".to_string()),
                reduced_motion: true,
                opacity_override: Some(0.88),
                optical_frost_ring: true,
                dynamic_seed_hex: Some("#39c5bb".to_string()),
                dynamic_variant: Some("vibrant".to_string()),
                hue_nudge_deg: 12.0,
                chroma_scale: 1.15,
            },
            StageRequest::SetWindowAdjacent { adjacent: true },
            StageRequest::SetRailEdge {
                edge: "right".to_string(),
            },
            StageRequest::SyncRailState {
                state: Box::new(StageRailState {
                    rail_visible: true,
                    rail_style: "floating_islands".to_string(),
                    dock_edge: "top".to_string(),
                    locale: "zh_CN".to_string(),
                    workspaces: vec![
                        StageRailWorkspace {
                            id: 10,
                            idx: 1,
                            name: Some("main".to_string()),
                            active: true,
                            occupied: true,
                            column_count: 2,
                        },
                        StageRailWorkspace {
                            id: 11,
                            idx: 2,
                            name: None,
                            active: false,
                            occupied: false,
                            column_count: 0,
                        },
                    ],
                    apps: vec![StageRailApp {
                        window_id: 42,
                        app_id: "Alacritty".to_string(),
                        title: "fish".to_string(),
                        label: "AL".to_string(),
                        focused: true,
                        window_count: 2,
                        icon_hash: Some(0x1234_5678),
                    }],
                    clock_primary: "05:45".to_string(),
                    clock_secondary: Some("12/20".to_string()),
                    recording_active: true,
                    recording_label: Some("00:12".to_string()),
                    focus_timer_label: Some("24:59".to_string()),
                    media_present: true,
                    media_playing: true,
                    media_label: Some("Track".to_string()),
                    media_progress_permille: Some(420),
                    media_island_open: true,
                    show_telemetry: true,
                    cpu_pct: 22,
                    cpu_temp_c: Some(46),
                    gpu_pct: 14,
                    gpu_temp_c: Some(41),
                    mem_pct: 41,
                    mem_temp_c: Some(32),
                    net_pct: 5,
                    mem_used_label: Some("12G".to_string()),
                    net_label: Some("1.2M".to_string()),
                    net_rx_label: Some("1.2M".to_string()),
                    net_tx_label: Some("180K".to_string()),
                    net_rx_active: true,
                    net_tx_active: true,
                    tray_items: vec![StageRailTrayItem {
                        item_id: ":1.42/StatusNotifierItem".to_string(),
                        label: "Fcitx5".to_string(),
                        has_menu: true,
                        icon_hash: 0xDEAD_BEEF_CAFE_0001,
                    }],
                    tray_total_count: 4,
                    volume_pct: 80,
                    volume_muted: false,
                    mic_muted: true,
                    net_connected: true,
                    net_wifi: false,
                    bt_enabled: true,
                    bt_connected: true,
                    idle_inhibited: true,
                    brightness_pct: Some(70),
                    wireless_battery_pct: Some(92),
                    unread_notifications: 3,
                    dnd_enabled: false,
                    perf_mode: "performance".to_string(),
                    active_cast_count: 1,
                    active_cast_dynamic: true,
                    active_cast_label: Some("CAST".to_string()),
                    ui_icons: vec![StageRailUiIcon {
                        slot: "brand".to_string(),
                        icon_hash: 0xABCD_0001,
                    }],
                    ..StageRailState::default()
                }),
            },
            StageRequest::UploadTrayIcon {
                icon_hash: 0xDEAD_BEEF_CAFE_0001,
                width: 2,
                height: 2,
                rgba_b64: encode_rgba_base64(&[255; 16]),
            },
            StageRequest::Subscribe,
            StageRequest::Shutdown,
        ];
        for req in requests {
            let line = serde_json::to_string(&req).expect("serialize StageRequest");
            let parsed: StageRequest = serde_json::from_str(&line).expect("parse StageRequest");
            assert_eq!(parsed, req);
        }

        // Minimal partial LoadWallpaper defaults display cleanly.
        let minimal: StageRequest =
            serde_json::from_str(r#"{"type":"load_wallpaper","path":"/a.png"}"#).unwrap();
        assert_eq!(
            minimal,
            StageRequest::LoadWallpaper {
                path: "/a.png".to_string(),
                display: StageDisplayPrefs::default(),
            }
        );

        // Legacy SetTheme payload without hue_nudge_deg/chroma_scale defaults cleanly.
        let legacy_theme: StageRequest =
            serde_json::from_str(r#"{"type":"set_theme","preset_id":"miku_blueprint","dark":true}"#)
                .unwrap();
        assert!(matches!(
            legacy_theme,
            StageRequest::SetTheme { hue_nudge_deg, chroma_scale, .. }
                if hue_nudge_deg == 0.0 && (chroma_scale - 1.0).abs() < 1e-6
        ));

        // Eco perf_mode survives StageRailState::sanitized().
        let eco_state = StageRailState {
            perf_mode: "eco".to_string(),
            ..StageRailState::default()
        }
        .sanitized();
        assert_eq!(eco_state.perf_mode, "eco");

        let responses = vec![
            StageResponse::Pong {
                pid: 1234,
                role: StageRole::Wallpaper,
                bound_render_node: Some("/dev/dri/renderD128".to_string()),
                main_device_matches: true,
                swap_interval: 0,
                active_wallpaper: Some("/a.png".to_string()),
                window_adjacent: true,
                adaptive_fade: 0.0,
                wallpaper_visible: true,
                rail_visible: false,
                rail_style: "floating_islands".to_string(),
                dock_edge: "left".to_string(),
                output_scale_120: 150,
            },
            StageResponse::Ok {
                message: Some("loaded".to_string()),
            },
            StageResponse::Ok { message: None },
            StageResponse::Subscribed,
            StageResponse::Error {
                message: "invalid format".to_string(),
            },
        ];
        for resp in responses {
            let line = serde_json::to_string(&resp).expect("serialize StageResponse");
            let parsed: StageResponse = serde_json::from_str(&line).expect("parse StageResponse");
            assert_eq!(parsed, resp);
        }

        let events = vec![
            StageEvent::WallpaperLoaded {
                path: "/a.png".to_string(),
                width: 1920,
                height: 1080,
            },
            StageEvent::ColorFieldUpdated {
                path: "/a.png".to_string(),
                seeds_hex: vec!["#39c5bb".to_string(), "#1f2933".to_string()],
                edge_luma_p95_permille: [120, 240, 180, 310],
                mean_luma_permille: 205,
                scene_cut: true,
            },
            StageEvent::AdaptiveFadeChanged {
                window_adjacent: true,
                adaptive_fade: 0.0,
            },
            StageEvent::RailAction {
                action: StageRailAction::FocusWorkspace { idx: 2 },
            },
            StageEvent::RailAction {
                action: StageRailAction::ContextMenuTrayItem {
                    item_id: ":1.42/StatusNotifierItem".to_string(),
                    x: 1200,
                    y: 28,
                },
            },
            StageEvent::RailAction {
                action: StageRailAction::OpenStudioCard {
                    tab: "performance-gaming".to_string(),
                    card_id: "perf-cockpit".to_string(),
                },
            },
            StageEvent::RailAction {
                action: StageRailAction::OpenCastMenu,
            },
            StageEvent::RailAction {
                action: StageRailAction::ToggleOverview,
            },
            StageEvent::NeedTrayIcon {
                item_id: ":1.42/StatusNotifierItem".to_string(),
                icon_hash: 0xDEAD_BEEF_CAFE_0001,
                target_px: 36,
            },
        ];
        for ev in events {
            let line = serde_json::to_string(&ev).expect("serialize StageEvent");
            let parsed: StageEvent = serde_json::from_str(&line).expect("parse StageEvent");
            assert_eq!(parsed, ev);
        }
    }

    #[test]
    fn rail_state_sanitized_and_rgba_base64_enforce_strict_bounds() {
        let raw = StageRailState {
            rail_style: "INVALID".to_string(),
            dock_edge: "diagonal".to_string(),
            cpu_pct: 250,
            mem_used_label: Some("1234567890\n".to_string()),
            volume_pct: 220,
            clock_primary: "12:34\n\x1b[31m".to_string(),
            workspaces: (0..20)
                .map(|i| StageRailWorkspace {
                    id: i as u64,
                    idx: i as u8,
                    name: None,
                    active: i == 0,
                    occupied: true,
                    column_count: 99,
                })
                .collect(),
            ..StageRailState::default()
        };
        let clean = raw.sanitized();
        assert_eq!(clean.rail_style, "floating_islands");
        assert_eq!(clean.dock_edge, "left");
        assert_eq!(clean.cpu_pct, 100);
        assert_eq!(clean.mem_used_label.as_deref(), Some("12345678"));
        assert_eq!(clean.volume_pct, 150);
        assert_eq!(clean.clock_primary, "12:34[31m");
        assert_eq!(clean.workspaces.len(), MAX_STAGE_RAIL_WORKSPACES);
        assert_eq!(clean.workspaces[0].idx, 1);
        assert_eq!(clean.workspaces[0].column_count, 12);

        // Base64 RGBA roundtrip & strict validation
        let pixels: Vec<u8> = (0..(4 * 4 * 4)).map(|v| (v * 7) as u8).collect();
        let encoded = encode_rgba_base64(&pixels);
        let decoded = decode_rgba_base64(&encoded, 4, 4).expect("decode 4x4 rgba");
        assert_eq!(decoded, pixels);
        assert!(decode_rgba_base64(&encoded, 0, 4).is_err());
        assert!(decode_rgba_base64(&encoded, MAX_STAGE_TRAY_ICON_PX + 1, 4).is_err());
        assert!(decode_rgba_base64(&encoded, 3, 4).is_err());
        assert!(decode_rgba_base64("!!!bad!!!", 1, 1).is_err());
    }

    #[test]
    fn display_prefs_sanitized_clamps_nan_bounds_and_invalid_hex() {
        let dirty = StageDisplayPrefs {
            fit_mode: StageWallpaperFitMode::Cover,
            align_x: f64::NAN,
            align_y: 9.0,
            zoom: f64::INFINITY,
            bg_color: "not-a-hex".to_string(),
            blur_backdrop: false,
        };
        let clean = dirty.sanitized();
        assert_eq!(clean.align_x, 0.5);
        assert_eq!(clean.align_y, 1.0);
        assert_eq!(clean.zoom, 1.0);
        assert_eq!(clean.bg_color, DEFAULT_STAGE_BG_COLOR);
        assert!(!clean.blur_backdrop);

        let neg = StageDisplayPrefs {
            fit_mode: StageWallpaperFitMode::Center,
            align_x: -3.0,
            align_y: f64::NEG_INFINITY,
            zoom: 0.01,
            bg_color: "AA55FF".to_string(),
            blur_backdrop: true,
        }
        .sanitized();
        assert_eq!(neg.align_x, 0.0);
        assert_eq!(neg.align_y, 0.5);
        assert_eq!(neg.zoom, 0.5);
        assert_eq!(neg.bg_color, "#aa55ff");
        assert!((neg.bg_color_rgb_f32()[0] - (0xAA as f32 / 255.0)).abs() < 1e-5);
    }

    #[test]
    fn role_and_fit_mode_slugs_roundtrip() {
        for role in StageRole::ALL {
            assert_eq!(StageRole::from_slug(role.as_str()), Some(role));
        }
        assert_eq!(StageRole::from_slug("invalid"), None);
        assert_eq!(StageRole::default(), StageRole::Full);

        for (idx, mode) in StageWallpaperFitMode::ALL.into_iter().enumerate() {
            assert_eq!(StageWallpaperFitMode::from_slug(mode.as_str()), Some(mode));
            assert_eq!(mode.as_shader_int(), idx as i32);
        }
    }

    #[test]
    fn socket_path_resolution_never_falls_back_to_tmp() {
        let uid = current_uid();
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "niridesk-stage-sockres-{}-{stamp}",
            std::process::id()
        ));
        let private_dir = base.join("private");
        let insecure_dir = base.join("insecure");
        fs::create_dir_all(&private_dir).unwrap();
        fs::create_dir_all(&insecure_dir).unwrap();
        fs::set_permissions(&private_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&insecure_dir, fs::Permissions::from_mode(0o755)).unwrap();

        // 1. XDG_RUNTIME_DIR wins.
        let p1 = resolve_stage_socket_path_from(
            Some(PathBuf::from("/run/user/custom")),
            &private_dir,
            Some(PathBuf::from("/state")),
            Some(PathBuf::from("/home/u")),
            uid,
        )
        .unwrap();
        assert_eq!(p1, PathBuf::from("/run/user/custom/niridesk-stage.sock"));

        // 2. Verified 0700 /run/user/<uid> wins over state/home.
        let p2 = resolve_stage_socket_path_from(
            None,
            &private_dir,
            Some(PathBuf::from("/state")),
            Some(PathBuf::from("/home/u")),
            uid,
        )
        .unwrap();
        assert_eq!(p2, private_dir.join(DEFAULT_STAGE_SOCKET_FILENAME));

        // 3. World/group-readable run_user dir is rejected -> falls back to XDG_STATE_HOME.
        let p3 = resolve_stage_socket_path_from(
            None,
            &insecure_dir,
            Some(PathBuf::from("/state")),
            Some(PathBuf::from("/home/u")),
            uid,
        )
        .unwrap();
        assert_eq!(
            p3,
            PathBuf::from("/state/niridesk-stage/niridesk-stage.sock")
        );

        // 4. Falls back to $HOME/.local/state/niridesk-stage/.
        let p4 = resolve_stage_socket_path_from(
            None,
            &insecure_dir,
            None,
            Some(PathBuf::from("/home/u")),
            uid,
        )
        .unwrap();
        assert_eq!(
            p4,
            PathBuf::from("/home/u/.local/state/niridesk-stage/niridesk-stage.sock")
        );

        // 5. All unavailable -> returns Err (never /tmp!).
        let err = resolve_stage_socket_path_from(None, &insecure_dir, None, None, uid);
        assert!(err.is_err());

        let _ = fs::remove_dir_all(&base);
        let live = default_stage_socket_path();
        assert!(
            !live.starts_with("/tmp"),
            "default_stage_socket_path must never resolve under /tmp: {live:?}"
        );
    }

    #[test]
    fn rail_state_sanitizes_control_order_and_custom_capsules() {
        let raw = StageRailState {
            end_controls_order: vec![
                "notif".into(),
                "bogus".into(),
                "vol".into(),
                "notif".into(),
                "perf".into(),
            ],
            custom_capsules: (0..7)
                .map(|i| StageRailCapsule {
                    id: if i == 1 {
                        "".into()
                    } else {
                        format!("cap-{i}-very-long-identifier-trimmed")
                    },
                    text: format!("C{i} 1234567890123456789"),
                    active: i % 2 == 0,
                    warn: i == 3,
                })
                .collect(),
            ..StageRailState::default()
        };
        let clean = raw.sanitized();
        assert_eq!(
            clean.end_controls_order,
            vec!["notif", "vol", "perf", "net", "bt", "batt"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        // `.take(4)` drops index 4..7 and `.filter_map` drops empty id at index 1 -> 3 items left.
        assert_eq!(clean.custom_capsules.len(), 3);
        assert!(clean.custom_capsules.iter().all(|c| c.id.len() <= 24));
        assert!(clean.custom_capsules.iter().all(|c| c.text.chars().count() <= 16));
    }
}
