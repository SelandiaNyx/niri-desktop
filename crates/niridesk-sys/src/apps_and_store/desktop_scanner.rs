//! XDG `.desktop` application directory discovery, bounded filesystem walker, Freedesktop INI
//! parser, and `Exec=` field-code tokenizer.
//!
//! - **What this file owns**: `DesktopAppEntry`, `xdg_application_dirs`, `scan_desktop_apps`,
//!   `scan_desktop_apps_in`, `parse_desktop_entry_str`, and `parse_xdg_exec_argv`.
//! - **Explicitly does NOT own**: Frecency/fuzzy ranking (`frecency_rank.rs`), GPU/CPU process
//!   spawning (`launch_spec.rs`), or `.desktop` autostart toggling (`autostart.rs`).
//! - **Safety & isolation invariants**: Bounds individual `.desktop` reads to `256 KiB`, limits
//!   directory traversal depth to `4`, tracks canonicalized directories in `visited_dirs` to break
//!   symlink cycles, ignores broken symlinks, and stops INI parsing before `[Desktop Action ...]`
//!   sections so secondary actions never overwrite primary `Name=` / `Exec=` keys.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{executable_in_path, is_executable_regular_file};

pub(super) const MAX_DESKTOP_SCAN_DEPTH: usize = 4;
pub(super) const MAX_DESKTOP_FILE_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppEntry {
    /// E.g. `"Alacritty.desktop"` or `"org.gnome.Nautilus.desktop"`.
    pub desktop_id: String,
    pub desktop_path: PathBuf,
    pub name_en: String,
    pub name_zh: Option<String>,
    pub generic_name: Option<String>,
    pub comment_en: Option<String>,
    pub comment_zh: Option<String>,
    pub icon: Option<String>,
    pub exec_raw: String,
    pub exec_argv: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub terminal: bool,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub startup_wm_class: Option<String>,
    pub prefers_dgpu: bool,
}

impl DesktopAppEntry {
    /// Return localized display title according to active `ui_language` (`"zh_CN"` vs `"en_US"`).
    pub fn localized_name(&self, locale: &str) -> &str {
        if locale.starts_with("zh")
            && let Some(ref zh) = self.name_zh
            && !zh.is_empty()
        {
            return zh.as_str();
        }
        &self.name_en
    }

    pub fn localized_comment(&self, locale: &str) -> Option<&str> {
        if locale.starts_with("zh")
            && let Some(ref zh) = self.comment_zh
            && !zh.is_empty()
        {
            return Some(zh.as_str());
        }
        self.comment_en
            .as_deref()
            .or(self.generic_name.as_deref())
    }
}

/// Discover standard XDG `.desktop` search directories in override priority order
/// (`~/.local/share/applications` -> Flatpak exports -> `/usr/local/share/applications` -> `/usr/share/applications`).
pub fn xdg_application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Some(data_home) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(data_home);
        dirs.push(base.join("applications"));
        dirs.push(base.join("flatpak/exports/share/applications"));
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(home).join(".local/share");
        dirs.push(base.join("applications"));
        dirs.push(base.join("flatpak/exports/share/applications"));
    }

    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));

    if let Some(data_dirs) = env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty()) {
        for raw in env::split_paths(&data_dirs) {
            let candidate = raw.join("applications");
            if !dirs.contains(&candidate) {
                dirs.push(candidate);
            }
        }
    } else {
        for fallback in [
            "/usr/local/share/applications",
            "/usr/share/applications",
        ] {
            let p = PathBuf::from(fallback);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }

    dirs
}

/// Scan all XDG application directories, deduplicating by `desktop_id` with user overrides winning.
pub fn scan_desktop_apps() -> Vec<DesktopAppEntry> {
    scan_desktop_apps_in(&xdg_application_dirs())
}

