//! Pure view state math, RAII async scan guard, CLI numeric parsers, window title formatting,
//! and strict single-language UI copy inventory for `niridesk-capture` Pin-to-Screen stickers.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use niridesk_design::{UiLocale, tr};

use crate::cli::PinArgs;
use crate::error::CaptureError;

/// Explicit Wayland `app_id` / GLib `prgname` matching `niri/conf/windows.kdl` floating rules.
pub const CAPTURE_PRGNAME: &str = "niridesk-capture";

/// Set GLib `prgname` explicitly to [`CAPTURE_PRGNAME`] before `gtk4::init()` so Niri floating
/// window rules match reliably even when `niridesk-capture` is invoked via a symlink or wrapper.
pub fn ensure_capture_prgname() {
    if glib::prgname().as_deref() != Some(CAPTURE_PRGNAME) {
        glib::set_prgname(Some(CAPTURE_PRGNAME));
    }
}

/// Thread-safe RAII in-flight guard preventing overlapping async OCR/QR worker invocations.
#[derive(Debug, Clone, Default)]
pub struct ScanInFlightGuard {
    busy: Arc<AtomicBool>,
}

/// RAII token that clears [`ScanInFlightGuard`] automatically on drop (including early returns).
pub struct ScanInFlightPermit {
    busy: Arc<AtomicBool>,
}

impl ScanInFlightGuard {
    /// Create an idle guard (`is_busy() == false`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Return `true` when an async OCR/QR scan is currently running.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    /// Attempt to acquire the single active scan slot without blocking.
    pub fn try_acquire(&self) -> Option<ScanInFlightPermit> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(ScanInFlightPermit {
                busy: Arc::clone(&self.busy),
            })
        } else {
            None
        }
    }
}

impl Drop for ScanInFlightPermit {
    fn drop(&mut self) {
        self.busy.store(false, Ordering::Release);
    }
}

/// Minimum floating sticker opacity (`25%`).
pub const PIN_OPACITY_MIN: f64 = 0.25;
/// Maximum floating sticker opacity (`100%`).
pub const PIN_OPACITY_MAX: f64 = 1.00;
/// Opacity step per scroll wheel notch (`5%`).
pub const PIN_OPACITY_STEP: f64 = 0.05;

/// Minimum floating sticker scale factor (`0.25×`).
pub const PIN_SCALE_MIN: f64 = 0.25;
/// Maximum floating sticker scale factor (`4.00×`).
pub const PIN_SCALE_MAX: f64 = 4.00;
/// Scale step per zoom tick (`0.10×`).
pub const PIN_SCALE_STEP: f64 = 0.10;

/// Minimum logical window edge length in pixels so tiny stickers remain draggable.
pub(super) const PIN_MIN_WINDOW_PX: i32 = 96;
/// Maximum initial logical window edge length before clamping (prevents covering full 4K screen).
const PIN_MAX_WINDOW_PX: i32 = 3840;
/// Maximum character count retained for sanitized window title source names.
pub(super) const MAX_PIN_TITLE_NAME_CHARS: usize = 128;
/// Maximum character count retained for transient Pin status badge messages.
pub(super) const MAX_PIN_BADGE_CHARS: usize = 160;
/// Maximum byte length accepted for CLI `--opacity` / `--scale` numeric tokens.
const MAX_NUMERIC_TOKEN_BYTES: usize = 64;
/// Maximum character count echoed for invalid CLI numeric tokens in error messages.
const MAX_CLI_ERR_ECHO_CHARS: usize = 64;

/// Returns `true` for the canonical 17 invisible Unicode format/Bidi spoofing scalars.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip ANSI CSI escapes, canonical 17-char Unicode Bidi/format scalars, and control characters
/// from single-line Pin UI/error text, collapsing whitespace runs and capping length to `max_chars`.
pub(super) fn sanitize_pin_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut chars = raw.chars().peekable();
    let mut pending_space = false;
    let mut count = 0_usize;

    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for seq_ch in chars.by_ref() {
                    if ('@'..='~').contains(&seq_ch) {
                        break;
                    }
                }
            }
            continue;
        }
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if count.saturating_add(1) >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Pure, unit-testable state model for Pin-to-Screen opacity and zoom scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinViewState {
    pub opacity: f64,
    pub scale: f64,
}

impl Default for PinViewState {
    fn default() -> Self {
        Self {
            opacity: PIN_OPACITY_MAX,
            scale: 1.0,
        }
    }
}

