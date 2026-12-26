//! Pure single-language copy formatters, Bidi/control-char display sanitization, and
//! secret-looking env-var value masking for `"configs-user-env"`.
//!
//! - **Owns**: count badge formatting, preset tooltip allowlist wording, sanitized I/O error
//!   strings, [`sanitize_user_env_display`], [`is_sensitive_env_key`], and
//!   [`format_env_value_display`].
//! - **Does NOT own**: GTK widget construction (`widgets.rs`), async persistence (`render.rs`),
//!   or drop-in file I/O (`niridesk-sys`).
//! - **Safety**: Pure and side-effect-free; collapses `\r`/`\n`/`\t` and whitespace BEFORE
//!   dropping remaining control chars, strips Unicode Bidi overrides/isolates/marks, and trims
//!   trailing whitespace before `'…'`. Raw keys/values are never mutated for editing or saving.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::UserEnvPreset;

/// Maximum displayed character count (including trailing `'…'`) for drop-in paths.
pub(super) const USER_ENV_PATH_MAX_CHARS: usize = 256;
/// Maximum displayed character count (including trailing `'…'`) for env var keys.
pub(super) const USER_ENV_KEY_MAX_CHARS: usize = 128;
/// Maximum displayed character count (including trailing `'…'`) for env var row labels/tooltips.
pub(super) const USER_ENV_VALUE_MAX_CHARS: usize = 256;
/// Maximum displayed character count (including trailing `'…'`) for backend error messages.
pub(super) const USER_ENV_ERROR_MAX_CHARS: usize = 240;

/// Fixed-length mask rendered for secret-looking environment variable values so neither the
/// secret content nor its length is exposed in row labels or hover tooltips.
pub(super) const SENSITIVE_VALUE_MASK: &str = "••••••••";

/// Returns `true` for Unicode Bidi overrides, isolates, directional marks, and invisible format
/// chars that can spoof visual ordering inside GTK labels, tooltips, dialogs, or toast
/// notifications.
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

/// Sanitize untrusted paths, externally edited env entries, or backend errors for single-line
/// GTK display.
///
/// Order matters: `\r`, `\n`, `\t`, and non-control whitespace are collapsed into a single
/// ASCII space **before** `c.is_control()` drops remaining C0/C1 controls so adjacent tokens
/// never glue together. Unicode Bidi controls are stripped unconditionally. Truncation caps at
/// `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing space before `'…'`.
pub(super) fn sanitize_user_env_display(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is skipped without a separate trim_start pass.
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

/// Heuristic detector for environment variable names likely holding credentials or tokens.
///
/// Intentionally avoids broad substrings like `KEY` or `PWD` so ordinary desktop variables
/// (`KEYMAP`, `HOTKEY`, `PWD`, `SSH_AUTH_SOCK`, `GTK_THEME`) remain readable in clear text.
pub(super) fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }

    const SECRET_SEGMENTS: &[&str] = &[
        "TOKEN",
        "TOKENS",
        "SECRET",
        "SECRETS",
        "PASSWORD",
        "PASSWD",
        "PASSPHRASE",
        "APIKEY",
        "CREDENTIAL",
        "CREDENTIALS",
        "BEARER",
    ];
    if upper.split('_').any(|seg| SECRET_SEGMENTS.contains(&seg)) {
        return true;
    }

    const SECRET_COMPOUNDS: &[&str] = &[
        "API_KEY",
        "ACCESS_KEY",
        "SECRET_KEY",
        "PRIVATE_KEY",
        "SESSION_KEY",
        "AUTH_KEY",
        "SIGNING_KEY",
        "ENCRYPTION_KEY",
        "CLIENT_SECRET",
        "PASSWORD",
        "PASSWD",
        "PASSPHRASE",
    ];
    SECRET_COMPOUNDS.iter().any(|pat| upper.contains(pat))
}

/// Format an environment variable value for read-only display in row labels and tooltips.
///
/// Sensitive keys return [`SENSITIVE_VALUE_MASK`]; all other values pass through
/// [`sanitize_user_env_display`]. Callers must still pass the raw `item.value` to edit inputs
/// and backend persistence.
pub(super) fn format_env_value_display(key: &str, raw_value: &str, max_chars: usize) -> String {
    if is_sensitive_env_key(key) {
        SENSITIVE_VALUE_MASK.to_string()
    } else {
        sanitize_user_env_display(raw_value, max_chars)
    }
}

pub(in crate::domains::configs_audit) fn format_user_env_count_badge(
    count: usize,
    loc: UiLocale,
) -> String {
    if loc.is_zh() {
        format!("{count} 项变量")
    } else {
        format!("{count} Vars")
    }
}

pub(super) fn default_user_env_status_copy(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "修改仅作用于 61-niridesk-user-env.conf，新启动应用与下次登录会话生效。",
        "Changes write solely to $XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf for new launches and logins.",
    )
}

pub(super) fn format_user_env_io_error(loc: UiLocale, is_save: bool, raw_err: &str) -> String {
    let safe = sanitize_user_env_display(raw_err, USER_ENV_ERROR_MAX_CHARS);
    match (loc, is_save) {
        (UiLocale::ZhCn, true) => format!("保存环境变量失败：{safe}"),
        (UiLocale::EnUs, true) => format!("Failed saving environment drop-in: {safe}"),
        (UiLocale::ZhCn, false) => format!("读取会话环境变量失败：{safe}"),
        (UiLocale::EnUs, false) => format!("Failed loading environment drop-in: {safe}"),
    }
}

/// Return the localized tooltip for a curated preset button.
///
/// Keep `ZhCn` wording strictly within `niridesk-design`'s Latin allowlist because
/// `niridesk-sys`'s `desc_zh` names brands (Electron/SDL/Firefox/Mozilla) outside it.
pub(super) fn user_env_preset_tooltip(preset: &UserEnvPreset, loc: UiLocale) -> &'static str {
    if loc.is_zh() {
        match preset.key {
            "EDITOR" => "终端与工具默认文本编辑器",
            "PROTON_ENABLE_WAYLAND" => "启用 Proton 原生 Wayland 驱动",
            "ELECTRON_OZONE_PLATFORM_HINT" => "桌面跨平台应用优先使用原生 Wayland",
            "SDL_VIDEODRIVER" => "游戏多媒体框架优先使用 Wayland 视频后端",
            "MOZ_ENABLE_WAYLAND" => "主流浏览器原生启用 Wayland 渲染",
            "QT_QPA_PLATFORM" => "Qt 应用优先 Wayland 并保留兼容回退",
            _ => preset.desc_zh,
        }
    } else {
        preset.desc_en
    }
}
