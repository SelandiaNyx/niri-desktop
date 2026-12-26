//! Bidi/control-safe display text sanitization and pure label/error formatters for
//! `fcitx5_studio::snapshot_sync`.
//!
//! - **Owns**: Pure string formatting for hero status, session IM environment values, and toast
//!   error messages, delegating single-line Bidi/control sanitization to
//!   [`crate::domains::sanitize::sanitize_single_line`].
//! - **Does NOT own**: Raw IM/theme IDs passed to backend writers (callers preserve raw IDs).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, bounded output lengths.

use niridesk_ipc::UiLocale;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_fcitx5_display_text;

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

/// Format session IM environment diagnostics with each variable value sanitized, omitting
/// values that are absent or empty after sanitization and falling back to
/// `"Wayland text-input-v3"` when none remain.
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
            if !clean.is_empty() {
                env_parts.push(format!("{name}={clean}"));
            }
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
