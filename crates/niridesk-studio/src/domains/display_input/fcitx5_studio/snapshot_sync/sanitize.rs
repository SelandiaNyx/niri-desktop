//! Bidi/control-safe display text sanitization and pure label/error formatters for
//! `fcitx5_studio::snapshot_sync`.
//!
//! - **Owns**: Unicode Bidi/control sanitization and pure string formatting for hero status,
//!   session IM environment values, and toast error messages.
//! - **Does NOT own**: Raw IM/theme IDs passed to backend writers (callers preserve raw IDs).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, bounded output lengths.

use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including `'…'`) for hero profile/layout/IM tokens.
pub(super) const MAX_HERO_PART_CHARS: usize = 64;
/// Maximum displayed character count (including `'…'`) for IM display names and dropdown labels.
pub(super) const MAX_IM_LABEL_CHARS: usize = 96;
/// Maximum displayed character count (including `'…'`) for raw IM ID badges.
pub(super) const MAX_IM_ID_CHARS: usize = 64;
/// Maximum displayed character count (including `'…'`) for Fcitx5 theme dropdown labels.
pub(super) const MAX_THEME_LABEL_CHARS: usize = 64;
/// Maximum displayed character count (including `'…'`) for custom hotkey badges.
pub(super) const MAX_HOTKEY_DISPLAY_CHARS: usize = 64;
/// Maximum displayed character count (including `'…'`) for individual IM env var values.
pub(super) const MAX_ENV_PART_CHARS: usize = 96;
/// Maximum displayed character count (including `'…'`) for toast error strings.
pub(super) const MAX_ERROR_DISPLAY_CHARS: usize = 240;

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format characters
/// that can spoof visual order or inject hidden tokens inside GTK labels, dropdowns, or toasts.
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

/// Sanitize untrusted Fcitx5 profile fields, IM names, theme names, env vars, or backend errors
/// before rendering in single-line GTK labels, dropdowns, or toasts.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace into a single ASCII space
///   **before** stripping remaining C0/C1 control characters and Unicode Bidi format controls.
/// - Trims leading/trailing ASCII spaces.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_fcitx5_display_text(raw: &str, max_chars: usize) -> String {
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

fn sanitized_or_default(raw: Option<&str>, fallback: &str, max_chars: usize) -> String {
    raw.map(|s| sanitize_fcitx5_display_text(s, max_chars))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Format the hero status strip summary (`"{group} ({layout}) · {default_im}"`) with each
/// dynamic profile field sanitized and safely defaulted when absent or empty after sanitization.
pub(super) fn format_hero_group_summary(
    active_group: Option<&str>,
    default_layout: Option<&str>,
    default_im: Option<&str>,
) -> String {
    let grp = sanitized_or_default(active_group, "Default", MAX_HERO_PART_CHARS);
    let lay = sanitized_or_default(default_layout, "us", MAX_HERO_PART_CHARS);
    let def_im = sanitized_or_default(default_im, "-", MAX_HERO_PART_CHARS);
    format!("{grp} ({lay}) · {def_im}")
}

/// Format session IM environment diagnostics with each variable value sanitized, falling back
/// to `"Wayland text-input-v3"` when none are present.
pub(super) fn format_session_env_summary(
    xmodifiers: Option<&str>,
    gtk_im_module: Option<&str>,
    qt_im_module: Option<&str>,
) -> String {
    let mut env_parts = Vec::new();
    for (name, raw) in [
        ("XMODIFIERS", xmodifiers),
        ("GTK_IM_MODULE", gtk_im_module),
        ("QT_IM_MODULE", qt_im_module),
    ] {
        if let Some(val) = raw {
            let clean = sanitize_fcitx5_display_text(val, MAX_ENV_PART_CHARS);
            env_parts.push(format!("{name}={clean}"));
        }
    }
    if env_parts.is_empty() {
        "Wayland text-input-v3".to_string()
    } else {
        env_parts.join(" · ")
    }
}

/// Format a sanitized single-language toast error message for active IM list mutations.
pub(super) fn format_im_update_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_fcitx5_display_text(err, MAX_ERROR_DISPLAY_CHARS);
    match loc {
        UiLocale::ZhCn => format!("更新输入法列表失败：{safe}"),
        UiLocale::EnUs => format!("Failed updating input methods: {safe}"),
    }
}
