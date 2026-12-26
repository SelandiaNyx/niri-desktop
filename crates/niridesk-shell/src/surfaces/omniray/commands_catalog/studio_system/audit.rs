//! Single-language purity, ID uniqueness, and control/NUL/Bidi safety auditor for Omni-Ray.
//!
//! # Responsibilities
//! - Audits every [`OS_ACTIONS`] and [`STUDIO_SETTINGS`] entry for valid IDs, uniqueness,
//!   bounded byte length, absence of NUL / control / Unicode Bidi override characters, and
//!   strict single-language copy purity via `niridesk_design::validate_single_language_copy`.
//! - Provides `sanitize_catalog_text` (under `#[cfg(test)]` until a dynamic catalog source
//!   exists) demonstrating safe whitespace collapse BEFORE `is_control()` filtering with
//!   UTF-8 char-boundary truncation.
//!
//! # Safety & Invariants
//! - Zero `unsafe`, zero `.unwrap()`/`.expect()`, zero filesystem or IPC I/O.
//! - Whitespace MUST be normalized before `char::is_control()` because `\t`, `\n`, and `\r`
//!   report `is_control() == true` and would otherwise be glued together instead of spaced.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{UiLocale, is_valid_studio_card_id};

use super::super::STUDIO_SETTINGS;
use super::super::actions::OS_ACTIONS;

/// Safe upper byte bounds for static Omni-Ray catalog metadata fields.
pub(super) const MAX_CATALOG_ID_BYTES: usize = 128;
pub(super) const MAX_CATALOG_COPY_BYTES: usize = 512;
pub(super) const MAX_CATALOG_KEYWORDS_BYTES: usize = 1024;