impl PinViewState {
    /// Build a sanitized `PinViewState` from arbitrary opacity/scale inputs.
    pub fn new(opacity: f64, scale: f64) -> Self {
        Self {
            opacity: clamp_pin_opacity(opacity),
            scale: clamp_pin_scale(scale),
        }
    }

    /// Build initial view state from CLI `PinArgs` (permille integers -> clamped floats).
    pub fn from_args(args: &PinArgs) -> Self {
        let opacity = args
            .opacity_milli
            .map_or(PIN_OPACITY_MAX, |m| f64::from(m) / 1000.0);
        let scale = args.scale_milli.map_or(1.0, |m| f64::from(m) / 1000.0);
        Self::new(opacity, scale)
    }

    /// Adjust opacity by `delta_steps` notches (positive raises opacity toward `1.00`).
    /// Non-finite step counts are ignored so state is never reset unexpectedly.
    pub fn step_opacity(&mut self, delta_steps: f64) -> f64 {
        if !delta_steps.is_finite() {
            self.opacity = clamp_pin_opacity(self.opacity);
            return self.opacity;
        }
        self.opacity = clamp_pin_opacity(self.opacity + delta_steps * PIN_OPACITY_STEP);
        self.opacity
    }

    /// Adjust zoom scale by `delta_steps` ticks (positive zooms in toward `4.00×`).
    /// Non-finite step counts are ignored so state is never reset unexpectedly.
    pub fn step_scale(&mut self, delta_steps: f64) -> f64 {
        if !delta_steps.is_finite() {
            self.scale = clamp_pin_scale(self.scale);
            return self.scale;
        }
        self.scale = clamp_pin_scale(self.scale + delta_steps * PIN_SCALE_STEP);
        self.scale
    }

    /// Reset zoom scale to exact `1.0×`.
    pub fn reset_scale(&mut self) -> f64 {
        self.scale = 1.0;
        self.scale
    }

    /// Compute clamped GTK window dimensions `(width, height)` for a base image size.
    pub fn window_dimensions(&self, base_w: i32, base_h: i32) -> (i32, i32) {
        let scale = clamp_pin_scale(self.scale);
        let w = (f64::from(base_w.max(1)) * scale)
            .round()
            .clamp(f64::from(PIN_MIN_WINDOW_PX), f64::from(PIN_MAX_WINDOW_PX)) as i32;
        let h = (f64::from(base_h.max(1)) * scale)
            .round()
            .clamp(f64::from(PIN_MIN_WINDOW_PX), f64::from(PIN_MAX_WINDOW_PX)) as i32;
        (w, h)
    }

    /// Formatted tabular opacity readout (e.g. `"85%"`).
    pub fn opacity_label(&self) -> String {
        format!("{}%", (clamp_pin_opacity(self.opacity) * 100.0).round() as i32)
    }

    /// Formatted tabular scale readout (e.g. `"1.25×"` or `"1.0×"`).
    pub fn scale_label(&self) -> String {
        let pct = (clamp_pin_scale(self.scale) * 100.0).round() as i32;
        if pct % 10 == 0 {
            format!("{:.1}×", f64::from(pct) / 100.0)
        } else {
            format!("{:.2}×", f64::from(pct) / 100.0)
        }
    }
}

/// Clamp floating sticker opacity strictly to `[0.25, 1.00]`, mapping non-finite values to `1.00`.
pub fn clamp_pin_opacity(value: f64) -> f64 {
    if !value.is_finite() {
        return PIN_OPACITY_MAX;
    }
    value.clamp(PIN_OPACITY_MIN, PIN_OPACITY_MAX)
}

/// Clamp floating sticker zoom scale strictly to `[0.25, 4.00]`, mapping non-finite values to `1.00`.
pub fn clamp_pin_scale(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    value.clamp(PIN_SCALE_MIN, PIN_SCALE_MAX)
}

