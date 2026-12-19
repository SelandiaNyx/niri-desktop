//! Desktop font enumeration, XDG icon & cursor theme discovery, lossless GTK3/GTK4
//! `settings.ini` management, `gsettings` portal sync, and validated Niri `conf/input.kdl`
//! cursor governance.
//!
//! - **Owns**:
//!   1. Dynamic font family enumeration via bounded `fc-list : family` (plus `:spacing=mono:`
//!      hinting and Nerd Font detection, gracefully degrading when Fontconfig/`fc-list` is absent).
//!   2. Universal XDG icon & cursor theme discovery across `$XDG_DATA_HOME/icons`, `$HOME/.icons`,
//!      `$XDG_DATA_DIRS/icons`, and `/usr/share/icons` (`index.theme` with non-empty `Directories=`
//!      for icon themes; `cursors/` subdirectory for cursor themes; zero hardcoded theme names).
//!   3. Non-destructive GTK3/GTK4 `settings.ini` reader & atomic writer (`gtk-font-name`,
//!      `gtk-icon-theme-name`, `gtk-cursor-theme-name`, `gtk-cursor-theme-size`) preserving all
//!      unrelated keys, comments, and sections while rejecting symlinks on write.
//!   4. Safe live application of UI fonts, monospace fonts, icon themes, and cursor theme/size
//!      across GTK3/GTK4 `settings.ini`, best-effort `gsettings` (`org.gnome.desktop.interface`),
//!      and Niri `conf/input.kdl` (surgically patched and gated via `niri validate -c`).
//! - **Does NOT own**: Cross-ecosystem color palette generation (`selandia-design::writers`),
//!   keyboard/mouse/touchpad layout rules (`system_ops::kdl_and_prefs`), or GTK UI widgets.
//! - **Fault-isolation & universal Arch rules**: Never hardcodes usernames, font families, or
//!   theme names; never panics when `fc-list`, `gsettings`, or `niri` is missing; never mutates
//!   unrelated user settings in `settings.ini` or `conf/input.kdl`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::niri::{NiriAction, NiriClient, atomic_write_kdl_validated};
use crate::system_ops::{
    AppearanceConfigFile, InputSettingsKdl, SystemOpsError, atomic_write_file, command_in_path,
};

const FC_LIST_TIMEOUT: Duration = Duration::from_secs(4);
const GSETTINGS_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_ICON_SCAN_ENTRIES_PER_DIR: usize = 512;

/// Fontconfig-discovered font families partitioned into UI proportional, monospace, and Nerd Fonts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontCatalogSnapshot {
    pub fontconfig_available: bool,
    pub ui_fonts: Vec<String>,
    pub mono_fonts: Vec<String>,
    pub all_fonts: Vec<String>,
    pub nerd_fonts: Vec<String>,
    pub has_nerd_font: bool,
}

/// Discovered XDG icon theme directory (`index.theme` with non-empty `Directories=`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconThemeInfo {
    pub id: String,
    pub display_name: String,
    pub comment: Option<String>,
    pub hidden: bool,
    pub path: PathBuf,
}

/// Discovered XDG/XCursor theme directory containing a `cursors/` subdirectory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorThemeInfo {
    pub id: String,
    pub display_name: String,
    pub comment: Option<String>,
    pub path: PathBuf,
}

/// Managed appearance keys parsed from `gtk-3.0/settings.ini` or `gtk-4.0/settings.ini`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GtkAppearanceSettings {
    pub font_name: Option<String>,
    pub icon_theme_name: Option<String>,
    pub cursor_theme_name: Option<String>,
    pub cursor_theme_size: Option<u32>,
}

/// Complete read-only desktop appearance snapshot (fonts, icon/cursor themes, GTK & Niri active values).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppearanceSnapshot {
    pub fonts: FontCatalogSnapshot,
    pub icon_themes: Vec<IconThemeInfo>,
    pub cursor_themes: Vec<CursorThemeInfo>,
    pub gtk3_settings: GtkAppearanceSettings,
    pub gtk4_settings: GtkAppearanceSettings,
    pub effective_ui_font_family: String,
    pub effective_ui_font_size_pt: u32,
    pub effective_mono_font_family: String,
    pub effective_mono_font_size_pt: u32,
    pub effective_icon_theme: String,
    pub effective_cursor_theme: String,
    pub effective_cursor_size: u32,
    pub gsettings_available: bool,
    pub gsettings_monospace_font: Option<String>,
}

