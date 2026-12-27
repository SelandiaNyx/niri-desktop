//! Pure helpers and deletion safety guards for `"kdl-snapshots"`.

use std::path::Path;

use niridesk_design::{
    UiLocale as DesignLocale, contains_cjk, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigSnapshotMeta;

use crate::domains::sanitize::is_bidi_or_invisible_format;

pub(super) const INITIAL_SNAPSHOT_CAP: usize = 12;
pub(in crate::domains::configs_audit::backup_reset) const INITIAL_BACKUP_CAP: usize = 40;
pub(in crate::domains::configs_audit::backup_reset) const MAX_FETCH_BACKUPS: usize = 1000;
const MAX_SNAPSHOT_LABEL_CHARS: usize = 120;
pub(in crate::domains::configs_audit::backup_reset) const MAX_SNAPSHOT_ERROR_CHARS: usize = 240;

fn is_bidi_invisible_or_control(ch: char) -> bool {
    ch.is_control() || is_bidi_or_invisible_format(ch)
}

/// Re-exported canonical single-line sanitizer for untrusted snapshot labels and backend errors.
pub(in crate::domains::configs_audit::backup_reset) use crate::domains::sanitize::sanitize_single_line as sanitize_snapshot_display;

/// Sanitize a user-provided snapshot label: collapse Unicode whitespace runs (including CR/LF/TAB,
/// VT, FF, and NEL before control filtering, matching `niridesk_sys::text_sanitize::sanitize_single_line`),
/// strip the canonical 17 invisible/Bidi/BOM/ZWSP and remaining control characters, cap at 120 Unicode
/// chars (without ellipsis for stored labels), and supply a localized fallback when empty.
pub(super) fn sanitize_snapshot_label(raw: &str, loc: UiLocale) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut char_count = 0usize;
    for ch in raw.chars() {
        // Check whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL act as word separators.
        if ch.is_whitespace() {
            if !prev_ws {
                if char_count >= MAX_SNAPSHOT_LABEL_CHARS {
                    break;
                }
                out.push(' ');
                char_count += 1;
                prev_ws = true;
            }
            continue;
        }
        if is_bidi_invisible_or_control(ch) {
            continue;
        }
        if char_count >= MAX_SNAPSHOT_LABEL_CHARS {
            break;
        }
        out.push(ch);
        char_count += 1;
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if !out.is_empty() {
        out
    } else if loc.is_zh() {
        "手动创建快照".to_string()
    } else {
        "Manual Snapshot".to_string()
    }
}

/// Strip repeated trailing `/` and `/.` segments (and `\` / `\.` on non-Unix) so paths like
/// `<symlink>/.` or `<symlink>/` cannot bypass `symlink_metadata(...).is_symlink()`.
fn strip_trailing_slash_and_dot(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        let mut bytes = path.as_os_str().as_bytes();
        loop {
            if let Some(rest) = bytes.strip_suffix(b"/") {
                if rest.is_empty() {
                    break;
                }
                bytes = rest;
            } else if let Some(rest) = bytes.strip_suffix(b"/.") {
                if rest.is_empty() {
                    bytes = b"/";
                    break;
                }
                bytes = rest;
            } else {
                break;
            }
        }
        std::borrow::Cow::Borrowed(Path::new(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        let raw = path.to_string_lossy();
        let mut s = raw.as_ref();
        loop {
            if let Some(rest) = s.strip_suffix('/').or_else(|| s.strip_suffix('\\')) {
                if rest.is_empty() {
                    break;
                }
                s = rest;
            } else if let Some(rest) = s.strip_suffix("/.").or_else(|| s.strip_suffix("\\.")) {
                if rest.is_empty() {
                    s = "/";
                    break;
                }
                s = rest;
            } else {
                break;
            }
        }
        if s.len() == raw.len() {
            std::borrow::Cow::Borrowed(path)
        } else {
            std::borrow::Cow::Owned(std::path::PathBuf::from(s))
        }
    }
}

/// Strict local snapshot deletion guard (kept inside `configs_audit` until `niridesk-sys`
/// exposes `NiriSnapshotManager::delete_snapshot`). Rejects symlinks (including `<symlink>/.`
/// and symlinked `recovery-snapshots` roots), traversal, control chars, wrong parent directories,
/// and mismatched folder names before calling `remove_dir_all`.
pub(in crate::domains::configs_audit::backup_reset) fn validate_and_delete_snapshot_dir(
    state_root: &Path,
    snapshot_id: &str,
    snapshot_dir: &Path,
) -> Result<(), String> {
    // Reject exact `.`/`..` and path separators while permitting benign double-dot names
    // such as `"snap..01"`.
    if snapshot_id.is_empty()
        || snapshot_id.len() > 128
        || snapshot_id == "."
        || snapshot_id == ".."
        || snapshot_id.contains('/')
        || snapshot_id.contains('\\')
        || snapshot_id.contains('\0')
        || snapshot_id.chars().any(is_bidi_invisible_or_control)
    {
        return Err("invalid snapshot identifier".to_string());
    }
    // Strip trailing `/` and `/.` before `symlink_metadata` so POSIX does not dereference a
    // symlinked snapshot directory into its target (e.g. a sibling snapshot).
    let trimmed_dir = strip_trailing_slash_and_dot(snapshot_dir);
    let meta = std::fs::symlink_metadata(&trimmed_dir)
        .map_err(|e| format!("snapshot path inaccessible: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("refusing to delete symlink or non-directory snapshot".to_string());
    }
    let canon_state = std::fs::canonicalize(state_root)
        .map_err(|e| format!("state root unavailable: {e}"))?;
    // Verify `recovery-snapshots` itself is a real directory before canonicalizing it so a
    // symlinked root cannot redirect deletion outside `state_root` (or elsewhere).
    let snaps_root = canon_state.join("recovery-snapshots");
    let snaps_meta = std::fs::symlink_metadata(&snaps_root)
        .map_err(|e| format!("recovery-snapshots dir unavailable: {e}"))?;
    if snaps_meta.file_type().is_symlink() || !snaps_meta.is_dir() {
        return Err("refusing to delete through symlinked recovery-snapshots root".to_string());
    }
    let expected_parent = std::fs::canonicalize(&snaps_root)
        .map_err(|e| format!("recovery-snapshots dir unavailable: {e}"))?;
    let canon_dir = std::fs::canonicalize(&trimmed_dir)
        .map_err(|e| format!("snapshot dir canonicalization failed: {e}"))?;
    if canon_dir.parent() != Some(expected_parent.as_path())
        || canon_dir.file_name().and_then(|s| s.to_str()) != Some(snapshot_id)
    {
        return Err("snapshot directory escapes recovery-snapshots root".to_string());
    }
    std::fs::remove_dir_all(&canon_dir).map_err(|e| e.to_string())
}

pub(in crate::domains::configs_audit::backup_reset) fn format_reload_warning_suffix(
    reload_err: Option<&str>,
    loc: UiLocale,
) -> String {
    let Some(raw_err) = reload_err else {
        return String::new();
    };
    let err = sanitize_snapshot_display(raw_err, MAX_SNAPSHOT_ERROR_CHARS);
    match (err.is_empty(), loc) {
        (true, UiLocale::ZhCn) => "（但 Niri 重载失败）".to_string(),
        (true, UiLocale::EnUs) => " (but Niri reload failed)".to_string(),
        (false, UiLocale::ZhCn) => format!("（但 Niri 重载失败：{err}）"),
        (false, UiLocale::EnUs) => format!(" (but Niri reload failed: {err})"),
    }
}

pub(in crate::domains::configs_audit) fn localize_snapshot_title(
    snap: &ConfigSnapshotMeta,
    idx: usize,
    loc: UiLocale,
) -> String {
    let clean = sanitize_snapshot_display(&snap.label, MAX_SNAPSHOT_LABEL_CHARS);
    match loc {
        UiLocale::ZhCn => {
            if !clean.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, &clean).is_ok()
            {
                clean
            } else {
                format!("配置恢复快照 #{:02}", idx.saturating_add(1))
            }
        }
        UiLocale::EnUs => {
            if !clean.is_empty()
                && !contains_cjk(&clean)
                && validate_single_language_copy(DesignLocale::EnUs, &clean).is_ok()
            {
                clean
            } else {
                format!("Recovery Snapshot #{:02}", idx.saturating_add(1))
            }
        }
    }
}
