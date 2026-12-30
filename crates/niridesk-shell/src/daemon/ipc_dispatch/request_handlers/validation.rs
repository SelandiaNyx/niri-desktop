//! Pure boundary checks for workspace, cast and wallpaper calls. No I/O,
//! command execution or interpretation of a user-supplied path occurs here.
use super::{MAX_IPC_LABEL_CHARS, MAX_WALLPAPER_PATH_BYTES};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use std::path::{Component, Path};

pub(in crate::daemon::ipc_dispatch) fn validate_workspace_name(
    raw: &str,
) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("workspace name must be non-empty");
    }
    if trimmed.chars().count() > MAX_IPC_LABEL_CHARS {
        return Err("workspace name exceeds 64 characters");
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err("workspace name must contain no control or bidi formatting characters");
    }
    Ok(trimmed.to_string())
}

pub(in crate::daemon::ipc_dispatch) fn validate_cast_output_name(
    output: Option<String>,
) -> Result<Option<String>, &'static str> {
    let Some(raw) = output else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("cast output name must be non-empty");
    }
    if trimmed.chars().count() > MAX_IPC_LABEL_CHARS {
        return Err("cast output name exceeds 64 characters");
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err("cast output name must contain no control or bidi formatting characters");
    }
    Ok(Some(trimmed.to_string()))
}

pub(in crate::daemon::ipc_dispatch) fn validate_wallpaper_ipc_path(
    raw: &str,
) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("wallpaper path must be non-empty");
    }
    if trimmed.len() > MAX_WALLPAPER_PATH_BYTES {
        return Err("wallpaper path exceeds 4096 bytes");
    }
    if trimmed
        .chars()
        .any(|c| c == '\0' || c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err("wallpaper path must contain no control, NUL, or bidi formatting characters");
    }
    if Path::new(trimmed)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("wallpaper path must not contain parent directory (..) segments");
    }
    if trimmed.contains('\\') {
        return Err("wallpaper path must not contain backslashes");
    }
    if !Path::new(trimmed).is_absolute() {
        return Err("wallpaper path must be absolute");
    }
    Ok(trimmed.to_string())
}

/// Collapse all ASCII/Unicode whitespace to single ASCII spaces before stripping controls and
/// Unicode Bidi characters, trim edges, and cap length with `'…'` appended when truncated.
pub(in crate::daemon::ipc_dispatch) fn sanitize_error_snippet(
    raw: &str,
    max_chars: usize,
) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        // Check whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL and U+2028/U+2029 separate
        // tokens instead of fusing words or leaking line/paragraph separators into error echoes.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push('…');
    }
    out
}
