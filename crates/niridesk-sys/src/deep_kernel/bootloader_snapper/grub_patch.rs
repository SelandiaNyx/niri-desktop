//! Shell-safe `/etc/default/grub` value formatting and lossless key patching.
//!
//! # Responsibilities
//! - Formats `GRUB_DEFAULT` and related values so sourcing `/etc/default/grub` via `/bin/sh`
//!   during `grub-mkconfig` (as root) cannot evaluate command substitutions or variables.
//! - Updates an existing active or commented assignment line while preserving surrounding comments.
//!
//! # Safety & Invariants
//! - Strips all Unicode control and Bidi override/isolate characters.
//! - Inside double quotes, escapes `\` first, then `"`, `$`, and `` ` ``.

use crate::deep_kernel::scx_sched::{is_active_env_key, is_commented_env_key};

pub(super) fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

pub(super) fn format_grub_value(value: &str) -> String {
    let clean: String = value.chars().filter(|&c| !is_bidi_or_control(c)).collect();
    if !clean.is_empty()
        && clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        clean
    } else {
        // Because `grub-mkconfig` sources `/etc/default/grub` with `/bin/sh` as root, escape
        // `\`, `"`, `$`, and `` ` `` inside double quotes to block shell expansion/injection.
        let escaped = clean
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`");
        format!("\"{escaped}\"")
    }
}

pub(super) fn patch_grub_key_line(existing: &str, key: &str, rendered_value: &str) -> String {
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();
    let new_line = format!("{key}={rendered_value}");

    let mut active_indices = Vec::new();
    let mut commented_idx = None;
    for (idx, line) in lines.iter().enumerate() {
        if is_active_env_key(line, key) {
            active_indices.push(idx);
        } else if commented_idx.is_none() && is_commented_env_key(line, key) {
            commented_idx = Some(idx);
        }
    }

    if let Some(&first_active) = active_indices.first() {
        lines[first_active] = new_line;
        for &dup_idx in active_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_idx {
        lines[c_idx] = new_line;
    } else {
        lines.push(new_line);
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !out.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Losslessly update `GRUB_DEFAULT` in `/etc/default/grub` while preserving all comments and
/// kernel command-line parameters (`GRUB_CMDLINE_LINUX_DEFAULT`, etc.).
pub fn patch_grub_default_line(existing: &str, default_value: &str) -> String {
    let formatted = format_grub_value(default_value);
    patch_grub_key_line(existing, "GRUB_DEFAULT", &formatted)
}
