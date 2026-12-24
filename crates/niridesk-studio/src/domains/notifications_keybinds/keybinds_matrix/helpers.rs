//! Pure helpers for keybind chord normalization, built-in conflict detection, deduplicated
//! custom-entry upsert/deletion, and badge formatting.
//!
//! - **What this file owns**: Stateless string/slice logic for `keybinds_matrix` with zero GTK
//!   widget dependencies.
//! - **Explicitly does NOT touch**: Filesystem I/O, Niri IPC, or UI widget state.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomKeybindEntry, NiriKeybind, validate_custom_keybind_chord};

use crate::i18n_helpers::{localize_keybind_title, localize_keychord_badge};

pub(super) const INITIAL_KEYBIND_CAP: usize = 240;

/// Normalize a keybind chord (`Shift+Mod+T` == `mod+shift+t`) for live conflict detection,
/// deduplicated upsert, and deletion regardless of modifier order or case.
pub(super) fn normalize_chord_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = trimmed
        .split('+')
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    if parts.len() == 1 {
        return parts[0].clone();
    }
    let mut mods = parts[..parts.len() - 1].to_vec();
    mods.sort_unstable();
    let key = &parts[parts.len() - 1];
    format!("{}+{key}", mods.join("+"))
}

/// Find a built-in Niri keybind (not originating from `custom-binds.kdl`) whose normalized chord
/// conflicts with `typed_chord`.
pub(super) fn find_conflicting_builtin_keybind<'a>(
    all_binds: &'a [NiriKeybind],
    typed_chord: &str,
) -> Option<&'a NiriKeybind> {
    let norm = normalize_chord_key(typed_chord);
    if norm.is_empty() {
        return None;
    }
    all_binds.iter().find(|kb| {
        let is_custom_file = kb
            .source_file
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name == "custom-binds.kdl");
        !is_custom_file && normalize_chord_key(&kb.chord) == norm
    })
}

pub(super) fn format_chord_conflict_hint(
    all_binds: &[NiriKeybind],
    custom_entries: &[CustomKeybindEntry],
    typed_chord: &str,
    loc: UiLocale,
) -> Option<(String, bool)> {
    let clean = typed_chord.trim();
    if clean.is_empty() || validate_custom_keybind_chord(clean).is_err() {
        return None;
    }
    if let Some(conflict) = find_conflicting_builtin_keybind(all_binds, clean) {
        let chord_disp = localize_keychord_badge(&conflict.chord, loc);
        let action_disp = localize_keybind_title(conflict, loc);
        let msg = match loc {
            UiLocale::ZhCn => format!(
                "按键冲突提示：{chord_disp} 已被内置快捷键占用（{action_disp}），保存将覆盖默认动作。"
            ),
            UiLocale::EnUs => format!(
                "Chord conflict: {chord_disp} is already bound to built-in shortcut ({action_disp}); saving overrides it."
            ),
        };
        return Some((msg, true));
    }
    let norm = normalize_chord_key(clean);
    if custom_entries
        .iter()
        .any(|e| normalize_chord_key(&e.chord) == norm)
    {
        let msg = tr(
            loc,
            "提示：该按键组合已存在自定义绑定，保存将更新其执行命令。",
            "Note: this chord already exists in custom keybinds; saving will update it.",
        )
        .to_string();
        return Some((msg, false));
    }
    None
}

/// Upsert a custom keybind matched by normalized chord (`Shift+Mod+T` updates `Mod+Shift+T`).
/// Returns `true` if an existing entry was replaced, `false` if appended.
pub(super) fn upsert_custom_keybind_normalized(
    entries: &mut Vec<CustomKeybindEntry>,
    new_entry: CustomKeybindEntry,
) -> bool {
    let target = normalize_chord_key(&new_entry.chord);
    if !target.is_empty()
        && let Some(existing) = entries
            .iter_mut()
            .find(|e| normalize_chord_key(&e.chord) == target)
    {
        *existing = new_entry;
        return true;
    }
    entries.push(new_entry);
    false
}

/// Remove custom keybinds matching `chord` after normalization.
/// Returns `true` if at least one entry was removed.
pub(super) fn remove_custom_keybind_normalized(
    entries: &mut Vec<CustomKeybindEntry>,
    chord: &str,
) -> bool {
    let target = normalize_chord_key(chord);
    if target.is_empty() {
        return false;
    }
    let before = entries.len();
    entries.retain(|item| normalize_chord_key(&item.chord) != target);
    entries.len() < before
}

pub(super) fn format_hero_shortcuts_badge(total: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{total} 项快捷键")
    } else {
        format!("{total} Shortcuts")
    }
}

pub(super) fn format_keybinds_badge(shown: usize, total: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{shown} / {total} 项快捷键")
    } else {
        format!("{shown} / {total} Shortcuts")
    }
}
