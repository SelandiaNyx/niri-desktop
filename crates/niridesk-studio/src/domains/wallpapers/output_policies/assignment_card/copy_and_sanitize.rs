//! Pure copy formatters, display sanitization, backend input validation, and finite float
//! clamping helpers for `"wallpapers-output-assign"`.
//!
//! - **What this file owns**:
//!   - [`sanitize_assignment_display_text`]: re-exports canonical `sanitize_single_line`, which
//!     collapses all Unicode whitespace (incl. `\r`/`\n`/`\t`/VT/FF/NEL) before stripping controls
//!     and the 17 Unicode Bidi/invisible format characters, and trims spaces before `'…'`.
//!   - [`is_safe_output_name`] and [`is_safe_wallpaper_path`]: rejects empty, whitespace
//!     (for output names), control, or Bidi-containing strings before forwarding to `wallpaperd`.
//!   - [`clamp_finite_f64`]: defense-in-depth clamping rejecting `NaN` and infinities.
//!   - Single-language toast error formatters for save, sync, and shuffle failures.
//! - **Explicitly does NOT own**: GTK widget assembly, async persistence, or Niri queries.
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths, bounded outputs.

use niridesk_ipc::UiLocale;

use crate::domains::sanitize::is_bidi_or_invisible_format;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_assignment_display_text;

/// Maximum displayed character count (including trailing `'…'`) for error toast strings.
pub(super) const ASSIGNMENT_ERROR_MAX_CHARS: usize = 240;
/// Maximum displayed character count (including trailing `'…'`) for log diagnostic tokens.
pub(super) const ASSIGNMENT_LOG_TOKEN_MAX_CHARS: usize = 96;

/// Validates a Wayland connector name before sending it to `niridesk-wallpaperd`.
///
/// Rejects empty strings, any whitespace (leading, trailing, or internal, incl. Unicode spaces,
/// VT/FF/NEL), control characters (incl. `\0`, `\r`, `\n`), and Unicode Bidi format controls while
/// permitting normal names such as `DP-1`, `HDMI-A-1`, `eDP-1`, `winit-1`, or `headless-0`.
pub(super) fn is_safe_output_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_bidi_or_invisible_format(c))
}

/// Validates a wallpaper filesystem path before sending it to `niridesk-wallpaperd`.
///
/// Spaces and Unicode filenames remain allowed; only empty strings, control characters (incl.
/// `\0`, `\r`, `\n`), and Unicode Bidi format controls are rejected.
pub(super) fn is_safe_wallpaper_path(path: &str) -> bool {
    !path.is_empty()
        && !path
            .chars()
            .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

/// Defense-in-depth clamp rejecting `NaN`/infinities and normalizing inverted bounds before
/// serializing IPC floats.
pub(super) fn clamp_finite_f64(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    let (lo, hi) = if min.is_finite() && max.is_finite() {
        if min <= max { (min, max) } else { (max, min) }
    } else {
        return fallback;
    };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        fallback
    }
}

pub(super) fn format_save_output_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_assignment_display_text(err, ASSIGNMENT_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("保存显示器壁纸配置失败：{safe}"),
        UiLocale::EnUs => format!("Failed saving display wallpaper state: {safe}"),
    }
}

pub(super) fn format_sync_displays_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_assignment_display_text(err, ASSIGNMENT_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("同步多屏壁纸失败：{safe}"),
        UiLocale::EnUs => format!("Failed syncing displays: {safe}"),
    }
}

pub(super) fn format_shuffle_displays_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_assignment_display_text(err, ASSIGNMENT_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("多屏随机分配失败：{safe}"),
        UiLocale::EnUs => format!("Failed shuffling displays: {safe}"),
    }
}
