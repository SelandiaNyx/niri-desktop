//! Pure-Rust NDJSON Unix-domain socket IPC protocol contract for `selandia-stage`.
//!
//! # Responsibilities
//! - Defines the shared wire types ([`StageRole`], [`StageWallpaperFitMode`],
//!   [`StageDisplayPrefs`], [`StageRequest`], [`StageResponse`], [`StageEvent`]) exchanged over
//!   newline-delimited JSON (`NDJSON`) between `selandia-stage` and clients such as `selandia-shell`
//!   or `selandia-ctl`.
//! - Resolves private per-user runtime socket paths via [`resolve_default_stage_socket_path`]
//!   without ever falling back to world-writable `/tmp`.
//! - Provides strict input sanitization ([`StageDisplayPrefs::sanitized`]) so NaN, infinite, or
//!   out-of-range numeric preferences and malformed hex colors cannot poison shaders.
//!
//! # Non-Responsibilities
//! - Does NOT depend on `tokio`, spawn threads, bind sockets, or decode images (so
//!   `selandia-stage` can consume this module with zero async runtime threads).
//! - Does NOT define `selandia-shell`'s binary RPC framing (`framing.rs` / `protocol.rs`).
//!
//! # Safety & Invariants
//! - All socket path resolution strictly checks `$XDG_RUNTIME_DIR`, then verified owner-only
//!   `0700` `/run/user/<uid>`, then `$XDG_STATE_HOME/selandia-stage/`, then
//!   `$HOME/.local/state/selandia-stage/` (or `getpwuid_r`). Never `/tmp`.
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
pub const DEFAULT_STAGE_SOCKET_FILENAME: &str = "selandia-stage.sock";

/// Hard safety cap for a single NDJSON IPC message line (64 KiB).
pub const MAX_STAGE_IPC_LINE_BYTES: usize = 64 * 1024;

/// Default backdrop hex color used when letterboxing or invalid hex colors are supplied.
pub const DEFAULT_STAGE_BG_COLOR: &str = "#0c1117";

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
            .join("selandia-stage")
            .join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    if let Some(home) = home_dir.filter(|d| !d.as_os_str().is_empty()) {
        return Ok(home
            .join(".local/state/selandia-stage")
            .join(DEFAULT_STAGE_SOCKET_FILENAME));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "cannot resolve private selandia-stage IPC socket directory (XDG_RUNTIME_DIR, /run/user/<uid>, XDG_STATE_HOME, and HOME are all unavailable)",
    ))
}

/// Strictly resolve a private per-user IPC socket path without ever falling back to `/tmp`.
///
/// Priority matches `selandia-wallpaperd`:
/// `$XDG_RUNTIME_DIR` -> verified owner-only `0700` `/run/user/<uid>` ->
/// `$XDG_STATE_HOME/selandia-stage/` -> `$HOME/.local/state/selandia-stage/` (or `getpwuid_r`).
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
/// `/run/user/<uid>/selandia-stage.sock` (never shared `/tmp`).
pub fn default_stage_socket_path() -> PathBuf {
    resolve_default_stage_socket_path().unwrap_or_else(|_| {
        PathBuf::from(format!(
            "/run/user/{}/{DEFAULT_STAGE_SOCKET_FILENAME}",
            current_uid()
        ))
    })
}

/// Runtime surface role owned by a `selandia-stage` daemon process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageRole {
    /// Owns ONLY the `Layer::Background` (`selandia-wallpaper`) surface (zero rail surface).
    Wallpaper,
    /// Owns BOTH `selandia-wallpaper` and the single tight-edge `selandia-rail` surface.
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

/// Aspect-ratio scaling strategy for static wallpapers rendered by `selandia-stage`.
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

/// NDJSON request message sent from clients to `selandia-stage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StageRequest {
    Ping,
    LoadWallpaper {
        path: String,
        #[serde(default)]
        display: StageDisplayPrefs,
    },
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
    },
    SetWindowAdjacent {
        adjacent: bool,
    },
    SetRailEdge {
        edge: String,
    },
    Subscribe,
    Shutdown,
}

/// NDJSON synchronous response emitted by `selandia-stage` for each [`StageRequest`].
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
            },
            StageRequest::SetWindowAdjacent { adjacent: true },
            StageRequest::SetRailEdge {
                edge: "right".to_string(),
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
        ];
        for ev in events {
            let line = serde_json::to_string(&ev).expect("serialize StageEvent");
            let parsed: StageEvent = serde_json::from_str(&line).expect("parse StageEvent");
            assert_eq!(parsed, ev);
        }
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
        let base = std::env::temp_dir().join(format!("selandia-stage-sockres-{}-{stamp}", std::process::id()));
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
        assert_eq!(p1, PathBuf::from("/run/user/custom/selandia-stage.sock"));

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
        assert_eq!(p3, PathBuf::from("/state/selandia-stage/selandia-stage.sock"));

        // 4. Falls back to $HOME/.local/state/selandia-stage/.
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
            PathBuf::from("/home/u/.local/state/selandia-stage/selandia-stage.sock")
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
}
