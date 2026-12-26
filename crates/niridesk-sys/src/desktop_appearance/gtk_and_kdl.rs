//! Lossless GTK3/GTK4 `settings.ini` I/O & Surgical Niri `conf/input.kdl` Cursor Patcher
//! (`desktop_appearance::gtk_and_kdl`).
//!
//! - **What this file owns**: Parsing/formatting `gtk-font-name`, lossless `[Settings]` patching
//!   and symlink-refusing atomic writes for `gtk-{3,4}.0/settings.ini`, and surgical
//!   `xcursor-theme`/`xcursor-size` patching inside Niri `conf/input.kdl`.
//! - **Explicitly does NOT touch**: Never clobbers unrelated keys, comments, or sections.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::system_ops::{InputSettingsKdl, SystemOpsError};

use super::types_and_validation::{
    GtkAppearanceSettings, is_bidi_or_format_char, sanitize_appearance_text,
    validate_cursor_size, validate_font_family_name, validate_font_size_pt, validate_theme_id,
};

fn is_safe_ini_key(k: &str) -> bool {
    !k.is_empty()
        && !k.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || is_bidi_or_format_char(c)
                || matches!(c, '=' | '[' | ']' | ';' | '#')
        })
}

fn is_safe_ini_value(v: &str) -> bool {
    !v.is_empty() && !v.chars().any(|c| c.is_control() || is_bidi_or_format_char(c))
}

/// Split a GTK `gtk-font-name` string (e.g. `"Adwaita Sans 10"` or `"JetBrainsMono Nerd Font 11.5"`)
/// into `(family, optional_pt_size)`.
pub fn split_gtk_font_name(raw: &str) -> (String, Option<u32>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), None);
    }
    if let Some((head, tail)) = trimmed.rsplit_once(char::is_whitespace)
        && !head.trim().is_empty()
        && let Ok(parsed_f) = tail.trim().parse::<f64>()
        && parsed_f.is_finite()
        && (4.0..=72.0).contains(&parsed_f)
    {
        let rounded = (parsed_f.round() as u32).clamp(6, 48);
        return (head.trim().to_string(), Some(rounded));
    }
    (trimmed.to_string(), None)
}

/// Format a validated `(family, size_pt)` pair into a GTK `gtk-font-name` value.
pub fn format_gtk_font_name(family: &str, size_pt: u32) -> Result<String, SystemOpsError> {
    let clean = validate_font_family_name(family)?;
    let valid_pt = validate_font_size_pt(size_pt)?;
    Ok(format!("{clean} {valid_pt}"))
}

/// Parse managed font/icon/cursor keys from GTK3/GTK4 `settings.ini` `[Settings]` content.
pub fn parse_gtk_settings_ini(src: &str) -> GtkAppearanceSettings {
    let mut out = GtkAppearanceSettings::default();
    let mut in_settings = false;

    for raw_line in src.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_settings = trimmed.eq_ignore_ascii_case("[Settings]");
            continue;
        }
        if !in_settings {
            continue;
        }
        let Some((raw_k, raw_v)) = raw_line.split_once('=') else {
            continue;
        };
        let key = raw_k.trim();
        let val = sanitize_appearance_text(raw_v);
        if val.is_empty() {
            continue;
        }
        match key {
            "gtk-font-name" => out.font_name = Some(val),
            "gtk-icon-theme-name" => out.icon_theme_name = Some(val),
            "gtk-cursor-theme-name" => out.cursor_theme_name = Some(val),
            "gtk-cursor-theme-size" => {
                if let Ok(sz) = val.parse::<u32>() {
                    out.cursor_theme_size = Some(sz);
                }
            }
            _ => {}
        }
    }

    out
}

