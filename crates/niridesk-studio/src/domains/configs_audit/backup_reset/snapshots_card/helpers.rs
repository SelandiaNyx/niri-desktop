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
pub(in crate::domains::configs_audit::backup_reset) const MAX_SNAPSHOT_ERROR_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode invisible/Bidi/BOM/ZWSP format characters
/// (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
const fn is_bidi_or_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn is_bidi_invisible_or_control(ch: char) -> bool {
    ch.is_control() || is_bidi_or_invisible(ch)
}

/// Sanitize untrusted single-line snapshot labels or backend errors for GTK labels, tooltips,
/// accessible names, dialogs, and toasts.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace into single ASCII spaces.
/// - Strips the canonical 17 invisible/Bidi/BOM/ZWSP characters and C0/C1/DEL control characters.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing space
///   immediately before `'…'`.
pub(in crate::domains::configs_audit::backup_reset) fn sanitize_snapshot_display(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_ws = true;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !prev_ws {
                cleaned.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if is_bidi_invisible_or_control(ch) {
            continue;
        }
        cleaned.push(ch);
        prev_ws = false;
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

/// Sanitize a user-provided snapshot label: collapse whitespace runs, strip the canonical 17
/// invisible/Bidi/BOM/ZWSP and control characters, cap at 120 Unicode chars (without ellipsis for
/// stored labels), and supply a localized fallback when empty.
pub(super) fn sanitize_snapshot_label(raw: &str, loc: UiLocale) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut char_count = 0usize;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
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
        || snapshot_id.chars().any(is_bidi_invisible_or_control)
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
                format!("配置恢复快照 #{:02}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !clean.is_empty()
                && !contains_cjk(&clean)
                && validate_single_language_copy(DesignLocale::EnUs, &clean).is_ok()
            {
                clean
            } else {
                format!("Recovery Snapshot #{:02}", idx + 1)
            }
        }
    }
}
