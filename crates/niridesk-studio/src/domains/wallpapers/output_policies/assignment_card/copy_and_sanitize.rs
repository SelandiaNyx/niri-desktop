//! Pure copy formatters, display sanitization, backend input validation, and finite float
//! clamping helpers for `"wallpapers-output-assign"`.
//!
//! - **What this file owns**:
//!   - [`sanitize_assignment_display_text`]: strips Unicode Bidi controls and C0/C1 controls,
//!     collapses `\r`/`\n`/`\t` and whitespace runs, and trims trailing spaces before `'…'`.
//!   - [`is_safe_output_name`] and [`is_safe_wallpaper_path`]: rejects empty, whitespace-padded
//!     (for output names), control, or Bidi-containing strings before forwarding to `wallpaperd`.
//!   - [`clamp_finite_f64`]: defense-in-depth clamping rejecting `NaN` and infinities.
//!   - Single-language toast error formatters for save, sync, and shuffle failures.
//! - **Explicitly does NOT own**: GTK widget assembly, async persistence, or Niri queries.
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths, bounded outputs.

use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for error toast strings.
pub(super) const ASSIGNMENT_ERROR_MAX_CHARS: usize = 240;
/// Maximum displayed character count (including trailing `'…'`) for log diagnostic tokens.
pub(super) const ASSIGNMENT_LOG_TOKEN_MAX_CHARS: usize = 96;

/// Returns `true` for the canonical 17 Unicode Bidi, zero-width, and BOM format characters
/// that can spoof visual order or hide characters inside GTK labels, tooltips, toasts, or logs.
pub(super) const fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize untrusted backend errors or connector tokens before placing them in single-line GTK
/// toasts or structured log fields.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** filtering `is_control()`, preventing glued tokens across line breaks.
/// - Strips the canonical 17 Unicode Bidi/zero-width/BOM format chars (`U+061C`,
///   `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and remaining
///   C0/C1 control characters (including `\0`).
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_assignment_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is suppressed without a separate trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }

    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }

    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = cleaned.chars().take(keep).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

/// Validates a Wayland connector name before sending it to `niridesk-wallpaperd`.
///
/// Rejects empty strings, leading/trailing whitespace, control characters (incl. `\0`, `\r`,
/// `\n`), and Unicode Bidi format controls while permitting normal names such as `DP-1`,
/// `HDMI-A-1`, `eDP-1`, or `HEADLESS-1`.
pub(super) fn is_safe_output_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
}

/// Validates a wallpaper filesystem path before sending it to `niridesk-wallpaperd`.
///
/// Spaces and Unicode filenames remain allowed; only empty strings, control characters (incl.
/// `\0`, `\r`, `\n`), and Unicode Bidi format controls are rejected.
pub(super) fn is_safe_wallpaper_path(path: &str) -> bool {
    !path.is_empty()
        && !path
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
}

/// Defense-in-depth clamp rejecting `NaN` and infinities before serializing IPC floats.
pub(super) fn clamp_finite_f64(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value.clamp(min, max)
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