/// Non-destructively update specific keys inside `[Settings]` of GTK3/GTK4 `settings.ini`
/// while preserving every unrelated key, comment, and non-`[Settings]` section intact.
pub fn patch_gtk_settings_ini(existing: Option<&str>, updates: &[(&str, &str)]) -> String {
    let mut deduped: BTreeMap<&str, &str> = BTreeMap::new();
    for &(k, v) in updates {
        let kt = k.trim();
        let vt = v.trim();
        if is_safe_ini_key(kt) && is_safe_ini_value(vt) {
            deduped.insert(kt, vt);
        }
    }
    let managed: Vec<(&str, &str)> = deduped.into_iter().collect();

    let Some(src) = existing else {
        let mut out = String::from("[Settings]\n");
        for (k, v) in managed {
            out.push_str(&format!("{k}={v}\n"));
        }
        return out;
    };

    let mut out: Vec<String> = Vec::new();
    let mut in_settings = false;
    let mut seen_settings = false;
    let mut emitted = vec![false; managed.len()];

    let flush_missing = |out: &mut Vec<String>, emitted: &mut [bool]| {
        for (idx, (k, v)) in managed.iter().enumerate() {
            if !emitted[idx] {
                out.push(format!("{k}={v}"));
                emitted[idx] = true;
            }
        }
    };

    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_settings {
                flush_missing(&mut out, &mut emitted);
            }
            in_settings = trimmed.eq_ignore_ascii_case("[Settings]");
            if in_settings {
                seen_settings = true;
            }
            out.push(line.to_string());
            continue;
        }

        if in_settings
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && !trimmed.starts_with(';')
            && let Some((raw_k, _)) = line.split_once('=')
        {
            let key = raw_k.trim();
            if let Some(pos) = managed.iter().position(|(mk, _)| *mk == key) {
                if !emitted[pos] {
                    out.push(format!("{}={}", managed[pos].0, managed[pos].1));
                    emitted[pos] = true;
                }
                continue;
            }
        }

        out.push(line.to_string());
    }

    if in_settings {
        flush_missing(&mut out, &mut emitted);
    } else if !seen_settings && !managed.is_empty() {
        if !out.is_empty() && !out.last().is_some_and(String::is_empty) {
            out.push(String::new());
        }
        out.push("[Settings]".to_string());
        flush_missing(&mut out, &mut emitted);
    }

    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn reject_if_symlink(path: &Path) -> Result<(), SystemOpsError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to write through symlink '{}'",
            path.display()
        )));
    }
    if let Some(parent) = path.parent()
        && let Ok(pmeta) = fs::symlink_metadata(parent)
        && pmeta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to write inside symlinked directory '{}'",
            parent.display()
        )));
    }
    Ok(())
}

/// Read existing GTK `settings.ini` (if regular file), patch `updates` non-destructively,
/// and atomically write back (rejecting symlinks on target or parent directory).
pub fn write_gtk_settings_ini_at(
    path: &Path,
    updates: &[(&str, &str)],
) -> Result<(), SystemOpsError> {
    for &(k, v) in updates {
        if !is_safe_ini_key(k.trim()) || !is_safe_ini_value(v.trim()) {
            return Err(SystemOpsError::Validation(
                "GTK settings.ini update contains disallowed control, Bidi, or delimiter characters"
                    .into(),
            ));
        }
    }
    reject_if_symlink(path)?;
    let existing = match crate::fs_safe::read_string_bounded_strict(path, 512 * 1024, true) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing symlinked or non-regular GTK settings.ini: {}",
                path.display()
            )));
        }
        Err(err) => return Err(err.into()),
    };
    let rendered = patch_gtk_settings_ini(existing.as_deref(), updates);
    crate::fs_safe::atomic_write_bytes_strict(path, rendered.as_bytes(), 0o644, true)?;
    Ok(())
}

pub fn read_gtk_settings_ini_at(path: &Path) -> GtkAppearanceSettings {
    crate::fs_safe::read_string_bounded_strict(path, 512 * 1024, false)
        .map(|s| parse_gtk_settings_ini(&s))
        .unwrap_or_default()
}

fn strip_kdl_line_comment(raw: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b'/' && idx + 1 < bytes.len() && bytes[idx + 1] == b'/' {
            return raw[..idx].trim();
        }
        idx += 1;
    }
    raw.trim()
}

fn count_kdl_braces_outside_quotes(line: &str) -> (usize, usize) {
    let mut in_quotes = false;
    let mut escaped = false;
    let mut opens = 0_usize;
    let mut closes = 0_usize;
    for b in line.bytes() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else {
            match b {
                b'"' => in_quotes = true,
                b'{' => opens += 1,
                b'}' => closes += 1,
                _ => {}
            }
        }
    }
    (opens, closes)
}

fn find_kdl_token(line: &str, keyword: &str) -> Option<usize> {
    if keyword.is_empty() {
        return None;
    }
    let bytes = line.as_bytes();
    let mut from = 0;
    while let Some(rel) = line[from..].find(keyword) {
        let idx = from + rel;
        let left_ok =
            idx == 0 || bytes[idx - 1].is_ascii_whitespace() || matches!(bytes[idx - 1], b'{' | b';');
        let after = idx + keyword.len();
        let right_ok = after >= bytes.len()
            || bytes[after].is_ascii_whitespace()
            || matches!(bytes[after], b'{' | b';' | b'"' | b'=');
        if left_ok && right_ok {
            return Some(idx);
        }
        from = idx + keyword.len();
    }
    None
}

