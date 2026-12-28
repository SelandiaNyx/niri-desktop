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

/// The systemd XDG generator used by Niri checks Hidden, not the GNOME extension.
/// Keep writing both for interoperability, but do not report a GNOME-only opt-out as
/// disabled when the login service will still be generated.
pub(super) fn fields_enabled_state(fields: &HashMap<String, String>) -> bool {
    !fields.get("Hidden").is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// Render a clean, enabled user autostart `.desktop` file from a [`DesktopAppEntry`].
pub(super) fn render_new_autostart_desktop_file(
    app: &DesktopAppEntry,
) -> Result<String, SystemOpsError> {
    let name_en = sanitize_desktop_value(&app.name_en);
    // Sanitizing an executable string can join two tokens into a *different* command.
    // Only human-readable metadata may be cleaned on output.
    let exec_raw = app.exec_raw.trim();
    if name_en.is_empty() || !valid_command(&app.exec_raw) {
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

fn valid_command(raw: &str) -> bool {
    if raw
        .chars()
        .any(|c| (c.is_control() && c != '\t') || is_bidi_or_format_char(c))
    {
        return false;
    }
    let mut quoted = false;
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.next().is_none() => return false,
            '"' => quoted = !quoted,
            _ => {}
        }
    }
    !quoted && !crate::apps_and_store::parse_xdg_exec_argv(raw).is_empty()
}

/// Refuse ambiguous files instead of "repairing" a different command or section. Scanning
/// remains tolerant so one broken entry never prevents browsing other applications.
pub(super) fn checked_fields(content: &str) -> Result<HashMap<String, String>, SystemOpsError> {
    let invalid = || SystemOpsError::Validation("invalid or ambiguous autostart entry".into());
    if content.len() > super::MAX_AUTOSTART_FILE_BYTES || content.contains('\0') {
        return Err(invalid());
    }
    let mut header_seen = false;
    let mut main = false;
    let mut fields = HashMap::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            main = line == "[Desktop Entry]";
            // The main section must come first and cannot recur after an action.
            if main == header_seen {
                return Err(invalid());
            }
            header_seen = true;
        } else if !header_seen {
            return Err(invalid());
        } else if main {
            let (k, v) = line.split_once('=').ok_or_else(invalid)?;
            let key = k.trim();
            if key.is_empty() || fields.insert(key.to_owned(), v.trim().to_owned()).is_some() {
                return Err(invalid());
            }
        }
    }
    if !header_seen
        || fields.get("Type").is_some_and(|v| v != "Application")
        || fields.get("Exec").is_some_and(|s| !valid_command(s))
        || ["Hidden", "X-GNOME-Autostart-enabled"].iter().any(|key| {
            fields.get(*key).is_some_and(|v| {
                !v.eq_ignore_ascii_case("true") && !v.eq_ignore_ascii_case("false")
            })
        })
    {
        return Err(invalid());
    }
    Ok(fields)
}

/// Change only the two login keys. Keep comments, spaces, line endings, Exec arguments and
/// every action section byte-for-byte. A missing Type needs repair on enable because the
/// systemd XDG generator ignores entries without an explicit Type=Application.
pub(super) fn upsert_desktop_autostart_flags(
    content: &str,
    hidden: bool,
    gnome_enabled: bool,
) -> String {
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut output = String::with_capacity(content.len() + 80);
    let mut main = false;
    let mut has_type = false;
    let write_flags = |out: &mut String, has_type: bool| {
        if !out.ends_with('\n') {
            out.push_str(eol);
        }
        if !has_type && !hidden {
            out.push_str("Type=Application");
            out.push_str(eol);
        }
        out.push_str(&format!(
            "Hidden={hidden}{eol}X-GNOME-Autostart-enabled={gnome_enabled}{eol}"
        ));
    };
    for raw in content.split_inclusive('\n') {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            if main {
                write_flags(&mut output, has_type);
            }
            main = line == "[Desktop Entry]";
        } else if main && let Some((key, _)) = line.split_once('=') {
            match key.trim() {
                "Hidden" | "X-GNOME-Autostart-enabled" => continue,
                "Type" => has_type = true,
                _ => {}
            }
        }
        output.push_str(raw);
    }
    if main {
        write_flags(&mut output, has_type);
    }
    output
}
