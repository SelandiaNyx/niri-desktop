//! Pure helpers and deletion safety guards for `"kdl-snapshots"`.

use std::path::Path;

use niridesk_design::{
    UiLocale as DesignLocale, contains_cjk, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigSnapshotMeta;

pub(super) const INITIAL_SNAPSHOT_CAP: usize = 12;
pub(in crate::domains::configs_audit::backup_reset) const INITIAL_BACKUP_CAP: usize = 40;
pub(in crate::domains::configs_audit::backup_reset) const MAX_FETCH_BACKUPS: usize = 1000;
const MAX_SNAPSHOT_LABEL_CHARS: usize = 120;

fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// Sanitize a user-provided snapshot label: collapse whitespace runs, strip Unicode Bidi and
/// control characters, cap at 120 Unicode chars, and supply a localized fallback when empty.
pub(super) fn sanitize_snapshot_label(raw: &str, loc: UiLocale) -> String {
    let mut out = String::new();
    let mut prev_ws = false;
    let mut char_count = 0usize;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_ws {
                if char_count >= MAX_SNAPSHOT_LABEL_CHARS {
                    break;
                }
                out.push(' ');
                char_count += 1;
                prev_ws = true;
            }
            continue;
        }
        if is_bidi_or_control(ch) {
            continue;
        }
        if char_count >= MAX_SNAPSHOT_LABEL_CHARS {
            break;
        }
        out.push(ch);
        char_count += 1;
        prev_ws = false;
    }
    let trimmed = out.trim();
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else if loc.is_zh() {
        "手动创建快照".to_string()
    } else {
        "Manual Snapshot".to_string()
    }
}

/// Strict local snapshot deletion guard (kept inside `configs_audit` until `niridesk-sys`
/// exposes `NiriSnapshotManager::delete_snapshot`). Rejects symlinks, traversal, control chars,
/// wrong parent directories, and mismatched folder names before calling `remove_dir_all`.
pub(in crate::domains::configs_audit::backup_reset) fn validate_and_delete_snapshot_dir(
    state_root: &Path,
    snapshot_id: &str,
    snapshot_dir: &Path,
) -> Result<(), String> {
    if snapshot_id.is_empty()
        || snapshot_id.len() > 128
        || snapshot_id == "."
        || snapshot_id == ".."
        || snapshot_id.contains('/')
        || snapshot_id.contains('\\')
        || snapshot_id.contains('\0')
        || snapshot_id.contains("..")
        || snapshot_id.chars().any(char::is_control)
    {
        return Err("invalid snapshot identifier".to_string());
    }
    let meta = std::fs::symlink_metadata(snapshot_dir)
        .map_err(|e| format!("snapshot path inaccessible: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("refusing to delete symlink or non-directory snapshot".to_string());
    }
    let canon_state = std::fs::canonicalize(state_root)
        .map_err(|e| format!("state root unavailable: {e}"))?;
    let expected_parent = std::fs::canonicalize(canon_state.join("recovery-snapshots"))
        .map_err(|e| format!("recovery-snapshots dir unavailable: {e}"))?;
    let canon_dir = std::fs::canonicalize(snapshot_dir)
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
    match (reload_err, loc) {
        (Some(err), UiLocale::ZhCn) => format!("（但 Niri 重载失败：{err}）"),
        (Some(err), UiLocale::EnUs) => format!(" (but Niri reload failed: {err})"),
        (None, _) => String::new(),
    }
}

pub(in crate::domains::configs_audit) fn localize_snapshot_title(
    snap: &ConfigSnapshotMeta,
    idx: usize,
    loc: UiLocale,
) -> String {
    let clean = snap.label.trim();
    match loc {
        UiLocale::ZhCn => {
            if !clean.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("配置恢复快照 #{:02}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !clean.is_empty()
                && !contains_cjk(clean)
                && validate_single_language_copy(DesignLocale::EnUs, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("Recovery Snapshot #{:02}", idx + 1)
            }
        }
    }
}
