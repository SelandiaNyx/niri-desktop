//! Font Enumeration & XDG Icon/Cursor Theme Discovery (`desktop_appearance::discovery`).
//!
//! - **What this file owns**: Bounded `fc-list` invocation and UI/monospace/Nerd Font
//!   classification, plus priority-ordered scanning of XDG icon (`index.theme` with non-empty
//!   `Directories=`) and cursor (`cursors/`) theme directories.
//! - **Shared helper**: Exports `pub(super) async fn run_bounded_stdout` for `apply.rs`.
//! - **Explicitly does NOT touch**: Never writes config files or hardcodes theme/font names.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;

use super::types_and_validation::{
    CursorThemeInfo, FontCatalogSnapshot, IconThemeInfo, default_icon_search_dirs,
    sanitize_appearance_text, validate_font_family_name, validate_theme_id,
};
use super::{FC_LIST_TIMEOUT, MAX_ICON_SCAN_ENTRIES_PER_DIR};

fn is_symbol_or_emoji_font(primary: &str) -> bool {
    let lower = primary.to_ascii_lowercase();
    lower.contains("emoji")
        || lower.contains("signwriting")
        || lower.contains("music")
        || lower.contains("znamenny")
        || lower == "d050000l"
        || lower == "standard symbols ps"
}

fn is_mono_font_name(primary: &str) -> bool {
    let lower = primary.to_ascii_lowercase();
    if is_symbol_or_emoji_font(primary) || lower.contains("propo") {
        return false;
    }
    if lower.contains("mono")
        || lower.contains("monospace")
        || lower.contains("console")
        || lower.contains("terminal")
        || lower.contains("courier")
        || lower.contains("iosevka")
        || lower.contains("inconsolata")
        || lower.contains("cascadia")
        || lower.contains("meslo")
        || lower.contains("fantasque")
        || lower.contains("jetbrains")
        || lower.contains("0xproto")
        || lower.contains("monaspace")
        || lower.contains("firacode")
        || lower.contains("fira code")
        || lower.contains("source code")
        || lower.contains("victor mono")
        || lower.contains("sarasa mono")
        || lower.contains("ubuntu mono")
        || lower.contains("roboto mono")
    {
        return true;
    }
    lower == "hack"
        || lower.starts_with("hack ")
        || lower.contains(" hack")
        || lower.ends_with(" code")
}

fn is_secondary_script_noto(primary: &str) -> bool {
    let lower = primary.to_ascii_lowercase();
    let is_noto_script = lower.starts_with("noto sans ")
        || lower.starts_with("noto serif ")
        || lower.starts_with("noto kufi ")
        || lower.starts_with("noto naskh ")
        || lower.starts_with("noto nastaliq ")
        || lower.starts_with("noto rashi ")
        || lower.starts_with("noto fangsong ")
        || lower.starts_with("noto traditional ");
    if !is_noto_script {
        return false;
    }
    let is_core_ui = lower.starts_with("noto sans cjk")
        || lower.starts_with("noto serif cjk")
        || lower.starts_with("noto sans display")
        || lower.starts_with("noto serif display")
        || lower.starts_with("noto sans symbols")
        || lower.starts_with("noto sans mono");
    !is_core_ui
}

fn line_mentions_nerd_font(raw_line: &str) -> bool {
    let lower = raw_line.to_ascii_lowercase();
    lower.contains("nerd font") || lower.contains("nerdfont")
}