/// Scan an explicit list of `.desktop` search roots in override priority order.
pub fn scan_desktop_apps_in(search_dirs: &[PathBuf]) -> Vec<DesktopAppEntry> {
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut apps = Vec::new();

    for root in search_dirs {
        if !root.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_desktop_files(root, root, 0, &mut visited_dirs, &mut files);
        for (desktop_id, path) in files {
            if !seen_ids.insert(desktop_id.clone()) {
                continue;
            }
            if let Some(content) = read_bounded_desktop_file(&path)
                && let Some(entry) = parse_desktop_entry_str(&desktop_id, &path, &content)
            {
                apps.push(entry);
            }
        }
    }

    apps.sort_by_cached_key(|a| a.name_en.to_lowercase());
    apps
}

fn read_bounded_desktop_file(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_DESKTOP_FILE_BYTES as u64 {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_DESKTOP_FILE_BYTES));
    file.take((MAX_DESKTOP_FILE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_DESKTOP_FILE_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn collect_desktop_files(
    root: &Path,
    dir: &Path,
    depth: usize,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
) {
    if depth > MAX_DESKTOP_SCAN_DEPTH {
        return;
    }
    // Canonicalizing before insert catches both direct and nested symlink directory loops.
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited_dirs.insert(canonical) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(ft) = entry.file_type()
            && ft.is_symlink()
            && fs::metadata(&path).is_err()
        {
            continue;
        }
        if path.is_dir() {
            collect_desktop_files(root, &path, depth + 1, visited_dirs, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("desktop")
            && let Ok(rel) = path.strip_prefix(root)
        {
            // XDG Desktop ID replaces subdirectory `/` with `-`
            let id = rel.to_string_lossy().replace('/', "-");
            out.push((id, path));
        }
    }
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

pub(super) fn parse_desktop_entry_with_path(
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

    let name_en = fields.get("Name")?.clone();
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
        .cloned();
    let generic_name = fields
        .get("GenericName[zh_CN]")
        .or_else(|| fields.get("GenericName"))
        .cloned();
    let comment_en = fields.get("Comment").cloned();
    let comment_zh = fields
        .get("Comment[zh_CN]")
        .or_else(|| fields.get("Comment[zh]"))
        .cloned();
    let icon = fields.get("Icon").filter(|s| !s.is_empty()).cloned();
    let working_dir = fields
        .get("Path")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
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
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut keywords = Vec::new();
    for key in ["Keywords", "Keywords[zh_CN]", "Keywords[zh]", "GenericName"] {
        if let Some(val) = fields.get(key) {
            for kw in val.split([';', ',']) {
                let trimmed = kw.trim();
                if !trimmed.is_empty() && !keywords.iter().any(|e| e == trimmed) {
                    keywords.push(trimmed.to_string());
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

/// Tokenize an XDG `Exec=` string respecting quotes/escapes and stripping `%f/%F/%u/%U/%i/%c/%k` placeholders.
pub fn parse_xdg_exec_argv(exec_line: &str) -> Vec<String> {
    let mut raw_tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut token_started = false;
    let mut chars = exec_line.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else if ch == '"' {
                in_quotes = false;
            } else {
                cur.push(ch);
            }
            token_started = true;
        } else if ch == '"' {
            in_quotes = true;
            token_started = true;
        } else if ch == '\\' {
            if let Some(next) = chars.next() {
                cur.push(next);
                token_started = true;
            }
        } else if ch.is_whitespace() {
            if token_started {
                raw_tokens.push(std::mem::take(&mut cur));
                token_started = false;
            }
        } else {
            cur.push(ch);
            token_started = true;
        }
    }
    if token_started {
        raw_tokens.push(cur);
    }

    let mut clean = Vec::with_capacity(raw_tokens.len());
    for tok in raw_tokens {
        // Pure field-code token (`%U`, `%F`, `%f`, `%u`, etc.) is dropped when launching without file args.
        if tok.len() == 2 && tok.starts_with('%') && tok != "%%" {
            continue;
        }
        let expanded = replace_exec_field_codes(&tok);
        if !expanded.is_empty() {
            clean.push(expanded);
        }
    }
    clean
}

fn replace_exec_field_codes(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    out.push('%');
                }
                Some(code) if code.is_ascii_alphabetic() => {
                    chars.next();
                }
                _ => out.push('%'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}