/// Parse a CLI opacity argument such as `"0.75"` or `"75%"` into clamped permille (`250..=1000`).
pub fn parse_opacity_milli(raw: &str) -> Result<u16, CaptureError> {
    let invalid = || {
        CaptureError::Cli(format!(
            "invalid --opacity value '{}'",
            sanitize_pin_text(raw, MAX_CLI_ERR_ECHO_CHARS)
        ))
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NUMERIC_TOKEN_BYTES {
        return Err(invalid());
    }
    let parsed = if let Some(pct) = trimmed.strip_suffix('%') {
        pct.trim().parse::<f64>().map(|v| v / 100.0).map_err(|_| invalid())?
    } else {
        trimmed.parse::<f64>().map_err(|_| invalid())?
    };
    if !parsed.is_finite() {
        return Err(invalid());
    }
    Ok((clamp_pin_opacity(parsed) * 1000.0).round() as u16)
}

/// Parse a CLI scale argument such as `"1.5"` or `"150%"` into clamped permille (`250..=4000`).
pub fn parse_scale_milli(raw: &str) -> Result<u16, CaptureError> {
    let invalid = || {
        CaptureError::Cli(format!(
            "invalid --scale value '{}'",
            sanitize_pin_text(raw, MAX_CLI_ERR_ECHO_CHARS)
        ))
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NUMERIC_TOKEN_BYTES {
        return Err(invalid());
    }
    let parsed = if let Some(pct) = trimmed.strip_suffix('%') {
        pct.trim().parse::<f64>().map(|v| v / 100.0).map_err(|_| invalid())?
    } else {
        trimmed.parse::<f64>().map_err(|_| invalid())?
    };
    if !parsed.is_finite() {
        return Err(invalid());
    }
    Ok((clamp_pin_scale(parsed) * 1000.0).round() as u16)
}

#[derive(Debug, Default, Clone)]
pub(super) struct PinSessionCounters {
    pub(super) saved_path: Option<PathBuf>,
    pub(super) copied_image: bool,
    pub(super) ocr_text: Option<String>,
    pub(super) ocr_language: Option<String>,
    pub(super) copied_ocr_text: bool,
    pub(super) qr_text: Option<String>,
    pub(super) qr_kind: Option<String>,
    pub(super) qr_summary: Option<String>,
    pub(super) copied_qr_text: bool,
}

pub(super) fn pin_window_title(locale: UiLocale, source_name: Option<&str>) -> String {
    let clean = source_name
        .map(|s| sanitize_pin_text(s, MAX_PIN_TITLE_NAME_CHARS))
        .filter(|s| !s.is_empty());
    match (locale, clean) {
        (UiLocale::ZhCn, Some(name)) => format!("NiriDesk 贴图 — {name}"),
        (UiLocale::ZhCn, None) => "NiriDesk 贴图".to_string(),
        (UiLocale::EnUs, Some(name)) => format!("NiriDesk Pin — {name}"),
        (UiLocale::EnUs, None) => "NiriDesk Pin".to_string(),
    }
}

/// Enumerate every user-facing Pin UI string for strict single-language copy validation.
pub fn collect_pin_ui_copy(locale: UiLocale) -> Vec<String> {
    vec![
        pin_window_title(locale, None),
        tr(locale, "已复制图片", "Image copied").to_string(),
        tr(locale, "剪贴板不可用", "Clipboard unavailable").to_string(),
        tr(locale, "无可用保存目录", "No save directory available").to_string(),
        tr(locale, "已保存图片", "Image saved").to_string(),
        tr(locale, "保存失败", "Save failed").to_string(),
        tr(locale, "识别中…", "Scanning...").to_string(),
        tr(locale, "扫码中…", "Scanning...").to_string(),
        tr(locale, "正在识别，请稍候…", "Scanning, please wait...").to_string(),
        tr(locale, "未识别到文字", "No text recognized").to_string(),
        tr(locale, "未检测到识字组件", "OCR tool not installed").to_string(),
        tr(locale, "文字识别失败", "OCR failed").to_string(),
        tr(locale, "重置缩放为原始大小", "Reset zoom to 1.0× (0)").to_string(),
        tr(locale, "复制", "Copy").to_string(),
        tr(locale, "复制图片 (Ctrl+C)", "Copy PNG (C)").to_string(),
        tr(locale, "保存", "Save").to_string(),
        tr(locale, "保存图片 (Ctrl+S)", "Save PNG (S)").to_string(),
        "OCR".to_string(),
        tr(locale, "离线文字识别 (Ctrl+O)", "Offline OCR (O)").to_string(),
        tr(locale, "扫码", "QR").to_string(),
        tr(locale, "扫描二维码并复制 (Ctrl+R)", "Scan QR & copy (R)").to_string(),
        tr(locale, "关闭贴图 (Esc)", "Close sticker (Q / Esc)").to_string(),
    ]
}