/// Parse raw stdout of `fc-list : family` (and optional `fc-list :spacing=mono: family` hints)
/// into structured, deduplicated UI sans-serif, monospace, and Nerd Font collections.
pub fn parse_fc_list_fonts(
    all_family_stdout: &str,
    mono_family_stdout: Option<&str>,
) -> FontCatalogSnapshot {
    let mut mono_hints: HashSet<String> = HashSet::new();
    if let Some(mono_raw) = mono_family_stdout {
        for line in mono_raw.lines() {
            let primary = line.split(',').next().unwrap_or("").trim();
            if !primary.is_empty() && validate_font_family_name(primary).is_ok() {
                mono_hints.insert(primary.to_string());
            }
        }
    }

    let mut all_set: BTreeSet<String> = BTreeSet::new();
    let mut nerd_set: BTreeSet<String> = BTreeSet::new();
    let mut mono_set: BTreeSet<String> = BTreeSet::new();
    let mut ui_set: BTreeSet<String> = BTreeSet::new();

    for raw_line in all_family_stdout.lines() {
        let trimmed_line = raw_line.trim();
        if trimmed_line.is_empty() {
            continue;
        }
        let primary = trimmed_line.split(',').next().unwrap_or("").trim();
        if primary.is_empty() || validate_font_family_name(primary).is_err() {
            continue;
        }

        let family = primary.to_string();
        all_set.insert(family.clone());

        if line_mentions_nerd_font(trimmed_line) {
            nerd_set.insert(family.clone());
        }

        let lower = family.to_ascii_lowercase();
        let is_propo = lower.contains("propo");
        let is_mono = !is_propo
            && (is_mono_font_name(&family)
                || (mono_hints.contains(&family) && !is_symbol_or_emoji_font(&family)));

        if is_mono {
            mono_set.insert(family);
        } else {
            ui_set.insert(family);
        }
    }

    let mut all_fonts: Vec<String> = all_set.into_iter().collect();
    all_fonts.sort_by_key(|s| s.to_ascii_lowercase());

    let mut nerd_fonts: Vec<String> = nerd_set.into_iter().collect();
    nerd_fonts.sort_by_key(|s| s.to_ascii_lowercase());

    let mut mono_fonts: Vec<String> = mono_set.into_iter().collect();
    mono_fonts.sort_by_key(|s| s.to_ascii_lowercase());

    let mut ui_fonts: Vec<String> = ui_set.into_iter().collect();
    ui_fonts.sort_by_key(|s| {
        let tier = if is_symbol_or_emoji_font(s) {
            2_u8
        } else if is_secondary_script_noto(s) {
            1_u8
        } else {
            0_u8
        };
        (tier, s.to_ascii_lowercase())
    });

    FontCatalogSnapshot {
        fontconfig_available: true,
        ui_fonts,
        mono_fonts,
        all_fonts,
        has_nerd_font: !nerd_fonts.is_empty(),
        nerd_fonts,
    }
}

const MAX_COMMAND_OUTPUT_BYTES: usize = 1024 * 1024;

