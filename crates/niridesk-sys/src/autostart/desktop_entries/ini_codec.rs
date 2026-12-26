//! Freedesktop `[Desktop Entry]` INI parser, localization resolver, enabled-state evaluator,
//! generator, and autostart flag upserter for `autostart::desktop_entries`.
//!
//! - **What this file owns**: `parse_desktop_entry_fields`, `resolve_localized_field`,
//!   `fields_enabled_state`, `render_new_autostart_desktop_file`, and
//!   `upsert_desktop_autostart_flags`.
//! - **Explicitly does NOT own**: Filesystem I/O or XDG path resolution (`io_and_paths.rs`) or
//!   system/user override merging (`manager.rs`).
//! - **Safety invariants**:
//!   - Stops parsing as soon as the next section header (e.g. `[Desktop Action ...]`) starts so
//!     action keys never clobber the main `[Desktop Entry]` block.
//!   - Sanitizes every rendered value and every resolved localized value through
//!     `sanitize_desktop_value` so injected `\r`/`\n`/`\0`, control chars, or Bidi marks never
//!     escape into generated files or UI strings.

use std::collections::HashMap;

use super::io_and_paths::{is_bidi_or_format_char, sanitize_desktop_value};
use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::SystemOpsError;

/// Parse key/value pairs strictly inside the first `[Desktop Entry]` section.
///
/// Returns `None` if no `[Desktop Entry]` header is present in `content`.
pub(super) fn parse_desktop_entry_fields(content: &str) -> Option<HashMap<String, String>> {
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut fields = HashMap::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if in_desktop_entry {
                break;
            }
            if line == "[Desktop Entry]" {
                in_desktop_entry = true;
                saw_desktop_entry = true;
            }
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            fields.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    saw_desktop_entry.then_some(fields)
}

/// Resolve a localized `[Desktop Entry]` field according to `prefer_zh`, sanitizing the result
/// and skipping entries that become empty after stripping control/Bidi/NUL characters.
pub(super) fn resolve_localized_field(
    fields: &HashMap<String, String>,
    base_key: &str,
    prefer_zh: bool,
) -> Option<String> {
    let keys: &[&str] = if prefer_zh {
        match base_key {
            "Name" => &[
                "Name[zh_CN]",
                "Name[zh_CN.UTF-8]",
                "Name[zh_SG]",
                "Name[zh_Hans]",
                "Name[zh]",
                "Name",
            ],
            "Comment" => &[
                "Comment[zh_CN]",
                "Comment[zh_CN.UTF-8]",
                "Comment[zh_SG]",
                "Comment[zh_Hans]",
                "Comment[zh]",
                "Comment",
                "GenericName[zh_CN]",
                "GenericName",
            ],
            _ => &[base_key],
        }
    } else {
        match base_key {
            "Name" => &["Name", "Name[en_US]", "Name[zh_CN]"],
            "Comment" => &["Comment", "GenericName", "Comment[zh_CN]"],
            _ => &[base_key],
        }
    };
    for k in keys {
        if let Some(val) = fields.get(*k) {
            let clean = sanitize_desktop_value(val);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

/// Evaluate whether merged `[Desktop Entry]` fields represent an enabled autostart item.
///
/// Follows Freedesktop + GNOME conventions: `Hidden=true` or
/// `X-GNOME-Autostart-enabled=false` (case-insensitive) disables launch.
pub(super) fn fields_enabled_state(fields: &HashMap<String, String>) -> bool {
    let hidden = fields
        .get("Hidden")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    let gnome_enabled = fields
        .get("X-GNOME-Autostart-enabled")
        .is_none_or(|v| !v.trim().eq_ignore_ascii_case("false"));
    !hidden && gnome_enabled
}

/// Render a clean, enabled user autostart `.desktop` file from a [`DesktopAppEntry`].
pub(super) fn render_new_autostart_desktop_file(
    app: &DesktopAppEntry,
) -> Result<String, SystemOpsError> {
    let name_en = sanitize_desktop_value(&app.name_en);
    let exec_raw = sanitize_desktop_value(&app.exec_raw);
    if name_en.is_empty() || exec_raw.is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "cannot generate autostart entry for {} without Name and Exec",
            app.desktop_id
        )));
    }

    let mut lines = vec![
        "[Desktop Entry]".to_string(),
        "Type=Application".to_string(),
        format!("Name={name_en}"),
    ];
    push_optional_line(&mut lines, "Name[zh_CN]", app.name_zh.as_deref());
    push_optional_line(&mut lines, "Comment", app.comment_en.as_deref());
    push_optional_line(&mut lines, "Comment[zh_CN]", app.comment_zh.as_deref());
    lines.push(format!("Exec={exec_raw}"));
    push_optional_line(&mut lines, "Icon", app.icon.as_deref());
    if let Some(ref cwd) = app.working_dir {
        let clean_cwd = sanitize_desktop_value(&cwd.to_string_lossy());
        if !clean_cwd.is_empty() {
            lines.push(format!("Path={clean_cwd}"));
        }
    }
    if app.terminal {
        lines.push("Terminal=true".to_string());
    }
    lines.push("Hidden=false".to_string());
    lines.push("X-GNOME-Autostart-enabled=true".to_string());

    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

fn push_optional_line(lines: &mut Vec<String>, key: &str, raw: Option<&str>) {
    if let Some(value) = raw {
        let clean = sanitize_desktop_value(value);
        if !clean.is_empty() {
            lines.push(format!("{key}={clean}"));
        }
    }
}

fn sanitize_preserved_line(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_or_format_char(c))
        .collect()
}

/// Rewrite or insert `Hidden=` and `X-GNOME-Autostart-enabled=` inside `[Desktop Entry]`,
/// preserving all unrelated keys and subsequent sections (e.g. `[Desktop Action ...]`).
pub(super) fn upsert_desktop_autostart_flags(
    content: &str,
    hidden: bool,
    gnome_enabled: bool,
) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut flags_written = false;

    let hidden_line = format!("Hidden={hidden}");
    let gnome_line = format!("X-GNOME-Autostart-enabled={gnome_enabled}");

    for raw_line in content.lines() {
        let clean_line = sanitize_preserved_line(raw_line);
        let trimmed = clean_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_desktop_entry && !flags_written {
                out_lines.push(hidden_line.clone());
                out_lines.push(gnome_line.clone());
                flags_written = true;
            }
            in_desktop_entry = trimmed == "[Desktop Entry]";
            if in_desktop_entry {
                saw_desktop_entry = true;
            }
            out_lines.push(clean_line);
            continue;
        }
        if in_desktop_entry
            && let Some((key, _)) = trimmed.split_once('=')
        {
            let k = key.trim();
            if k == "Hidden" || k == "X-GNOME-Autostart-enabled" {
                continue;
            }
        }
        out_lines.push(clean_line);
    }

    if !saw_desktop_entry {
        let mut fallback = vec![
            "[Desktop Entry]".to_string(),
            "Type=Application".to_string(),
            hidden_line,
            gnome_line,
        ];
        fallback.extend(out_lines);
        let mut out = fallback.join("\n");
        out.push('\n');
        return out;
    }

    if in_desktop_entry && !flags_written {
        out_lines.push(hidden_line);
        out_lines.push(gnome_line);
    }

    let mut out = out_lines.join("\n");
    out.push('\n');
    out
}