fn escape_kdl_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn split_kdl_statements_outside_quotes(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in body.chars() {
        if in_quotes {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else {
            match ch {
                '"' => {
                    in_quotes = true;
                    cur.push(ch);
                }
                ';' => {
                    let t = cur.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
    out
}

/// Surgically update `xcursor-theme` and `xcursor-size` inside `conf/input.kdl` without
/// clobbering unrelated keyboard, mouse, touchpad, or comment lines.
///
/// If `existing` is `None` or blank, generates a valid default `InputSettingsKdl` document with
/// the requested cursor settings.
pub fn patch_input_kdl_cursor(
    existing: Option<&str>,
    cursor_theme: &str,
    cursor_size: u32,
) -> Result<String, SystemOpsError> {
    let clean_theme = validate_theme_id(cursor_theme)?;
    let valid_size = validate_cursor_size(cursor_size)?;

    let Some(src) = existing.filter(|s| !s.trim().is_empty()) else {
        let cfg = InputSettingsKdl {
            xcursor_theme: clean_theme,
            xcursor_size: valid_size,
            ..InputSettingsKdl::default()
        };
        return cfg.render_kdl();
    };

    let mut out: Vec<String> = Vec::new();
    let mut depth: usize = 0;
    let mut cursor_block_depth: Option<usize> = None;
    let mut found_cursor_block = false;
    let mut wrote_theme = false;
    let mut wrote_size = false;
    let escaped_theme = escape_kdl_str(&clean_theme);

    for raw_line in src.lines() {
        let code = strip_kdl_line_comment(raw_line);
        let (opens, closes) = if code.is_empty() {
            (0, 0)
        } else {
            count_kdl_braces_outside_quotes(code)
        };

        // Handle top-level single-line `cursor { ... }` cleanly while preserving extra statements.
        if depth == 0
            && !code.is_empty()
            && find_kdl_token(code, "cursor").is_some()
            && opens > 0
            && closes >= opens
            && let (Some(open_idx), Some(close_idx)) = (code.find('{'), code.rfind('}'))
            && open_idx < close_idx
        {
            found_cursor_block = true;
            wrote_theme = true;
            wrote_size = true;
            let inner = &code[open_idx + 1..close_idx];
            out.push("cursor {".to_string());
            out.push(format!("    xcursor-theme \"{escaped_theme}\""));
            out.push(format!("    xcursor-size {valid_size}"));
            for stmt in split_kdl_statements_outside_quotes(inner) {
                if find_kdl_token(&stmt, "xcursor-theme").is_none()
                    && find_kdl_token(&stmt, "xcursor-size").is_none()
                {
                    out.push(format!("    {stmt}"));
                }
            }
            out.push("}".to_string());
            continue;
        }

        let entering_cursor = depth == 0
            && !code.is_empty()
            && find_kdl_token(code, "cursor").is_some()
            && opens > closes;
        let next_depth = (depth + opens).saturating_sub(closes);

        if entering_cursor {
            found_cursor_block = true;
            cursor_block_depth = Some(next_depth);
            out.push(raw_line.to_string());
            depth = next_depth;
            continue;
        }

        if let Some(c_depth) = cursor_block_depth {
            if next_depth < c_depth {
                if !wrote_theme {
                    out.push(format!("    xcursor-theme \"{escaped_theme}\""));
                    wrote_theme = true;
                }
                if !wrote_size {
                    out.push(format!("    xcursor-size {valid_size}"));
                    wrote_size = true;
                }
                cursor_block_depth = None;
                out.push(raw_line.to_string());
                depth = next_depth;
                continue;
            }

            if depth == c_depth && !code.is_empty() {
                let indent: String = raw_line
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .collect();
                let indent_str = if indent.is_empty() { "    " } else { &indent };
                if find_kdl_token(code, "xcursor-theme").is_some() {
                    if !wrote_theme {
                        out.push(format!("{indent_str}xcursor-theme \"{escaped_theme}\""));
                        wrote_theme = true;
                    }
                    depth = next_depth;
                    continue;
                }
                if find_kdl_token(code, "xcursor-size").is_some() {
                    if !wrote_size {
                        out.push(format!("{indent_str}xcursor-size {valid_size}"));
                        wrote_size = true;
                    }
                    depth = next_depth;
                    continue;
                }
            }
        }

        out.push(raw_line.to_string());
        depth = next_depth;
    }

    if !found_cursor_block {
        if !out.is_empty() && !out.last().is_some_and(String::is_empty) {
            out.push(String::new());
        }
        out.push("cursor {".to_string());
        out.push(format!("    xcursor-theme \"{escaped_theme}\""));
        out.push(format!("    xcursor-size {valid_size}"));
        out.push("}".to_string());
    }

    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    Ok(joined)
}