pub(super) async fn run_bounded_stdout(
    bin: &str,
    args: &[&str],
    scope: SessionEnvScope,
    timeout: Duration,
) -> Option<String> {
    let mut cmd = sanitized_tokio_command(bin, scope).ok()?;
    cmd.args(args);
    let out = run_command_output_bounded_async(cmd, timeout, MAX_COMMAND_OUTPUT_BYTES, bin)
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Probe installed UI & monospace font families via bounded `fc-list : family`.
/// Gracefully returns `fontconfig_available = false` when `fc-list` is absent.
pub async fn probe_font_catalog() -> FontCatalogSnapshot {
    let Some(all_stdout) = run_bounded_stdout(
        "fc-list",
        &[":", "family"],
        SessionEnvScope::Minimal,
        FC_LIST_TIMEOUT,
    )
    .await
    else {
        return FontCatalogSnapshot::default();
    };
    let mono_stdout = run_bounded_stdout(
        "fc-list",
        &[":spacing=mono:", "family"],
        SessionEnvScope::Minimal,
        FC_LIST_TIMEOUT,
    )
    .await;
    parse_fc_list_fonts(&all_stdout, mono_stdout.as_deref())
}

#[derive(Debug, Default)]
struct ParsedIconIndex {
    name: Option<String>,
    comment: Option<String>,
    has_directories: bool,
    hidden: bool,
}

fn parse_icon_theme_index(content: &str) -> Option<ParsedIconIndex> {
    let mut in_icon_section = false;
    let mut seen_icon_section = false;
    let mut parsed = ParsedIconIndex::default();

    for raw in content.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_icon_section = trimmed.eq_ignore_ascii_case("[Icon Theme]");
            if in_icon_section {
                seen_icon_section = true;
            }
            continue;
        }
        if !in_icon_section {
            continue;
        }
        let Some((raw_k, raw_v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = raw_k.trim();
        let val = raw_v.trim();
        if key == "Name" && parsed.name.is_none() {
            let clean = sanitize_appearance_text(val);
            if !clean.is_empty() {
                parsed.name = Some(clean);
            }
        } else if key == "Comment" && parsed.comment.is_none() {
            let clean = sanitize_appearance_text(val);
            if !clean.is_empty() {
                parsed.comment = Some(clean);
            }
        } else if key == "Directories" && !val.is_empty() {
            parsed.has_directories = true;
        } else if key == "Hidden" {
            parsed.hidden = val.eq_ignore_ascii_case("true");
        }
    }

    seen_icon_section.then_some(parsed)
}

/// Scan the provided icon theme root directories for installed XDG Icon Themes (`index.theme`
/// with non-empty `Directories=`) and Cursor Themes (`cursors/` subdirectory).
///
/// Earlier directories in `search_dirs` win on ID collisions (matching XDG basedir precedence).
pub fn scan_icon_and_cursor_themes_in(
    search_dirs: &[PathBuf],
) -> (Vec<IconThemeInfo>, Vec<CursorThemeInfo>) {
    let mut seen_icons: HashSet<String> = HashSet::new();
    let mut seen_cursors: HashSet<String> = HashSet::new();
    let mut icon_themes = Vec::new();
    let mut cursor_themes = Vec::new();

    for root in search_dirs {
        let Ok(rd) = fs::read_dir(root) else {
            continue;
        };
        for entry in rd.take(MAX_ICON_SCAN_ENTRIES_PER_DIR).flatten() {
            let entry_path = entry.path();
            if !entry_path.is_dir() {
                continue;
            }
            let Some(raw_id) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if validate_theme_id(&raw_id).is_err() {
                continue;
            }

            let index_path = entry_path.join("index.theme");
            // System/theme directories commonly ship symlinks, so keep `reject_symlink = false`.
            let parsed_index =
                crate::fs_safe::read_string_bounded_strict(&index_path, 512 * 1024, false)
                    .ok()
                    .and_then(|txt| parse_icon_theme_index(&txt));

            if let Some(ref idx) = parsed_index
                && idx.has_directories
                && seen_icons.insert(raw_id.clone())
            {
                icon_themes.push(IconThemeInfo {
                    id: raw_id.clone(),
                    display_name: idx.name.clone().unwrap_or_else(|| raw_id.clone()),
                    comment: idx.comment.clone(),
                    hidden: idx.hidden,
                    path: entry_path.clone(),
                });
            }

            if entry_path.join("cursors").is_dir() && seen_cursors.insert(raw_id.clone()) {
                cursor_themes.push(CursorThemeInfo {
                    id: raw_id.clone(),
                    display_name: parsed_index
                        .as_ref()
                        .and_then(|p| p.name.clone())
                        .unwrap_or_else(|| raw_id.clone()),
                    comment: parsed_index.and_then(|p| p.comment),
                    path: entry_path,
                });
            }
        }
    }

    icon_themes.sort_by(|a, b| {
        (
            a.hidden,
            a.display_name.to_ascii_lowercase(),
            a.id.to_ascii_lowercase(),
        )
            .cmp(&(
                b.hidden,
                b.display_name.to_ascii_lowercase(),
                b.id.to_ascii_lowercase(),
            ))
    });
    cursor_themes.sort_by(|a, b| {
        (
            a.display_name.to_ascii_lowercase(),
            a.id.to_ascii_lowercase(),
        )
            .cmp(&(
                b.display_name.to_ascii_lowercase(),
                b.id.to_ascii_lowercase(),
            ))
    });

    (icon_themes, cursor_themes)
}

/// Filter discovered icon themes down to user-selectable themes (`!hidden` or currently active),
/// gracefully falling back to non-`hicolor` themes if a minimal system only ships hidden ones.
pub fn visible_icon_themes<'a>(
    all: &'a [IconThemeInfo],
    active_id: Option<&str>,
) -> Vec<&'a IconThemeInfo> {
    let active = active_id.unwrap_or("").trim();
    let visible: Vec<&IconThemeInfo> = all
        .iter()
        .filter(|t| !t.hidden || (!active.is_empty() && t.id == active))
        .collect();
    if !visible.is_empty() {
        return visible;
    }
    all.iter()
        .filter(|t| !t.id.eq_ignore_ascii_case("hicolor"))
        .collect()
}

/// Discover installed XDG Icon & Cursor themes across standard XDG icon paths.
pub fn discover_icon_and_cursor_themes() -> (Vec<IconThemeInfo>, Vec<CursorThemeInfo>) {
    scan_icon_and_cursor_themes_in(&default_icon_search_dirs())
}
