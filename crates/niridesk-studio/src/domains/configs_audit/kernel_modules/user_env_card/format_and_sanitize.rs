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
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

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

/// Re-exported canonical single-line sanitizer for untrusted paths, env entries, and backend
/// errors rendered in single-line GTK widgets.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_user_env_display;

/// Heuristic detector for environment variable names likely holding credentials or tokens.
///
/// Strips the canonical 17 Unicode Bidi/invisible format characters and C0/DEL/C1 control chars
/// before trimming and matching so visually spoofed names (e.g. `"\u{202E}TOKEN"`, `"TOKEN\u{200B}"`,
/// or `"TO\x07KEN"`) cannot bypass masking.
/// Intentionally avoids broad substrings like `KEY` or `PWD` so ordinary desktop variables
/// (`KEYMAP`, `HOTKEY`, `PWD`, `SSH_AUTH_SOCK`, `GTK_THEME`) remain readable in clear text.
pub(super) fn is_sensitive_env_key(key: &str) -> bool {
    let stripped: String = key
        .chars()
        .filter(|&ch| !is_bidi_or_invisible_format(ch) && !ch.is_control())
        .collect();
    let upper = stripped.trim().to_ascii_uppercase();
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
    let detail = if safe.is_empty() {
        tr(loc, "未知错误", "unknown error")
    } else {
        safe.as_str()
    };
    match (loc, is_save) {
        (UiLocale::ZhCn, true) => format!("保存环境变量失败：{detail}"),
        (UiLocale::EnUs, true) => format!("Failed saving environment drop-in: {detail}"),
        (UiLocale::ZhCn, false) => format!("读取会话环境变量失败：{detail}"),
        (UiLocale::EnUs, false) => format!("Failed loading environment drop-in: {detail}"),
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