/// Per-target outcome returned after applying a font, icon theme, or cursor setting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopAppearanceApplyOutcome {
    pub gtk3_updated: bool,
    pub gtk4_updated: bool,
    pub gsettings_updated: bool,
    pub niri_input_kdl_updated: bool,
    pub warnings: Vec<String>,
}

// ============================================================================
// Validation & Path Resolution
// ============================================================================

/// Validate a font family name before persisting to GTK `settings.ini`, `gsettings`, or JSON.
pub fn validate_font_family_name(raw: &str) -> Result<String, SystemOpsError> {
    let clean = raw.trim();
    if clean.is_empty() || clean.len() > 128 {
        return Err(SystemOpsError::Validation(
            "font family name must be 1..=128 characters".into(),
        ));
    }
    if clean.chars().any(|c| {
        c.is_control() || matches!(c, '[' | ']' | '=' | '"' | ';' | '\\' | '{' | '}')
    }) {
        return Err(SystemOpsError::Validation(
            "font family name contains disallowed control or delimiter characters".into(),
        ));
    }
    Ok(clean.to_string())
}

/// Validate a desktop icon or cursor theme directory identifier.
pub fn validate_theme_id(raw: &str) -> Result<String, SystemOpsError> {
    let clean = raw.trim();
    if clean.is_empty() || clean.len() > 128 {
        return Err(SystemOpsError::Validation(
            "theme name must be 1..=128 characters".into(),
        ));
    }
    if clean.contains("..")
        || clean.starts_with('.')
        || clean.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | '"' | '{' | '}' | ';' | '=' | '[' | ']')
        })
    {
        return Err(SystemOpsError::Validation(
            "theme name contains invalid path or delimiter characters".into(),
        ));
    }
    Ok(clean.to_string())
}

/// Validate UI / monospace font size in points (`6..=48`).
pub fn validate_font_size_pt(size_pt: u32) -> Result<u32, SystemOpsError> {
    if !(6..=48).contains(&size_pt) {
        return Err(SystemOpsError::Validation(
            "font size must be in 6..=48 pt".into(),
        ));
    }
    Ok(size_pt)
}

/// Validate XCursor size in pixels (`16..=96`, matching `InputSettingsKdl::validate_ranges`).
pub fn validate_cursor_size(size: u32) -> Result<u32, SystemOpsError> {
    if !(16..=96).contains(&size) {
        return Err(SystemOpsError::Validation(
            "cursor size must be in 16..=96 px".into(),
        ));
    }
    Ok(size)
}

fn resolve_xdg_config_home() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
}

fn resolve_xdg_data_home() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
}

/// Return `(gtk3_settings_ini, gtk4_settings_ini)` resolved strictly from XDG env vars.
pub fn default_gtk_settings_paths() -> Option<(PathBuf, PathBuf)> {
    let cfg = resolve_xdg_config_home()?;
    Some((
        cfg.join("gtk-3.0/settings.ini"),
        cfg.join("gtk-4.0/settings.ini"),
    ))
}

/// Return deduplicated XDG icon/cursor search directories in priority order
/// (`$XDG_DATA_HOME/icons`, `$HOME/.icons`, `$XDG_DATA_DIRS/icons`, `/usr/share/icons`).
pub fn default_icon_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !dirs.iter().any(|existing| existing == &p) {
            dirs.push(p);
        }
    };

    if let Some(data_home) = resolve_xdg_data_home() {
        push_unique(data_home.join("icons"));
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        push_unique(PathBuf::from(home).join(".icons"));
    }

    let xdg_data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .map(|v| env::split_paths(&v).collect::<Vec<_>>())
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        });
    for base in xdg_data_dirs {
        if base.is_absolute() {
            push_unique(base.join("icons"));
        }
    }
    push_unique(PathBuf::from("/usr/share/icons"));
    dirs
}

// ============================================================================
// 1. Font Enumeration & Classification (`fc-list : family`)
// ============================================================================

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

