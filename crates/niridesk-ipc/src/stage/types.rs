//! Core wire constants, base64 RGBA8 codecs, private socket resolution, and wallpaper prefs
//! for `niridesk-stage`.
//!
//! # Safety & Invariants
//! - All socket path resolution strictly rejects `/tmp` and verifies owner-only `0700` mode
//!   on `/run/user/<uid>`.
//! - Single NDJSON line cap is [`MAX_STAGE_IPC_LINE_BYTES`] (`64 KiB`).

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

pub(super) fn default_align_center() -> f64 {
    0.5
}

pub(super) fn default_zoom_one() -> f64 {
    1.0
}

pub(super) fn default_bg_color() -> String {
    DEFAULT_STAGE_BG_COLOR.to_string()
}

pub(super) fn default_true() -> bool {
    true
}

/// Returns `true` for invisible Unicode format/Bidi controls (`U+061C`, `U+200B..=U+200F`,
/// `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) that spoof text or IDs.
const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize an untrusted IPC label into a single-line, Bidi-safe string capped at `max_chars`.
///
/// Ordering matters: `\r`, `\n`, `\t`, `\u{0085}`, and non-control Unicode whitespace are
/// collapsed into a single ASCII `' '` **before** `char::is_control()` drops remaining C0/C1
/// controls (otherwise newlines/tabs would vanish and glue adjacent tokens together).
/// Bidi format controls are stripped, leading/trailing spaces are trimmed, and allocation is
/// strictly bounded inside the loop to at most `max_chars` characters (hard-capped without
/// appending `'…'` so identifier fields like `item_id`, `app_id`, and `cap.id` stay valid).
pub(super) fn sanitize_label(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is suppressed without a separate trim_start pass.
    let mut prev_space = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        // Check whitespace BEFORE `is_control()` because `\r`, `\n`, `\t`, and `\u{0085}` match both.
        if matches!(ch, '\r' | '\n' | '\t' | '\u{0085}')
            || (!ch.is_control() && ch.is_whitespace())
        {
            if !prev_space && count < max_chars {
                out.push(' ');
                count += 1;
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_space = false;
    }

    while out.ends_with(' ') {
        out.pop();
    }
    out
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

pub(super) fn current_uid() -> u32 {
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

pub(super) fn resolve_stage_socket_path_from(
    xdg_runtime_dir: Option<PathBuf>,
    run_user_dir: &Path,
    xdg_state_home: Option<PathBuf>,
    home_dir: Option<PathBuf>,
    uid: u32,
) -> io::Result<PathBuf> {
    if let Some(dir) = xdg_runtime_dir.filter(|d| crate::is_safe_socket_dir(d)) {
        return Ok(dir.join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    if is_verified_private_dir(run_user_dir, uid) {
        return Ok(run_user_dir.join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    if let Some(state) = xdg_state_home.filter(|d| crate::is_safe_socket_dir(d)) {
        return Ok(state
            .join("niridesk-stage")
            .join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    if let Some(home) = home_dir.filter(|d| crate::is_safe_socket_dir(d)) {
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
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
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