/// Return `true` for Unicode Bidi override, embedding, mark, or isolate format characters
/// that can spoof displayed labels in Omni-Ray search results (Trojan Source class).
pub(super) const fn is_bidi_format_char(ch: char) -> bool {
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

/// Validate a catalog metadata string for emptiness (when required), byte bounds, NUL,
/// ASCII/C1 control characters, and Unicode Bidi format characters.
pub(super) fn validate_catalog_field_safety(
    label: &str,
    value: &str,
    max_bytes: usize,
    require_non_empty: bool,
) -> Result<(), String> {
    if require_non_empty && value.trim().is_empty() {
        return Err(format!("{label}: must not be empty or whitespace-only"));
    }
    if value.len() > max_bytes {
        return Err(format!(
            "{label}: length {} bytes exceeds safe bound {max_bytes}",
            value.len()
        ));
    }
    for ch in value.chars() {
        if ch == '\0' {
            return Err(format!("{label}: contains forbidden NUL byte"));
        }
        if is_bidi_format_char(ch) {
            return Err(format!(
                "{label}: contains forbidden Unicode Bidi char U+{:04X}",
                ch as u32
            ));
        }
        if ch.is_control() {
            return Err(format!(
                "{label}: contains forbidden control char U+{:04X}",
                ch as u32
            ));
        }
    }
    Ok(())
}

/// Collapse whitespace BEFORE filtering control/NUL/Bidi characters and truncate cleanly on
/// UTF-8 character boundaries within `max_bytes`.
#[cfg(test)]
pub(super) fn sanitize_catalog_text(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    let mut pending_space = false;

    for ch in raw.chars() {
        // Collapse ASCII/Unicode whitespace FIRST: `\t`, `\n`, and `\r` report
        // `is_control() == true`, so checking `is_control()` first would fuse words together.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch == '\0' || is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        let needed = ch.len_utf8() + usize::from(pending_space);
        if out.len() + needed > max_bytes {
            break;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    out
}

/// Audit every [`OS_ACTIONS`] and [`STUDIO_SETTINGS`] entry for valid `card_id` format,
/// uniqueness, control/NUL/Bidi safety, bounded length, and strict single-language UI copy
/// in both `UiLocale::ZhCn` and `UiLocale::EnUs`.
pub fn audit_command_catalog_copy() -> Result<usize, String> {
    let mut checked = 0usize;
    let mut seen_action_ids = HashSet::with_capacity(OS_ACTIONS.len());
    let mut seen_card_ids = HashSet::with_capacity(STUDIO_SETTINGS.len());

    for action in OS_ACTIONS {
        validate_catalog_field_safety(
            &format!("OS action '{}' id", action.id),
            action.id,
            MAX_CATALOG_ID_BYTES,
            true,
        )?;
        if !seen_action_ids.insert(action.id) {
            return Err(format!("duplicate OS action id '{}' in OS_ACTIONS", action.id));
        }
        validate_catalog_field_safety(
            &format!("OS action '{}' icon_name", action.id),
            action.icon_name,
            MAX_CATALOG_ID_BYTES,
            true,
        )?;
        validate_catalog_field_safety(
            &format!("OS action '{}' keywords", action.id),
            action.keywords,
            MAX_CATALOG_KEYWORDS_BYTES,
            true,
        )?;
        for loc in UiLocale::ALL {
            let title = action.title(loc);
            let subtitle = action.subtitle(loc);
            let badge = action.badge(loc);
            validate_catalog_field_safety(
                &format!("OS action '{}' title ({loc})", action.id),
                title,
                MAX_CATALOG_COPY_BYTES,
                true,
            )?;
            validate_catalog_field_safety(
                &format!("OS action '{}' subtitle ({loc})", action.id),
                subtitle,
                MAX_CATALOG_COPY_BYTES,
                true,
            )?;
            validate_catalog_field_safety(
                &format!("OS action '{}' badge ({loc})", action.id),
                badge,
                MAX_CATALOG_COPY_BYTES,
                true,
            )?;
            validate_single_language_copy(loc, title)
                .map_err(|e| format!("OS action '{}' title ({loc}): {e}", action.id))?;
            validate_single_language_copy(loc, subtitle)
                .map_err(|e| format!("OS action '{}' subtitle ({loc}): {e}", action.id))?;
            validate_single_language_copy(loc, badge)
                .map_err(|e| format!("OS action '{}' badge ({loc}): {e}", action.id))?;
            checked += 3;
        }
    }

    for entry in STUDIO_SETTINGS {
        if !is_valid_studio_card_id(entry.card_id) {
            return Err(format!(
                "invalid Studio card_id '{}' in STUDIO_SETTINGS",
                entry.card_id
            ));
        }
        validate_catalog_field_safety(
            &format!("Studio setting '{}' card_id", entry.card_id),
            entry.card_id,
            MAX_CATALOG_ID_BYTES,
            true,
        )?;
        if !seen_card_ids.insert(entry.card_id) {
            return Err(format!(
                "duplicate Studio card_id '{}' in STUDIO_SETTINGS",
                entry.card_id
            ));
        }
        validate_catalog_field_safety(
            &format!("Studio setting '{}' icon_name", entry.card_id),
            entry.icon_name,
            MAX_CATALOG_ID_BYTES,
            true,
        )?;
        validate_catalog_field_safety(
            &format!("Studio setting '{}' keywords", entry.card_id),
            entry.keywords,
            MAX_CATALOG_KEYWORDS_BYTES,
            true,
        )?;
        for loc in UiLocale::ALL {
            let title = entry.title(loc);
            let subtitle = entry.subtitle(loc);
            let badge = entry.badge(loc);
            validate_catalog_field_safety(
                &format!("Studio setting '{}' title ({loc})", entry.card_id),
                title,
                MAX_CATALOG_COPY_BYTES,
                true,
            )?;
            validate_catalog_field_safety(
                &format!("Studio setting '{}' subtitle ({loc})", entry.card_id),
                subtitle,
                MAX_CATALOG_COPY_BYTES,
                true,
            )?;
            validate_catalog_field_safety(
                &format!("Studio setting '{}' badge ({loc})", entry.card_id),
                badge,
                MAX_CATALOG_COPY_BYTES,
                true,
            )?;
            validate_single_language_copy(loc, title)
                .map_err(|e| format!("Studio setting '{}' title ({loc}): {e}", entry.card_id))?;
            validate_single_language_copy(loc, subtitle)
                .map_err(|e| format!("Studio setting '{}' subtitle ({loc}): {e}", entry.card_id))?;
            validate_single_language_copy(loc, badge)
                .map_err(|e| format!("Studio setting '{}' badge ({loc}): {e}", entry.card_id))?;
            checked += 3;
        }
    }

    Ok(checked)
}