async fn run_bounded_stdout(bin: &str, args: &[&str], timeout: Duration) -> Option<String> {
    if !command_in_path(bin) {
        return None;
    }
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(timeout, cmd.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Probe installed UI & monospace font families via bounded `fc-list : family`.
/// Gracefully returns `fontconfig_available = false` when `fc-list` is absent.
pub async fn probe_font_catalog() -> FontCatalogSnapshot {
    let Some(all_stdout) = run_bounded_stdout("fc-list", &[":", "family"], FC_LIST_TIMEOUT).await
    else {
        return FontCatalogSnapshot::default();
    };
    let mono_stdout =
        run_bounded_stdout("fc-list", &[":spacing=mono:", "family"], FC_LIST_TIMEOUT).await;
    parse_fc_list_fonts(&all_stdout, mono_stdout.as_deref())
}

// ============================================================================
// 2. XDG Icon & Cursor Theme Discovery
// ============================================================================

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
        if key == "Name" && !val.is_empty() && parsed.name.is_none() {
            parsed.name = Some(val.to_string());
        } else if key == "Comment" && !val.is_empty() && parsed.comment.is_none() {
            parsed.comment = Some(val.to_string());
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
            let parsed_index = if index_path.is_file() {
                fs::read_to_string(&index_path)
                    .ok()
                    .and_then(|txt| parse_icon_theme_index(&txt))
            } else {
                None
            };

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
        (a.hidden, a.display_name.to_ascii_lowercase(), a.id.to_ascii_lowercase()).cmp(&(
            b.hidden,
            b.display_name.to_ascii_lowercase(),
            b.id.to_ascii_lowercase(),
        ))
    });
    cursor_themes.sort_by(|a, b| {
        (a.display_name.to_ascii_lowercase(), a.id.to_ascii_lowercase()).cmp(&(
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

// ============================================================================
// 3. Lossless GTK3 / GTK4 `settings.ini` Reader & Non-Destructive Writer
// ============================================================================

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
        let val = raw_v.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "gtk-font-name" => out.font_name = Some(val.to_string()),
            "gtk-icon-theme-name" => out.icon_theme_name = Some(val.to_string()),
            "gtk-cursor-theme-name" => out.cursor_theme_name = Some(val.to_string()),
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
        if !kt.is_empty() && !vt.is_empty() {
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
    reject_if_symlink(path)?;
    let existing = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Some(fs::read_to_string(path)?),
        Ok(_) => None,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    let rendered = patch_gtk_settings_ini(existing.as_deref(), updates);
    atomic_write_file(path, rendered.as_bytes(), 0o644)?;
    Ok(())
}

pub fn read_gtk_settings_ini_at(path: &Path) -> GtkAppearanceSettings {
    fs::read_to_string(path)
        .map(|s| parse_gtk_settings_ini(&s))
        .unwrap_or_default()
}

// ============================================================================
// 4. Niri `conf/input.kdl` Cursor Patcher & Safe Live Apply
// ============================================================================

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

async fn set_gnome_interface_gsetting(key: &str, value: &str) -> bool {
    if !command_in_path("gsettings") {
        return false;
    }
    let mut cmd = Command::new("gsettings");
    cmd.args(["set", "org.gnome.desktop.interface", key, value])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(GSETTINGS_TIMEOUT, cmd.status())
        .await
        .ok()
        .and_then(|r| r.ok())
        .is_some_and(|st| st.success())
}

async fn get_gnome_interface_gsetting(key: &str) -> Option<String> {
    let raw = run_bounded_stdout(
        "gsettings",
        &["get", "org.gnome.desktop.interface", key],
        GSETTINGS_TIMEOUT,
    )
    .await?;
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(trimmed)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

/// Probe fonts, XDG icon/cursor themes, GTK3/GTK4 `settings.ini`, `gsettings`, and Niri
/// `conf/input.kdl` into a single consistent [`DesktopAppearanceSnapshot`].
pub async fn probe_desktop_appearance_snapshot(niri_dir: &Path) -> DesktopAppearanceSnapshot {
    let input_kdl_path = niri_dir.join("conf/input.kdl");
    let gtk_paths = default_gtk_settings_paths();
    let app_cfg_path = AppearanceConfigFile::default_path();

    let (fonts, (icon_themes, cursor_themes), gtk3_settings, gtk4_settings, input_kdl_opt, app_cfg) =
        tokio::join!(
            probe_font_catalog(),
            async {
                tokio::task::spawn_blocking(discover_icon_and_cursor_themes)
                    .await
                    .unwrap_or_default()
            },
            async {
                gtk_paths
                    .as_ref()
                    .map(|(g3, _)| read_gtk_settings_ini_at(g3))
                    .unwrap_or_default()
            },
            async {
                gtk_paths
                    .as_ref()
                    .map(|(_, g4)| read_gtk_settings_ini_at(g4))
                    .unwrap_or_default()
            },
            async {
                if input_kdl_path.is_file() {
                    InputSettingsKdl::load_from(&input_kdl_path).ok()
                } else {
                    None
                }
            },
            async { AppearanceConfigFile::load_from(&app_cfg_path) },
        );

    let gsettings_available = command_in_path("gsettings");
    let (gs_font, gs_mono, gs_icon, gs_cursor, gs_cursor_sz) = if gsettings_available {
        tokio::join!(
            get_gnome_interface_gsetting("font-name"),
            get_gnome_interface_gsetting("monospace-font-name"),
            get_gnome_interface_gsetting("icon-theme"),
            get_gnome_interface_gsetting("cursor-theme"),
            get_gnome_interface_gsetting("cursor-size"),
        )
    } else {
        (None, None, None, None, None)
    };

    let (gtk_ui_family, gtk_ui_size) = gtk4_settings
        .font_name
        .as_deref()
        .or(gtk3_settings.font_name.as_deref())
        .or(gs_font.as_deref())
        .map(split_gtk_font_name)
        .unwrap_or_default();

    let effective_ui_font_family = if !gtk_ui_family.is_empty() {
        gtk_ui_family
    } else if !app_cfg.font.trim().is_empty()
        && fonts.ui_fonts.iter().any(|f| f == app_cfg.font.trim())
    {
        app_cfg.font.trim().to_string()
    } else {
        fonts.ui_fonts.first().cloned().unwrap_or_default()
    };
    let effective_ui_font_size_pt = gtk_ui_size.unwrap_or(10).clamp(6, 48);

    let (gs_mono_family, gs_mono_size) = gs_mono
        .as_deref()
        .map(split_gtk_font_name)
        .unwrap_or_default();
    let effective_mono_font_family = if !gs_mono_family.is_empty() {
        gs_mono_family
    } else if !app_cfg.mono_font.trim().is_empty()
        && fonts.mono_fonts.iter().any(|f| f == app_cfg.mono_font.trim())
    {
        app_cfg.mono_font.trim().to_string()
    } else {
        fonts.mono_fonts.first().cloned().unwrap_or_default()
    };
    let effective_mono_font_size_pt = gs_mono_size
        .unwrap_or_else(|| (app_cfg.mono_size.round() as u32).clamp(6, 48))
        .clamp(6, 48);

    let visible_icons = visible_icon_themes(&icon_themes, None);
    let effective_icon_theme = gtk4_settings
        .icon_theme_name
        .as_deref()
        .or(gtk3_settings.icon_theme_name.as_deref())
        .or(gs_icon.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| visible_icons.first().map(|t| t.id.clone()))
        .unwrap_or_default();

    let effective_cursor_theme = input_kdl_opt
        .as_ref()
        .map(|k| k.xcursor_theme.trim())
        .filter(|s| !s.is_empty())
        .or(gtk4_settings.cursor_theme_name.as_deref())
        .or(gtk3_settings.cursor_theme_name.as_deref())
        .or(gs_cursor.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| cursor_themes.first().map(|t| t.id.clone()))
        .unwrap_or_default();

    let effective_cursor_size = input_kdl_opt
        .as_ref()
        .map(|k| k.xcursor_size)
        .or(gtk4_settings.cursor_theme_size)
        .or(gtk3_settings.cursor_theme_size)
        .or_else(|| gs_cursor_sz.as_deref().and_then(|s| s.parse::<u32>().ok()))
        .unwrap_or(24)
        .clamp(16, 96);

    DesktopAppearanceSnapshot {
        fonts,
        icon_themes,
        cursor_themes,
        gtk3_settings,
        gtk4_settings,
        effective_ui_font_family,
        effective_ui_font_size_pt,
        effective_mono_font_family,
        effective_mono_font_size_pt,
        effective_icon_theme,
        effective_cursor_theme,
        effective_cursor_size,
        gsettings_available,
        gsettings_monospace_font: gs_mono,
    }
}

/// Apply UI sans-serif font family & size across GTK3/GTK4 `settings.ini`, `gsettings`, and
/// `appearance.json` (`font` key only, preserving `font_size` baseline).
pub async fn apply_ui_font(
    family: &str,
    size_pt: u32,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let font_spec = format_gtk_font_name(family, size_pt)?;
    let clean_family = validate_font_family_name(family)?;
    let (gtk3_path, gtk4_path) = default_gtk_settings_paths().ok_or_else(|| {
        SystemOpsError::Validation("unable to resolve XDG_CONFIG_HOME / HOME".into())
    })?;

    let mut outcome = DesktopAppearanceApplyOutcome::default();
    let updates = [("gtk-font-name", font_spec.as_str())];
    write_gtk_settings_ini_at(&gtk3_path, &updates)?;
    outcome.gtk3_updated = true;
    write_gtk_settings_ini_at(&gtk4_path, &updates)?;
    outcome.gtk4_updated = true;

    let valid_pt = validate_font_size_pt(size_pt)?;
    let app_path = AppearanceConfigFile::default_path();
    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
    app_cfg.font = clean_family;
    app_cfg.font_size = f64::from(valid_pt);
    let _ = app_cfg.save_to(&app_path);

    outcome.gsettings_updated = set_gnome_interface_gsetting("font-name", &font_spec).await;
    Ok(outcome)
}

/// Apply monospace font family & size via `gsettings monospace-font-name` and `appearance.json`.
pub async fn apply_mono_font(
    family: &str,
    size_pt: u32,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let font_spec = format_gtk_font_name(family, size_pt)?;
    let clean_family = validate_font_family_name(family)?;
    let valid_pt = validate_font_size_pt(size_pt)?;

    let app_path = AppearanceConfigFile::default_path();
    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
    app_cfg.mono_font = clean_family;
    app_cfg.mono_size = f64::from(valid_pt);
    app_cfg.save_to(&app_path)?;

    Ok(DesktopAppearanceApplyOutcome {
        gsettings_updated: set_gnome_interface_gsetting("monospace-font-name", &font_spec).await,
        ..Default::default()
    })
}

/// Apply XDG Icon Theme across GTK3/GTK4 `settings.ini` and best-effort `gsettings`.
pub async fn apply_icon_theme(
    theme_id: &str,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let clean_id = validate_theme_id(theme_id)?;
    let (gtk3_path, gtk4_path) = default_gtk_settings_paths().ok_or_else(|| {
        SystemOpsError::Validation("unable to resolve XDG_CONFIG_HOME / HOME".into())
    })?;

    let mut outcome = DesktopAppearanceApplyOutcome::default();
    let updates = [("gtk-icon-theme-name", clean_id.as_str())];
    write_gtk_settings_ini_at(&gtk3_path, &updates)?;
    outcome.gtk3_updated = true;
    write_gtk_settings_ini_at(&gtk4_path, &updates)?;
    outcome.gtk4_updated = true;

    // Persist chosen icon theme in `appearance.json` so subsequent `write_cross_app_themes`
    // theme/polarity syncs and `selandia-shell` boots preserve the user's icon theme instead of
    // clobbering it back to hardcoded `Papirus-Dark`/`Papirus-Light`.
    let app_path = AppearanceConfigFile::default_path();
    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
    app_cfg.icon_theme = Some(clean_id.clone());
    let _ = app_cfg.save_to(&app_path);

    outcome.gsettings_updated = set_gnome_interface_gsetting("icon-theme", &clean_id).await;
    Ok(outcome)
}

/// Apply Cursor Theme & Size across GTK3/GTK4 `settings.ini`, best-effort `gsettings`, and
/// Niri `conf/input.kdl` (gated by `niri validate -c` + live `LoadConfigFile` reload).
pub async fn apply_cursor_theme_and_size(
    theme_id: &str,
    cursor_size: u32,
    niri_root_config: &Path,
    niri_client: Option<&NiriClient>,
) -> Result<DesktopAppearanceApplyOutcome, SystemOpsError> {
    let clean_id = validate_theme_id(theme_id)?;
    let valid_size = validate_cursor_size(cursor_size)?;
    let size_str = valid_size.to_string();

    let (gtk3_path, gtk4_path) = default_gtk_settings_paths().ok_or_else(|| {
        SystemOpsError::Validation("unable to resolve XDG_CONFIG_HOME / HOME".into())
    })?;

    let mut outcome = DesktopAppearanceApplyOutcome::default();
    let updates = [
        ("gtk-cursor-theme-name", clean_id.as_str()),
        ("gtk-cursor-theme-size", size_str.as_str()),
    ];
    write_gtk_settings_ini_at(&gtk3_path, &updates)?;
    outcome.gtk3_updated = true;
    write_gtk_settings_ini_at(&gtk4_path, &updates)?;
    outcome.gtk4_updated = true;

    let gs_theme_ok = set_gnome_interface_gsetting("cursor-theme", &clean_id).await;
    let gs_size_ok = set_gnome_interface_gsetting("cursor-size", &size_str).await;
    outcome.gsettings_updated = gs_theme_ok || gs_size_ok;

    let input_kdl_path = niri_root_config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("conf/input.kdl");
    let existing_kdl = if input_kdl_path.is_file() {
        Some(fs::read_to_string(&input_kdl_path)?)
    } else {
        None
    };
    let rendered_kdl = patch_input_kdl_cursor(existing_kdl.as_deref(), &clean_id, valid_size)?;

    if command_in_path("niri") {
        atomic_write_kdl_validated(niri_root_config, &input_kdl_path, &rendered_kdl).await?;
        outcome.niri_input_kdl_updated = true;
        if let Some(client) = niri_client {
            let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
        }
    } else {
        outcome
            .warnings
            .push("niri binary unavailable; skipped conf/input.kdl validation write".into());
    }

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_sandbox(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "selandia-desktop-app-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_fc_list_fonts_classifies_ui_mono_and_nerd_fonts() {
        let all_raw = "\
Adwaita Sans
Noto Sans CJK SC,Noto Sans CJK SC Medium
Noto Sans Anatolian Hieroglyphs
JetBrainsMono Nerd Font,JetBrainsMono NF
JetBrainsMono Nerd Font Mono,JetBrainsMono NFM
JetBrainsMono Nerd Font Propo,JetBrainsMono NFP
Adwaita Mono
Noto Color Emoji
Inter,Inter Variable
";
        let mono_raw = "\
Adwaita Mono
JetBrainsMono Nerd Font
JetBrainsMono Nerd Font Mono
Noto Color Emoji
";
        let snap = parse_fc_list_fonts(all_raw, Some(mono_raw));
        assert!(snap.fontconfig_available);
        assert!(snap.has_nerd_font);
        assert_eq!(
            snap.nerd_fonts,
            vec![
                "JetBrainsMono Nerd Font",
                "JetBrainsMono Nerd Font Mono",
                "JetBrainsMono Nerd Font Propo",
            ]
        );
        assert!(snap.mono_fonts.contains(&"Adwaita Mono".to_string()));
        assert!(snap.mono_fonts.contains(&"JetBrainsMono Nerd Font".to_string()));
        assert!(!snap.mono_fonts.contains(&"JetBrainsMono Nerd Font Propo".to_string()));
        assert!(!snap.mono_fonts.contains(&"Noto Color Emoji".to_string()));

        assert!(snap.ui_fonts.contains(&"Adwaita Sans".to_string()));
        assert!(snap.ui_fonts.contains(&"Inter".to_string()));
        assert!(snap.ui_fonts.contains(&"Noto Sans CJK SC".to_string()));
        assert!(snap.ui_fonts.contains(&"JetBrainsMono Nerd Font Propo".to_string()));
        // Primary UI fonts must sort ahead of secondary script-specific Noto fonts and emoji fonts.
        let pos_inter = snap.ui_fonts.iter().position(|f| f == "Inter").unwrap();
        let pos_cjk = snap
            .ui_fonts
            .iter()
            .position(|f| f == "Noto Sans CJK SC")
            .unwrap();
        let pos_anatolian = snap
            .ui_fonts
            .iter()
            .position(|f| f == "Noto Sans Anatolian Hieroglyphs")
            .unwrap();
        let pos_emoji = snap
            .ui_fonts
            .iter()
            .position(|f| f == "Noto Color Emoji")
            .unwrap();
        assert!(pos_inter < pos_anatolian);
        assert!(pos_cjk < pos_anatolian);
        assert!(pos_anatolian < pos_emoji);
    }

    #[test]
    fn parse_fc_list_fonts_without_mono_hint_still_detects_mono_and_no_nerd_font() {
        let raw = "Fira Sans\nFira Code\nDejaVu Sans Mono\nNoto Sans\n";
        let snap = parse_fc_list_fonts(raw, None);
        assert!(!snap.has_nerd_font);
        assert!(snap.nerd_fonts.is_empty());
        assert_eq!(snap.mono_fonts, vec!["DejaVu Sans Mono", "Fira Code"]);
        assert_eq!(snap.ui_fonts, vec!["Fira Sans", "Noto Sans"]);
    }

    #[test]
    fn scan_icon_and_cursor_themes_respects_xdg_priority_and_filters_incomplete_dirs() {
        let root = make_temp_sandbox("themes");
        let user_icons = root.join("user_data/icons");
        let sys_icons = root.join("sys_data/icons");

        // User-level icon + cursor theme overrides system one with same ID
        fs::create_dir_all(user_icons.join("StudioIcons/16x16/apps")).unwrap();
        fs::write(
            user_icons.join("StudioIcons/index.theme"),
            "[Icon Theme]\nName=Studio User Icons\nComment=Override\nDirectories=16x16/apps\n",
        )
        .unwrap();
        fs::create_dir_all(sys_icons.join("StudioIcons/16x16/apps")).unwrap();
        fs::write(
            sys_icons.join("StudioIcons/index.theme"),
            "[Icon Theme]\nName=Studio System Icons\nDirectories=16x16/apps\n",
        )
        .unwrap();

        // Hidden fallback icon theme (`hicolor`)
        fs::create_dir_all(sys_icons.join("hicolor")).unwrap();
        fs::write(
            sys_icons.join("hicolor/index.theme"),
            "[Icon Theme]\nName=Hicolor\nHidden=true\nDirectories=16x16/apps\n",
        )
        .unwrap();

        // Cursor-only theme (`cursors/` present, no `Directories=` in `index.theme`)
        fs::create_dir_all(user_icons.join("StudioCursor/cursors")).unwrap();
        fs::write(
            user_icons.join("StudioCursor/index.theme"),
            "[Icon Theme]\nName=Studio Cursor\nComment=Crisp pointer\n",
        )
        .unwrap();

        // Incomplete theme (e.g. `default` with only `Inherits=`) -> neither icon nor cursor
        fs::create_dir_all(sys_icons.join("default")).unwrap();
        fs::write(
            sys_icons.join("default/index.theme"),
            "[Icon Theme]\nInherits=StudioIcons\n",
        )
        .unwrap();

        let (icons, cursors) =
            scan_icon_and_cursor_themes_in(&[user_icons.clone(), sys_icons.clone()]);
        assert_eq!(icons.len(), 2);
        let studio = icons.iter().find(|t| t.id == "StudioIcons").unwrap();
        assert_eq!(studio.display_name, "Studio User Icons");
        assert_eq!(studio.path, user_icons.join("StudioIcons"));
        assert!(!studio.hidden);

        let visible = visible_icon_themes(&icons, None);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "StudioIcons");

        assert_eq!(cursors.len(), 1);
        assert_eq!(cursors[0].id, "StudioCursor");
        assert_eq!(cursors[0].display_name, "Studio Cursor");
        assert_eq!(cursors[0].comment.as_deref(), Some("Crisp pointer"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gtk_settings_ini_roundtrip_preserves_unrelated_keys_and_rejects_symlinks() {
        let root = make_temp_sandbox("gtk-ini");
        let ini_path = root.join("gtk-4.0/settings.ini");
        fs::create_dir_all(ini_path.parent().unwrap()).unwrap();
        let initial = "\
# User custom GTK4 config
[Settings]
gtk-cursor-blink=true
gtk-cursor-blink-time=1000
gtk-decoration-layout=icon:minimize,maximize,close
gtk-font-name=Old Font 9
gtk-icon-theme-name=OldIcons
gtk-theme-name=CustomUserTheme

[OtherSection]
custom-flag=keep-me
";
        fs::write(&ini_path, initial).unwrap();

        write_gtk_settings_ini_at(
            &ini_path,
            &[
                ("gtk-font-name", "Inter 11"),
                ("gtk-cursor-theme-name", "Breeze_Snow"),
                ("gtk-cursor-theme-size", "32"),
            ],
        )
        .unwrap();

        let after = fs::read_to_string(&ini_path).unwrap();
        assert!(after.contains("# User custom GTK4 config"));
        assert!(after.contains("gtk-cursor-blink=true"));
        assert!(after.contains("gtk-decoration-layout=icon:minimize,maximize,close"));
        assert!(after.contains("gtk-theme-name=CustomUserTheme"));
        assert!(after.contains("gtk-icon-theme-name=OldIcons"));
        assert!(after.contains("[OtherSection]\ncustom-flag=keep-me"));
        assert!(after.contains("gtk-font-name=Inter 11"));
        assert!(after.contains("gtk-cursor-theme-name=Breeze_Snow"));
        assert!(after.contains("gtk-cursor-theme-size=32"));

        let parsed = parse_gtk_settings_ini(&after);
        assert_eq!(parsed.font_name.as_deref(), Some("Inter 11"));
        assert_eq!(parsed.icon_theme_name.as_deref(), Some("OldIcons"));
        assert_eq!(parsed.cursor_theme_name.as_deref(), Some("Breeze_Snow"));
        assert_eq!(parsed.cursor_theme_size, Some(32));

        // Symlink rejection guard
        let sym_target = root.join("real.ini");
        fs::write(&sym_target, "[Settings]\n").unwrap();
        let sym_path = root.join("gtk-3.0-link.ini");
        symlink(&sym_target, &sym_path).unwrap();
        let err = write_gtk_settings_ini_at(&sym_path, &[("gtk-font-name", "Inter 10")])
            .unwrap_err();
        assert!(matches!(err, SystemOpsError::PermissionDenied(_)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn split_gtk_font_name_handles_multiword_and_numeric_families() {
        assert_eq!(
            split_gtk_font_name("Noto Sans CJK SC 10.5"),
            ("Noto Sans CJK SC".to_string(), Some(11))
        );
        assert_eq!(
            split_gtk_font_name("JetBrainsMono Nerd Font 12"),
            ("JetBrainsMono Nerd Font".to_string(), Some(12))
        );
        assert_eq!(
            split_gtk_font_name("0xProto Nerd Font"),
            ("0xProto Nerd Font".to_string(), None)
        );
    }

    #[test]
    fn patch_input_kdl_cursor_preserves_input_rules_and_comments_and_roundtrips() {
        let existing = "\
// User comment preserved
input {
    keyboard {
        xkb { layout \"us\"; }
        repeat-delay 250
        repeat-rate 40
        numlock
    }
    mouse { accel-profile \"flat\"; }
    workspace-auto-back-and-forth
}

cursor {
    xcursor-theme \"OldCursor\"
    xcursor-size 24
    // Keep cursor hide preference
    hide-when-typing
    hide-after-inactive-ms 3000
}

gestures {
    hot-corners { off; }
}
";
        let patched = patch_input_kdl_cursor(Some(existing), "NewCursor", 32).unwrap();
        assert!(patched.contains("// User comment preserved"));
        assert!(patched.contains("// Keep cursor hide preference"));
        assert!(patched.contains("hide-when-typing"));
        assert!(patched.contains("hide-after-inactive-ms 3000"));
        assert!(patched.contains("xcursor-theme \"NewCursor\""));
        assert!(patched.contains("xcursor-size 32"));

        let parsed = InputSettingsKdl::parse_kdl(&patched);
        assert_eq!(parsed.xcursor_theme, "NewCursor");
        assert_eq!(parsed.xcursor_size, 32);
        assert!(parsed.numlock);
        assert!(parsed.cursor_hide_when_typing);
        assert_eq!(parsed.cursor_hide_after_inactive_ms, Some(3000));

        // Single-line cursor block & missing cursor block cases
        let single_line = "\
input {
    keyboard {
        xkb { layout \"de\"; }
    }
}
cursor { xcursor-theme \"A\"; xcursor-size 20; hide-when-typing; }
";
        let patched_single = patch_input_kdl_cursor(Some(single_line), "B", 48).unwrap();
        let parsed_single = InputSettingsKdl::parse_kdl(&patched_single);
        assert_eq!(parsed_single.xcursor_theme, "B");
        assert_eq!(parsed_single.xcursor_size, 48);
        assert_eq!(parsed_single.xkb_layout, "de");
        assert!(parsed_single.cursor_hide_when_typing);

        let no_cursor = "\
input {
    keyboard {
        xkb { layout \"gb\"; }
    }
}
";
        let patched_added = patch_input_kdl_cursor(Some(no_cursor), "AddedTheme", 28).unwrap();
        let parsed_added = InputSettingsKdl::parse_kdl(&patched_added);
        assert_eq!(parsed_added.xcursor_theme, "AddedTheme");
        assert_eq!(parsed_added.xcursor_size, 28);
        assert_eq!(parsed_added.xkb_layout, "gb");
    }

    #[test]
    fn validation_rejects_unsafe_fonts_themes_and_out_of_range_sizes() {
        assert!(validate_font_family_name("").is_err());
        assert!(validate_font_family_name("Bad\nFont").is_err());
        assert!(validate_font_family_name("Bad=Font").is_err());
        assert!(validate_theme_id("../escape").is_err());
        assert!(validate_theme_id("bad/name").is_err());
        assert!(validate_theme_id("bad\"quote").is_err());
        assert!(validate_cursor_size(8).is_err());
        assert!(validate_cursor_size(128).is_err());
        assert!(validate_font_size_pt(4).is_err());
        assert!(validate_font_size_pt(72).is_err());
        assert!(patch_input_kdl_cursor(None, "Bad\"Theme", 24).is_err());
        assert!(patch_input_kdl_cursor(None, "ValidTheme", 120).is_err());
    }
}
