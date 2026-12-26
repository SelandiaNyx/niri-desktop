//! Freedesktop `[Desktop Entry]` INI parser with Unicode Bidi/control text sanitization and
//! strict absolute `Path=` validation.

use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};

use super::{DesktopAppEntry, parse_xdg_exec_argv};
use crate::apps_and_store::{executable_in_path, is_executable_regular_file};

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn sanitize_desktop_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = true;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` so `\t`, `\n`, `\r`, `\x0B`, `\x0C`
        // collapse into single spaces instead of gluing adjacent words together.
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        out.push(ch);
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn sanitize_working_dir(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c == '\0' || c.is_control() || is_bidi_format_char(c))
    {
        return None;
    }
    let path = Path::new(trimmed);
    path.is_absolute().then(|| path.to_path_buf())
}

/// Parse a Freedesktop `[Desktop Entry]` INI file with `zh_CN` / `zh` localization,
/// `TryExec`, `OnlyShowIn` (`Niri`/`wlroots`), `NotShowIn`, and Exec field-code stripping.
pub fn parse_desktop_entry_str(
    desktop_id: &str,
    path: &Path,
    content: &str,
) -> Option<DesktopAppEntry> {
    let env_path = env::var_os("PATH");
    let search_path = env_path.as_ref().and_then(|p| p.to_str());
    parse_desktop_entry_with_path(desktop_id, path, content, search_path)
}

pub(in crate::apps_and_store) fn parse_desktop_entry_with_path(
    desktop_id: &str,
    path: &Path,
    content: &str,
    search_path: Option<&str>,
) -> Option<DesktopAppEntry> {
    let mut in_desktop_entry = false;
    let mut fields: HashMap<String, String> = HashMap::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if in_desktop_entry {
                // Stop once we enter `[Desktop Action ...]` so action `Name=`/`Exec=` never overwrite main entry!
                break;
            }
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            fields.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    if fields.get("Type").map(String::as_str) != Some("Application") {
        return None;
    }
    if fields.get("Hidden").is_some_and(|v| v == "true")
        || fields.get("NoDisplay").is_some_and(|v| v == "true")
    {
        return None;
    }
    if let Some(only_in) = fields.get("OnlyShowIn") {
        let allowed: Vec<&str> = only_in
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !allowed.is_empty()
            && !allowed
                .iter()
                .any(|d| d.eq_ignore_ascii_case("niri") || d.eq_ignore_ascii_case("wlroots"))
        {
            return None;
        }
    }
    if let Some(not_in) = fields.get("NotShowIn")
        && not_in
            .split(';')
            .map(str::trim)
            .any(|d| d.eq_ignore_ascii_case("niri") || d.eq_ignore_ascii_case("wlroots"))
    {
        return None;
    }
    if let Some(try_exec) = fields
        .get("TryExec")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ok = if Path::new(try_exec).is_absolute() {
            is_executable_regular_file(Path::new(try_exec))
        } else {
            executable_in_path(try_exec, search_path)
        };
        if !ok {
            return None;
        }
    }

    let name_en = sanitize_desktop_text(fields.get("Name")?);
    if name_en.is_empty() {
        return None;
    }
    let exec_raw = fields.get("Exec")?.clone();
    let exec_argv = parse_xdg_exec_argv(&exec_raw);
    if exec_argv.is_empty() {
        return None;
    }

    let name_zh = fields
        .get("Name[zh_CN]")
        .or_else(|| fields.get("Name[zh_SG]"))
        .or_else(|| fields.get("Name[zh]"))
        .map(|s| sanitize_desktop_text(s))
        .filter(|s| !s.is_empty());
    let generic_name = fields
        .get("GenericName[zh_CN]")
        .or_else(|| fields.get("GenericName"))
        .map(|s| sanitize_desktop_text(s))
        .filter(|s| !s.is_empty());
    let comment_en = fields
        .get("Comment")
        .map(|s| sanitize_desktop_text(s))
        .filter(|s| !s.is_empty());
    let comment_zh = fields
        .get("Comment[zh_CN]")
        .or_else(|| fields.get("Comment[zh]"))
        .map(|s| sanitize_desktop_text(s))
        .filter(|s| !s.is_empty());
    let icon = fields.get("Icon").filter(|s| !s.is_empty()).cloned();
    let working_dir = fields.get("Path").and_then(|s| sanitize_working_dir(s));
    let terminal = fields.get("Terminal").is_some_and(|v| v == "true");
    let prefers_dgpu = fields
        .get("PrefersNonDefaultGPU")
        .or_else(|| fields.get("X-KDE-RunOnDiscreteGpu"))
        .is_some_and(|v| v == "true");
    let startup_wm_class = fields
        .get("StartupWMClass")
        .filter(|s| !s.is_empty())
        .cloned();

    let categories: Vec<String> = fields
        .get("Categories")
        .map(|c| {
            c.split(';')
                .map(sanitize_desktop_text)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut keywords = Vec::new();
    for key in ["Keywords", "Keywords[zh_CN]", "Keywords[zh]", "GenericName"] {
        if let Some(val) = fields.get(key) {
            for kw in val.split([';', ',']) {
                let clean = sanitize_desktop_text(kw);
                if !clean.is_empty() && !keywords.iter().any(|e| e == &clean) {
                    keywords.push(clean);
                }
            }
        }
    }

    Some(DesktopAppEntry {
        desktop_id: desktop_id.to_string(),
        desktop_path: path.to_path_buf(),
        name_en,
        name_zh,
        generic_name,
        comment_en,
        comment_zh,
        icon,
        exec_raw,
        exec_argv,
        working_dir,
        terminal,
        categories,
        keywords,
        startup_wm_class,
        prefers_dgpu,
    })
}
