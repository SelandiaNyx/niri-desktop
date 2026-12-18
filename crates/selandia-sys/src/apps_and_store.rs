//! Unified XDG `.desktop` application indexer, Omni-Ray evaluator, and user desktop state loader.
//!
//! Scans XDG + Flatpak `.desktop` dirs (`scan_desktop_apps`), ranks results with frecency (`StateStore`),
//! launches detached apps with optional `GpuLaunchMode` / CPU affinity / `AppLaunchProfile` (`launch_desktop_app_with_affinity`),
//! evaluates math/unit/color expressions (`eval_omni_expression`), and loads/migrates `$XDG_STATE_HOME` JSON state.
//! Does NOT own SQLite storage (`db.rs`) or `/proc`/DRM hardware discovery (`hardware.rs`, `system_ops`).
//! Safety invariants: bounds `.desktop` file reads (`256 KiB`), guards directory symlink loops, and honors XDG paths.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use selandia_ipc::{DockEdge, PerfMode};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::db::{AppFrecency, NewNotification, StateStore, StoreError, state_root_dir};
use crate::device_tree::{
    AppLaunchProfile, load_app_launch_profiles, validate_env_var_name, validate_env_var_value,
};
use crate::hardware::{
    GpuDeviceInfo, GpuKind, classify_gpu_kind, discover_gpus, format_dri_prime_pci_tag,
};

#[derive(Debug, Error)]
pub enum AppsStoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("store error: {0}")]
    Store(#[from] StoreError),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid desktop Exec command for {0}")]
    InvalidExec(String),
}

// ============================================================================
// 1. Fast XDG `.desktop` Indexer, Bilingual Fuzzy Matcher & Detached Launcher
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuLaunchMode {
    #[default]
    Auto,
    Igpu,
    Dgpu,
}

impl GpuLaunchMode {
    pub fn from_legacy_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "igpu" | "integrated" => Self::Igpu,
            "dgpu" | "discrete" | "arc" | "xe" => Self::Dgpu,
            _ => Self::Auto,
        }
    }
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct ScoredDesktopApp {
    pub app: DesktopAppEntry,
    pub score: f64,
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

const MAX_DESKTOP_SCAN_DEPTH: usize = 4;
const MAX_DESKTOP_FILE_BYTES: usize = 256 * 1024;

fn read_bounded_desktop_file(path: &Path) -> Option<String> {
    use std::io::Read;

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

fn parse_desktop_entry_with_path(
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

/// Rank and filter installed applications using bilingual (`zh_CN` + `en_US`) fuzzy matching
/// combined with SQLite time-decayed launch frecency.
pub fn rank_desktop_apps(
    apps: &[DesktopAppEntry],
    query: &str,
    frecency: &HashMap<String, AppFrecency>,
    now_ms: i64,
    limit: usize,
) -> Vec<ScoredDesktopApp> {
    let q = query.trim().to_lowercase();
    let mut scored = Vec::new();

    for app in apps {
        let frec_boost = frecency
            .get(&app.desktop_id)
            .map_or(0.0, |f| f.score(now_ms));

        if q.is_empty() {
            scored.push(ScoredDesktopApp {
                app: app.clone(),
                score: 10.0 + frec_boost,
            });
            continue;
        }

        let mut best_match = 0.0_f64;
        best_match = best_match.max(fuzzy_field_score(&app.name_en, &q) * 1.25);
        if let Some(ref zh) = app.name_zh {
            best_match = best_match.max(fuzzy_field_score(zh, &q) * 1.30);
        }
        if let Some(bin) = app.exec_argv.first() {
            let bin_base = Path::new(bin)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(bin);
            best_match = best_match.max(fuzzy_field_score(bin_base, &q) * 1.10);
        }
        best_match = best_match.max(fuzzy_field_score(&app.desktop_id, &q) * 0.90);
        for kw in &app.keywords {
            best_match = best_match.max(fuzzy_field_score(kw, &q) * 0.95);
        }
        if let Some(ref c_zh) = app.comment_zh {
            best_match = best_match.max(fuzzy_field_score(c_zh, &q) * 0.70);
        }
        if let Some(ref c_en) = app.comment_en {
            best_match = best_match.max(fuzzy_field_score(c_en, &q) * 0.65);
        }

        if best_match > 0.0 {
            scored.push(ScoredDesktopApp {
                app: app.clone(),
                score: best_match + frec_boost,
            });
        }
    }

    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.app.name_en.cmp(&b.app.name_en))
    });
    scored.truncate(limit);
    scored
}

fn fuzzy_field_score(haystack: &str, needle_lower: &str) -> f64 {
    if haystack.is_empty() || needle_lower.is_empty() {
        return 0.0;
    }
    let hay_lower = haystack.to_lowercase();
    if hay_lower == needle_lower {
        return 240.0;
    }
    if hay_lower.starts_with(needle_lower) {
        return 190.0 - ((hay_lower.len() - needle_lower.len()).min(40) as f64 * 0.5);
    }
    if let Some(pos) = hay_lower.find(needle_lower) {
        let word_boundary = pos == 0
            || hay_lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric());
        return if word_boundary { 145.0 } else { 105.0 } - (pos.min(40) as f64 * 0.5);
    }

    // Subsequence fuzzy match (e.g., `alcr` -> `Alacritty`)
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let mut n_idx = 0_usize;
    let mut streak = 0_u32;
    let mut subseq_score = 0.0_f64;

    for ch in hay_lower.chars() {
        if n_idx < needle_chars.len() && ch == needle_chars[n_idx] {
            n_idx += 1;
            streak += 1;
            subseq_score += 8.0 + f64::from(streak * 3);
        } else {
            streak = 0;
        }
    }

    if n_idx == needle_chars.len() {
        subseq_score.min(85.0)
    } else {
        0.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppLaunchSpec {
    program: String,
    args: Vec<String>,
    env_overrides: Vec<(&'static str, String)>,
    custom_env_overrides: Vec<(String, String)>,
    env_removals: Vec<&'static str>,
    use_systemd_scope: bool,
}

fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

fn normalize_pci_id_4hex(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if trimmed.len() == 4
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        && trimmed != "0000"
    {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn format_mesa_vk_device_select(
    target: &GpuDeviceInfo,
    all_gpus: &[GpuDeviceInfo],
) -> Option<String> {
    let vendor = normalize_pci_id_4hex(&target.vendor_id)?;
    let device = normalize_pci_id_4hex(&target.device_id)?;
    // Only set `MESA_VK_DEVICE_SELECT=vendor:device` when the pair uniquely identifies the target;
    // identical multi-GPU setups rely on `DRI_PRIME=pci-...` instead.
    let match_count = all_gpus
        .iter()
        .filter(|g| {
            normalize_pci_id_4hex(&g.vendor_id).as_deref() == Some(vendor.as_str())
                && normalize_pci_id_4hex(&g.device_id).as_deref() == Some(device.as_str())
        })
        .count();
    if match_count == 1 {
        Some(format!("{vendor}:{device}"))
    } else {
        None
    }
}

/// Resolve vendor-accurate PRIME / Vulkan device-selection environment overrides from discovered
/// DRM GPUs, degrading to no-op on `Auto`, single-GPU, or unmatched topologies.
fn resolve_gpu_env_overrides(
    effective_gpu: GpuLaunchMode,
    gpus: &[GpuDeviceInfo],
) -> (Vec<(&'static str, String)>, Vec<&'static str>) {
    if effective_gpu == GpuLaunchMode::Auto || gpus.len() <= 1 {
        return (Vec::new(), Vec::new());
    }

    let target_kind = match effective_gpu {
        GpuLaunchMode::Dgpu => GpuKind::Discrete,
        GpuLaunchMode::Igpu => GpuKind::Integrated,
        GpuLaunchMode::Auto => return (Vec::new(), Vec::new()),
    };

    let Some(target) = gpus
        .iter()
        .find(|gpu| classify_gpu_kind(gpu) == target_kind)
    else {
        return (Vec::new(), Vec::new());
    };

    if target.driver.trim().eq_ignore_ascii_case("nvidia") {
        let overrides = vec![
            ("__NV_PRIME_RENDER_OFFLOAD", "1".to_string()),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia".to_string()),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string()),
            ("DRI_PRIME", "1".to_string()),
        ];
        let removals = vec!["MESA_VK_DEVICE_SELECT"];
        return (overrides, removals);
    }

    let mut overrides = Vec::new();
    if let Some(pci_tag) = format_dri_prime_pci_tag(&target.pci_bdf) {
        overrides.push(("DRI_PRIME", pci_tag));
    } else if effective_gpu == GpuLaunchMode::Dgpu {
        overrides.push(("DRI_PRIME", "1".to_string()));
    }
    if let Some(vk_select) = format_mesa_vk_device_select(target, gpus) {
        overrides.push(("MESA_VK_DEVICE_SELECT", vk_select));
    }
    let removals = vec![
        "__NV_PRIME_RENDER_OFFLOAD",
        "__GLX_VENDOR_LIBRARY_NAME",
        "__VK_LAYER_NV_optimus",
    ];
    (overrides, removals)
}

#[cfg(test)]
fn build_app_launch_spec(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
) -> Result<AppLaunchSpec, AppsStoreError> {
    let gpus = discover_gpus();
    build_app_launch_spec_with_gpus_and_profile(
        app,
        gpu_override,
        search_path,
        user_systemd_active,
        &gpus,
        &AppLaunchProfile::default(),
    )
}

fn build_app_launch_spec_with_profile(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
    profile: &AppLaunchProfile,
) -> Result<AppLaunchSpec, AppsStoreError> {
    let gpus = discover_gpus();
    build_app_launch_spec_with_gpus_and_profile(
        app,
        gpu_override,
        search_path,
        user_systemd_active,
        &gpus,
        profile,
    )
}

#[cfg(test)]
fn build_app_launch_spec_with_gpus(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
    gpus: &[GpuDeviceInfo],
) -> Result<AppLaunchSpec, AppsStoreError> {
    build_app_launch_spec_with_gpus_and_profile(
        app,
        gpu_override,
        search_path,
        user_systemd_active,
        gpus,
        &AppLaunchProfile::default(),
    )
}

fn exec_basename_eq(token: &str, expected: &str) -> bool {
    Path::new(token)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name == expected)
}

fn build_app_launch_spec_with_gpus_and_profile(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    search_path: Option<&str>,
    user_systemd_active: bool,
    gpus: &[GpuDeviceInfo],
    profile: &AppLaunchProfile,
) -> Result<AppLaunchSpec, AppsStoreError> {
    if app.exec_argv.is_empty() {
        return Err(AppsStoreError::InvalidExec(app.desktop_id.clone()));
    }

    let mut cmd_chain = app.exec_argv.clone();
    if profile.mangohud
        && !exec_basename_eq(&cmd_chain[0], "mangohud")
        && executable_in_path("mangohud", search_path)
    {
        cmd_chain.insert(0, "mangohud".to_string());
    }
    if profile.gamemode
        && !exec_basename_eq(&cmd_chain[0], "gamemoderun")
        && executable_in_path("gamemoderun", search_path)
    {
        cmd_chain.insert(0, "gamemoderun".to_string());
    }

    let (target_prog, target_args): (String, Vec<String>) = if app.terminal {
        let (term_bin, term_flag) = detect_terminal_emulator_in(search_path);
        let mut wrapped = vec![term_flag.to_string()];
        wrapped.extend(cmd_chain);
        (term_bin.to_string(), wrapped)
    } else {
        (cmd_chain[0].clone(), cmd_chain[1..].to_vec())
    };

    let effective_gpu = match gpu_override {
        GpuLaunchMode::Auto if app.prefers_dgpu => GpuLaunchMode::Dgpu,
        other => other,
    };
    let (mut env_overrides, env_removals) = resolve_gpu_env_overrides(effective_gpu, gpus);
    if profile.force_wayland {
        env_overrides.push(("PROTON_ENABLE_WAYLAND", "1".to_string()));
        env_overrides.push(("SDL_VIDEODRIVER", "wayland".to_string()));
        env_overrides.push(("ELECTRON_OZONE_PLATFORM_HINT", "wayland".to_string()));
    }

    let mut custom_env_overrides = Vec::with_capacity(profile.custom_env.len());
    for (k, v) in &profile.custom_env {
        if validate_env_var_name(k).is_ok() && validate_env_var_value(v).is_ok() {
            custom_env_overrides.push((k.clone(), v.clone()));
        }
    }

    let use_systemd_scope =
        user_systemd_active && executable_in_path("systemd-run", search_path);
    let (program, args) = if use_systemd_scope {
        // Launch inside a transient `app.slice` user scope so spawned desktop apps do not inherit
        // `selandia-shell.service`'s cgroup memory accounting or get killed on shell restart.
        let mut s_args = vec![
            "--user".to_string(),
            "--scope".to_string(),
            "--slice=app.slice".to_string(),
            "--quiet".to_string(),
            "--collect".to_string(),
            "--".to_string(),
            target_prog,
        ];
        s_args.extend(target_args);
        ("systemd-run".to_string(), s_args)
    } else {
        (target_prog, target_args)
    };

    Ok(AppLaunchSpec {
        program,
        args,
        env_overrides,
        custom_env_overrides,
        env_removals,
        use_systemd_scope,
    })
}

/// Spawn a `.desktop` application isolated from `selandia-shell.service`'s cgroup (`systemd-run
/// --user --scope --slice=app.slice` when user systemd is active, with `setsid` fallback),
/// wrapping `Terminal=true` apps in the user's installed terminal emulator, applying iGPU/dGPU
/// routing, and honoring any per-app CPU core binding (`cpu_affinity_prefs.json`) and launch
/// recipe (`app_launch_profiles.json`).
pub fn launch_desktop_app(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
) -> Result<u32, AppsStoreError> {
    let state_dir = state_root_dir();
    let effective_gpu = if gpu_override == GpuLaunchMode::Auto {
        crate::system_ops::load_gpu_app_routing_prefs(&state_dir)
            .get(&app.desktop_id)
            .copied()
            .unwrap_or(GpuLaunchMode::Auto)
    } else {
        gpu_override
    };
    let saved_cpus = crate::system_ops::load_cpu_affinity_prefs(&state_dir)
        .remove(&app.desktop_id);
    launch_desktop_app_with_affinity(app, effective_gpu, saved_cpus.as_deref())
}

/// Spawn a `.desktop` application with explicit optional CPU affinity (`sched_setaffinity`
/// applied safely inside post-fork `pre_exec`, inherited cleanly across `systemd-run --scope`)
/// and automatic per-app `AppLaunchProfile` hydration from `app_launch_profiles.json`.
pub fn launch_desktop_app_with_affinity(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    cpu_affinity: Option<&[u32]>,
) -> Result<u32, AppsStoreError> {
    let profile = load_app_launch_profiles(&state_root_dir())
        .remove(&app.desktop_id)
        .unwrap_or_default();
    launch_desktop_app_with_profile(app, gpu_override, cpu_affinity, &profile)
}

/// Spawn a `.desktop` application with explicit CPU affinity and an explicit [`AppLaunchProfile`].
pub fn launch_desktop_app_with_profile(
    app: &DesktopAppEntry,
    gpu_override: GpuLaunchMode,
    cpu_affinity: Option<&[u32]>,
    profile: &AppLaunchProfile,
) -> Result<u32, AppsStoreError> {
    let env_path = env::var_os("PATH");
    let path_str = env_path.as_ref().and_then(|p| p.to_str());
    let spec = build_app_launch_spec_with_profile(
        app,
        gpu_override,
        path_str,
        user_systemd_is_active(),
        profile,
    )?;

    let cpu_mask: Option<libc::cpu_set_t> = cpu_affinity
        .filter(|list| !list.is_empty())
        .and_then(|list| crate::system_ops::build_libc_cpu_set(list).ok());

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if let Some(ref cwd) = app.working_dir
        && cwd.is_dir()
    {
        cmd.current_dir(cwd);
    }

    for k in spec.env_removals {
        cmd.env_remove(k);
    }
    for (k, v) in spec.env_overrides {
        cmd.env(k, v);
    }
    for (k, v) in spec.custom_env_overrides {
        cmd.env(k, v);
    }

    // SAFETY: `setsid()` and `sched_setaffinity()` with a pre-built stack `cpu_set_t`
    // are async-signal-safe with zero heap allocation in post-fork `pre_exec`.
    unsafe {
        cmd.pre_exec(move || {
            let _ = libc::setsid();
            if let Some(ref mask) = cpu_mask {
                let _ = libc::sched_setaffinity(
                    0,
                    std::mem::size_of::<libc::cpu_set_t>(),
                    mask,
                );
            }
            Ok(())
        });
    }

    // Spawn with `std::process::Command` so callers on the GTK4 main loop (outside any Tokio
    // reactor) never panic in `tokio::process`'s `pidfd_reaper` on `Child` drop.
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name(format!("reap-{pid}"))
        .stack_size(128 * 1024)
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}

fn detect_terminal_emulator_in(search_path: Option<&str>) -> (&'static str, &'static str) {
    for (bin, exec_flag) in [
        ("alacritty", "-e"),
        ("kitty", "--"),
        ("foot", "--"),
        ("ghostty", "-e"),
        ("wezterm", "start"),
    ] {
        if executable_in_path(bin, search_path) {
            return (bin, exec_flag);
        }
    }
    ("alacritty", "-e")
}

fn is_executable_regular_file(candidate: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    fs::metadata(candidate)
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

fn executable_in_path(bin: &str, search_path: Option<&str>) -> bool {
    let Some(path_var) = search_path else {
        return false;
    };
    env::split_paths(path_var).any(|dir| is_executable_regular_file(&dir.join(bin)))
}

// ============================================================================
// 2. Pure-Rust Omni-Ray Expression, Unit, Base & Color Evaluator
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorSwatchInfo {
    pub hex: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub hsl_summary: String,
    pub oklch_summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OmniEvalResult {
    /// Primary formatted answer copied on `Enter` (e.g. `"2400"`, `"#39C5BB"`, `"22.22 °C"`).
    pub primary_output: String,
    /// Secondary detail line (`HEX / RGB / OKLCH / Binary`).
    pub subtitle: String,
    pub color: Option<ColorSwatchInfo>,
}

/// Evaluate an Omni-Ray query as a color literal (`#39C5BB`, `0x39C5BB`), unit/base conversion
/// (`72F in C`, `12809404416 B in GiB`, `3072 in hex`), or mathematical expression (`1920 * 1.25`).
pub fn eval_omni_expression(input: &str) -> Option<OmniEvalResult> {
    let trimmed = input.trim().trim_start_matches('=').trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Direct CSS colors: `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`
    if let Some(swatch) = trimmed
        .strip_prefix('#')
        .and_then(parse_hex_color)
        .or_else(|| parse_css_color_func(trimmed))
    {
        let dec = (u32::from(swatch.r) << 16) | (u32::from(swatch.g) << 8) | u32::from(swatch.b);
        return Some(OmniEvalResult {
            primary_output: swatch.hex.clone(),
            subtitle: format!(
                "RGB({}, {}, {}) · {} · {} · DEC {dec}",
                swatch.r, swatch.g, swatch.b, swatch.hsl_summary, swatch.oklch_summary
            ),
            color: Some(swatch),
        });
    }

    // 2. Standalone 6-digit `0xRRGGBB` hex literal -> provide BOTH numeric & color swatch!
    if (trimmed.starts_with("0x") || trimmed.starts_with("0X"))
        && trimmed.len() == 8
        && trimmed[2..].chars().all(|c| c.is_ascii_hexdigit())
        && let Some(swatch) = parse_hex_color(&trimmed[2..])
    {
        let dec = u64::from_str_radix(&trimmed[2..], 16).ok()?;
        return Some(OmniEvalResult {
            primary_output: dec.to_string(),
            subtitle: format!(
                "{} · RGB({}, {}, {}) · {} · 0b{:b}",
                swatch.hex, swatch.r, swatch.g, swatch.b, swatch.oklch_summary, dec
            ),
            color: Some(swatch),
        });
    }

    // 3. Unit & Base conversions (`<expr><unit> in|to <target>`, e.g. `72F in C`, `3072 in hex`)
    if let Some(conv) = try_eval_conversion(trimmed) {
        return Some(conv);
    }

    // 4. Arithmetic / bitwise / scientific recursive-descent expression evaluator
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let has_math_signal = trimmed.chars().any(|c| {
        matches!(
            c,
            '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | '×' | '÷' | 'π'
        )
    }) || matches!(lower_trimmed.as_str(), "pi" | "e" | "tau")
        || lower_trimmed.starts_with("0x")
        || lower_trimmed.starts_with("0b")
        || lower_trimmed.starts_with("0o")
        || lower_trimmed.starts_with("sqrt(")
        || lower_trimmed.starts_with("sin(")
        || lower_trimmed.starts_with("cos(")
        || lower_trimmed.starts_with("tan(")
        || lower_trimmed.starts_with("log")
        || lower_trimmed.starts_with("ln(")
        || lower_trimmed.starts_with("abs(")
        || lower_trimmed.starts_with("round(")
        || lower_trimmed.starts_with("floor(")
        || lower_trimmed.starts_with("ceil(");

    if !has_math_signal {
        return None;
    }

    let value = MathParser::evaluate(trimmed)?;
    if !value.is_finite() {
        return None;
    }

    let primary = format_clean_f64(value);
    let subtitle = if value.fract().abs() < 1e-9 && value >= 0.0 && value <= (u64::MAX as f64) {
        let int_val = value.round() as u64;
        format!("HEX 0x{int_val:X} · OCT 0o{int_val:o} · BIN 0b{int_val:b}")
    } else {
        format!("{trimmed} = {primary}")
    };

    Some(OmniEvalResult {
        primary_output: primary,
        subtitle,
        color: None,
    })
}

fn parse_hex_color(hex: &str) -> Option<ColorSwatchInfo> {
    let clean: String = hex.chars().filter(|&c| c != '_').collect();
    if !clean.is_ascii() {
        return None;
    }
    let (r, g, b, a) = match clean.len() {
        3 => {
            let r = u8::from_str_radix(&clean[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&clean[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&clean[2..3], 16).ok()? * 17;
            (r, g, b, 255)
        }
        6 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            (r, g, b, 255)
        }
        8 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            let a = u8::from_str_radix(&clean[6..8], 16).ok()?;
            (r, g, b, a)
        }
        _ => return None,
    };

    Some(build_color_swatch(r, g, b, a))
}

fn build_color_swatch(r: u8, g: u8, b: u8, a: u8) -> ColorSwatchInfo {
    let formatted_hex = if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    };
    let (h, s, l) = rgb_to_hsl(r, g, b);
    let (ok_l, ok_c, ok_h) = rgb_to_oklch(r, g, b);

    ColorSwatchInfo {
        hex: formatted_hex,
        r,
        g,
        b,
        a,
        hsl_summary: format!("HSL({:.0}°, {:.0}%, {:.0}%)", h, s * 100.0, l * 100.0),
        oklch_summary: format!("OKLCH({:.1}%, {:.3}, {:.1}°)", ok_l * 100.0, ok_c, ok_h),
    }
}

fn parse_css_alpha(raw: &str) -> Option<u8> {
    let t = raw.trim();
    let ratio = if let Some(pct) = t.strip_suffix('%') {
        pct.trim().parse::<f64>().ok()? / 100.0
    } else {
        t.parse::<f64>().ok()?
    };
    if !ratio.is_finite() || !(0.0..=1.0).contains(&ratio) {
        return None;
    }
    Some((ratio * 255.0).round() as u8)
}

fn split_css_color_args(inner: &str) -> Vec<&str> {
    let inner = inner.trim();
    if inner.contains(',') {
        inner.split(',').map(str::trim).collect()
    } else {
        inner
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .filter(|s| !s.is_empty())
            .collect()
    }
}

fn parse_css_color_func(trimmed: &str) -> Option<ColorSwatchInfo> {
    let open = trimmed.find('(')?;
    if !trimmed.ends_with(')') {
        return None;
    }
    let name = trimmed[..open].trim().to_ascii_lowercase();
    let args = split_css_color_args(&trimmed[open + 1..trimmed.len() - 1]);
    match name.as_str() {
        "rgb" | "rgba" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let mut ch = [0_u8; 3];
            for (slot, raw) in ch.iter_mut().zip(args.iter().take(3)) {
                let v = if let Some(pct) = raw.strip_suffix('%') {
                    pct.trim().parse::<f64>().ok()? * 2.55
                } else {
                    raw.parse::<f64>().ok()?
                };
                if !v.is_finite() || !(0.0..=255.0).contains(&v) {
                    return None;
                }
                *slot = v.round() as u8;
            }
            let alpha = if args.len() == 4 {
                parse_css_alpha(args[3])?
            } else {
                255
            };
            Some(build_color_swatch(ch[0], ch[1], ch[2], alpha))
        }
        "hsl" | "hsla" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let h_raw = args[0]
                .strip_suffix("deg")
                .unwrap_or(args[0])
                .trim()
                .parse::<f64>()
                .ok()?;
            let s_pct = args[1]
                .strip_suffix('%')
                .unwrap_or(args[1])
                .trim()
                .parse::<f64>()
                .ok()?;
            let l_pct = args[2]
                .strip_suffix('%')
                .unwrap_or(args[2])
                .trim()
                .parse::<f64>()
                .ok()?;
            if !h_raw.is_finite()
                || !s_pct.is_finite()
                || !l_pct.is_finite()
                || !(0.0..=100.0).contains(&s_pct)
                || !(0.0..=100.0).contains(&l_pct)
            {
                return None;
            }
            let alpha = if args.len() == 4 {
                parse_css_alpha(args[3])?
            } else {
                255
            };
            let (r, g, b) = hsl_to_rgb(h_raw, s_pct / 100.0, l_pct / 100.0);
            Some(build_color_swatch(r, g, b, alpha))
        }
        _ => None,
    }
}

fn hsl_to_rgb(h_deg: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let h = h_deg.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= 1e-9 {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |mut t: f64| -> f64 {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (
        (hue2rgb(h + 1.0 / 3.0) * 255.0).round() as u8,
        (hue2rgb(h) * 255.0).round() as u8,
        (hue2rgb(h - 1.0 / 3.0) * 255.0).round() as u8,
    )
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d.abs() < 1e-9 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-9 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-9 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h, s, l)
}

fn srgb_to_linear(c: u8) -> f64 {
    let v = f64::from(c) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn rgb_to_oklch(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let lr = srgb_to_linear(r);
    let lg = srgb_to_linear(g);
    let lb = srgb_to_linear(b);

    let l = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb).cbrt();
    let m = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb).cbrt();
    let s = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb).cbrt();

    let ok_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let ok_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let ok_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;

    let chroma = ok_a.hypot(ok_b);
    let mut hue = ok_b.atan2(ok_a).to_degrees();
    if hue < 0.0 {
        hue += 360.0;
    }
    (ok_l, chroma, hue)
}

fn try_eval_conversion(input: &str) -> Option<OmniEvalResult> {
    let lower = input.to_ascii_lowercase();
    let (lhs, rhs) = if let Some(idx) = lower.rfind(" in ") {
        (input[..idx].trim(), input[idx + 4..].trim())
    } else {
        let idx = lower.rfind(" to ")?;
        (input[..idx].trim(), input[idx + 4..].trim())
    };

    let target_lower = rhs.to_ascii_lowercase();

    // Base conversion (`3072 in hex`, `0xff in bin`, `255 in oct`, `0x100 in dec`)
    if matches!(
        target_lower.as_str(),
        "hex" | "bin" | "binary" | "oct" | "octal" | "dec" | "decimal"
    ) {
        let num = MathParser::evaluate(lhs)?;
        if num < 0.0 || num > (u64::MAX as f64) {
            return None;
        }
        let int_val = num.round() as u64;
        let formatted = match target_lower.as_str() {
            "hex" => format!("0x{int_val:X}"),
            "bin" | "binary" => format!("0b{int_val:b}"),
            "oct" | "octal" => format!("0o{int_val:o}"),
            _ => int_val.to_string(),
        };
        return Some(OmniEvalResult {
            primary_output: formatted.clone(),
            subtitle: format!("{lhs} → {formatted}"),
            color: None,
        });
    }

    // Split `<number><source_unit>` (e.g. `72F`, `72 F`, `-40 C`, `12809404416 B`)
    let unit_start = lhs
        .char_indices()
        .rev()
        .take_while(|&(_, c)| c.is_ascii_alphabetic() || c == '°')
        .last()
        .map(|(idx, _)| idx)?;
    let num_part = lhs[..unit_start].trim();
    let src_unit = lhs[unit_start..].trim().trim_start_matches('°');
    let dst_unit = rhs.trim().trim_start_matches('°');
    let val = MathParser::evaluate(num_part)?;

    // Temperature (`C`, `F`, `K`)
    if let Some((converted, canonical_dst)) = convert_temperature(val, src_unit, dst_unit) {
        if !converted.is_finite() {
            return None;
        }
        let formatted = format!("{} {}", format_clean_f64_prec(converted, 2), canonical_dst);
        return Some(OmniEvalResult {
            primary_output: formatted.clone(),
            subtitle: format!("{val} {src_unit} = {formatted}"),
            color: None,
        });
    }

    // Reciprocal frame rate <-> frame time (`160hz in ms` -> `6.25 ms`, `6.25ms in hz` -> `160 Hz`)
    if let Some((converted, canonical_dst)) = convert_frequency_period(val, src_unit, dst_unit) {
        let formatted = format!("{} {}", format_clean_f64_prec(converted, 4), canonical_dst);
        return Some(OmniEvalResult {
            primary_output: formatted.clone(),
            subtitle: format!("{lhs} = {formatted}"),
            color: None,
        });
    }

    // Linear factor units (bytes, CSS px/rem, length, mass, duration, frequency)
    let (src_cat, src_factor, _) = unit_factor(src_unit)?;
    let (dst_cat, dst_factor, dst_label) = unit_factor(dst_unit)?;
    if src_cat != dst_cat {
        return None;
    }
    let converted = (val * src_factor) / dst_factor;
    if !converted.is_finite() {
        return None;
    }
    let formatted = format!("{} {}", format_clean_f64_prec(converted, 4), dst_label);
    Some(OmniEvalResult {
        primary_output: formatted.clone(),
        subtitle: format!("{lhs} = {formatted}"),
        color: None,
    })
}

fn convert_frequency_period(val: f64, from: &str, to: &str) -> Option<(f64, &'static str)> {
    if val <= 0.0 || !val.is_finite() {
        return None;
    }
    let freq_scale = |u: &str| match u.to_ascii_lowercase().as_str() {
        "hz" => Some((1.0, "Hz")),
        "khz" => Some((1_000.0, "kHz")),
        "mhz" => Some((1_000_000.0, "MHz")),
        _ => None,
    };
    let time_scale = |u: &str| match u.to_ascii_lowercase().as_str() {
        "us" => Some((1e-6, "us")),
        "ms" => Some((1e-3, "ms")),
        "s" | "sec" => Some((1.0, "s")),
        _ => None,
    };
    if let (Some((f_hz, _)), Some((t_s, label))) = (freq_scale(from), time_scale(to)) {
        let out = 1.0 / (val * f_hz * t_s);
        return out.is_finite().then_some((out, label));
    }
    if let (Some((t_s, _)), Some((f_hz, label))) = (time_scale(from), freq_scale(to)) {
        let out = 1.0 / (val * t_s * f_hz);
        return out.is_finite().then_some((out, label));
    }
    None
}

fn convert_temperature(val: f64, from: &str, to: &str) -> Option<(f64, &'static str)> {
    let f = from.to_ascii_lowercase();
    let t = to.to_ascii_lowercase();
    let celsius = match f.as_str() {
        "c" | "celsius" => val,
        "f" | "fahrenheit" => (val - 32.0) * (5.0 / 9.0),
        "k" | "kelvin" => val - 273.15,
        _ => return None,
    };
    match t.as_str() {
        "c" | "celsius" => Some((celsius, "°C")),
        "f" | "fahrenheit" => Some((celsius * (9.0 / 5.0) + 32.0, "°F")),
        "k" | "kelvin" => Some((celsius + 273.15, "K")),
        _ => None,
    }
}

fn unit_factor(u: &str) -> Option<(&'static str, f64, &'static str)> {
    match u {
        "B" | "b" | "bytes" => Some(("data", 1.0, "B")),
        "KB" | "kb" => Some(("data", 1_000.0, "KB")),
        "MB" | "mb" => Some(("data", 1_000_000.0, "MB")),
        "GB" | "gb" => Some(("data", 1_000_000_000.0, "GB")),
        "TB" | "tb" => Some(("data", 1_000_000_000_000.0, "TB")),
        "KiB" | "kib" => Some(("data", 1024.0, "KiB")),
        "MiB" | "mib" => Some(("data", 1_048_576.0, "MiB")),
        "GiB" | "gib" => Some(("data", 1_073_741_824.0, "GiB")),
        "TiB" | "tib" => Some(("data", 1_099_511_627_776.0, "TiB")),
        _ => match u.to_ascii_lowercase().as_str() {
            "mm" => Some(("len", 0.001, "mm")),
            "cm" => Some(("len", 0.01, "cm")),
            "m" => Some(("len", 1.0, "m")),
            "km" => Some(("len", 1000.0, "km")),
            "in" | "inch" | "inches" => Some(("len", 0.0254, "in")),
            "ft" | "feet" => Some(("len", 0.3048, "ft")),
            "mi" | "mile" | "miles" => Some(("len", 1609.344, "mi")),
            "g" => Some(("mass", 1.0, "g")),
            "kg" => Some(("mass", 1000.0, "kg")),
            "oz" => Some(("mass", 28.349_523_125, "oz")),
            "lb" | "lbs" => Some(("mass", 453.592_37, "lb")),
            "us" => Some(("time", 0.000_001, "us")),
            "ms" => Some(("time", 0.001, "ms")),
            "s" | "sec" => Some(("time", 1.0, "s")),
            "min" => Some(("time", 60.0, "min")),
            "h" | "hr" | "hours" => Some(("time", 3600.0, "h")),
            "d" | "day" | "days" => Some(("time", 86_400.0, "d")),
            "hz" => Some(("freq", 1.0, "Hz")),
            "khz" => Some(("freq", 1_000.0, "kHz")),
            "mhz" => Some(("freq", 1_000_000.0, "MHz")),
            "px" => Some(("css_len", 1.0, "px")),
            "rem" => Some(("css_len", 16.0, "rem")),
            "em" => Some(("css_len", 16.0, "em")),
            "pt" => Some(("css_len", 96.0 / 72.0, "pt")),
            _ => None,
        },
    }
}

fn format_clean_f64(val: f64) -> String {
    format_clean_f64_prec(val, 8)
}

fn format_clean_f64_prec(val: f64, decimals: usize) -> String {
    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        return format!("{:.0}", val.round());
    }
    let s = format!("{val:.decimals$}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

struct MathParser<'a> {
    src: &'a str,
    pos: usize,
}

const MAX_MATH_DEPTH: usize = 64;

impl<'a> MathParser<'a> {
    fn evaluate(expr: &'a str) -> Option<f64> {
        let normalized = expr.replace('×', "*").replace('÷', "/").replace("π", "pi");
        let mut p = MathParser {
            src: &normalized,
            pos: 0,
        };
        let val = p.parse_bitwise_or(0)?;
        p.skip_ws();
        if p.pos == p.src.len() && val.is_finite() {
            Some(val)
        } else {
            None
        }
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek_char() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn eat_str(&mut self, lit: &str) -> bool {
        self.skip_ws();
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_bitwise_or(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        let mut lhs = self.parse_bitwise_and(depth)?;
        while self.eat_str("|") {
            let rhs = self.parse_bitwise_and(depth)?;
            lhs = ((lhs as i64) | (rhs as i64)) as f64;
        }
        Some(lhs)
    }

    fn parse_bitwise_and(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_shift(depth)?;
        while self.eat_str("&") {
            let rhs = self.parse_shift(depth)?;
            lhs = ((lhs as i64) & (rhs as i64)) as f64;
        }
        Some(lhs)
    }

    fn parse_shift(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_add_sub(depth)?;
        loop {
            if self.eat_str("<<") {
                let rhs = self.parse_add_sub(depth)?;
                lhs = ((lhs as i64).wrapping_shl(rhs as u32)) as f64;
            } else if self.eat_str(">>") {
                let rhs = self.parse_add_sub(depth)?;
                lhs = ((lhs as i64).wrapping_shr(rhs as u32)) as f64;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_add_sub(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_mul_div(depth)?;
        loop {
            if self.eat_str("+") {
                let rhs = self.parse_mul_div(depth)?;
                lhs += rhs;
            } else if self.eat_str("-") {
                let rhs = self.parse_mul_div(depth)?;
                lhs -= rhs;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_mul_div(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_power(depth)?;
        loop {
            if self.src[self.pos..].trim_start().starts_with("**") {
                break;
            }
            if self.eat_str("*") {
                let rhs = self.parse_power(depth)?;
                lhs *= rhs;
            } else if self.eat_str("/") {
                let rhs = self.parse_power(depth)?;
                if rhs == 0.0 {
                    return None;
                }
                lhs /= rhs;
            } else if self.eat_str("%") {
                let rhs = self.parse_power(depth)?;
                if rhs == 0.0 {
                    return None;
                }
                lhs %= rhs;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_power(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        let base = self.parse_unary(depth)?;
        if self.eat_str("**") || self.eat_str("^") {
            let exp = self.parse_power(depth + 1)?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        if self.eat_str("+") {
            return self.parse_unary(depth + 1);
        }
        if self.eat_str("-") {
            return self.parse_unary(depth + 1).map(|v| -v);
        }
        self.parse_primary(depth)
    }

    fn parse_primary(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        self.skip_ws();
        if self.eat_str("(") {
            let inner = self.parse_bitwise_or(depth + 1)?;
            if !self.eat_str(")") {
                return None;
            }
            return Some(inner);
        }

        let rest = &self.src[self.pos..];
        if rest.starts_with("0x") || rest.starts_with("0X") {
            self.pos += 2;
            let digits = self.take_digits(16)?;
            return u64::from_str_radix(&digits, 16).ok().map(|v| v as f64);
        }
        if rest.starts_with("0b") || rest.starts_with("0B") {
            self.pos += 2;
            let digits = self.take_digits(2)?;
            return u64::from_str_radix(&digits, 2).ok().map(|v| v as f64);
        }
        if rest.starts_with("0o") || rest.starts_with("0O") {
            self.pos += 2;
            let digits = self.take_digits(8)?;
            return u64::from_str_radix(&digits, 8).ok().map(|v| v as f64);
        }

        if rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.')
        {
            let start = self.pos;
            while let Some(c) = self.peek_char() {
                if c.is_ascii_digit() || c == '.' || c == '_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let clean: String = self.src[start..self.pos]
                .chars()
                .filter(|&c| c != '_')
                .collect();
            return clean.parse::<f64>().ok();
        }

        // Identifiers: constants (`pi`, `e`, `tau`) & functions (`sqrt`, `sin`, `cos`, `tan`, `abs`, `ln`, `log2`, `log10`, `round`, `floor`, `ceil`)
        if rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            let start = self.pos;
            while let Some(c) = self.peek_char() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let ident = self.src[start..self.pos].to_ascii_lowercase();
            match ident.as_str() {
                "pi" => return Some(std::f64::consts::PI),
                "e" => return Some(std::f64::consts::E),
                "tau" => return Some(std::f64::consts::TAU),
                _ => {}
            }
            if !self.eat_str("(") {
                return None;
            }
            let arg1 = self.parse_bitwise_or(depth + 1)?;
            let val = if self.eat_str(",") {
                let arg2 = self.parse_bitwise_or(depth + 1)?;
                match ident.as_str() {
                    "min" => arg1.min(arg2),
                    "max" => arg1.max(arg2),
                    "pow" => arg1.powf(arg2),
                    _ => return None,
                }
            } else {
                match ident.as_str() {
                    "sqrt" => arg1.sqrt(),
                    "abs" => arg1.abs(),
                    "sin" => arg1.sin(),
                    "cos" => arg1.cos(),
                    "tan" => arg1.tan(),
                    "ln" => arg1.ln(),
                    "log2" => arg1.log2(),
                    "log10" | "log" => arg1.log10(),
                    "round" => arg1.round(),
                    "floor" => arg1.floor(),
                    "ceil" => arg1.ceil(),
                    _ => return None,
                }
            };
            if !self.eat_str(")") {
                return None;
            }
            return Some(val);
        }

        None
    }

    fn take_digits(&mut self, radix: u32) -> Option<String> {
        let mut out = String::new();
        while let Some(c) = self.peek_char() {
            if c == '_' {
                self.pos += 1;
                continue;
            }
            if c.is_digit(radix) {
                out.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }
}

// ============================================================================
// 3. Safe Legacy `~/.local/state/selandia-niri/*.json` Reader & SQLite Migrator
// ============================================================================

const LEGACY_NOTIF_MIGRATION_KEY: &str = "migrated_legacy_notification_history_v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MigratedLanguageState {
    #[serde(default = "default_zh_cn")]
    pub ui_language: String,
    #[serde(default)]
    pub session_locale: String,
}

fn default_zh_cn() -> String {
    "zh_CN".to_string()
}

impl Default for MigratedLanguageState {
    fn default() -> Self {
        Self {
            ui_language: default_zh_cn(),
            session_locale: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MigratedAppearanceState {
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default = "default_dark")]
    pub color_mode: String,
    #[serde(default = "default_comfort")]
    pub eye_care: String,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default = "default_ui_font")]
    pub font: String,
    #[serde(default = "default_font_size")]
    pub font_size: f64,
    #[serde(default = "default_mono_font")]
    pub mono_font: String,
    #[serde(default = "default_mono_size")]
    pub mono_size: f64,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(default)]
    pub wallpaper_colors: bool,
    #[serde(default)]
    pub wallpaper_seed: Option<String>,
    #[serde(default)]
    pub rail_edge: DockEdge,
}

fn default_preset() -> String {
    "miku_blueprint".into()
}
fn default_dark() -> String {
    "dark".into()
}
fn default_comfort() -> String {
    "comfort".into()
}
fn default_ui_font() -> String {
    "Noto Sans CJK SC".into()
}
fn default_font_size() -> f64 {
    14.0
}
fn default_mono_font() -> String {
    "JetBrainsMono Nerd Font".into()
}
fn default_mono_size() -> f64 {
    11.5
}
fn default_opacity() -> f64 {
    0.95
}

impl Default for MigratedAppearanceState {
    fn default() -> Self {
        Self {
            preset: default_preset(),
            color_mode: default_dark(),
            eye_care: default_comfort(),
            reduced_motion: false,
            font: default_ui_font(),
            font_size: default_font_size(),
            mono_font: default_mono_font(),
            mono_size: default_mono_size(),
            opacity: default_opacity(),
            wallpaper_colors: true,
            wallpaper_seed: None,
            rail_edge: DockEdge::Left,
        }
    }
}

impl MigratedAppearanceState {
    pub fn is_dark(&self) -> bool {
        !self.color_mode.eq_ignore_ascii_case("light")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperSelection {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperAudioPrefs {
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_vol_100")]
    pub volume: u8,
}

fn default_vol_100() -> u8 {
    100
}

impl Default for WallpaperAudioPrefs {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 100,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylistItem {
    pub path: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylist {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub minutes: u32,
    #[serde(default)]
    pub order: String,
    #[serde(default)]
    pub items: Vec<WallpaperPlaylistItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedWallpaperState {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(default)]
    pub selection: WallpaperSelection,
    #[serde(default)]
    pub audio: WallpaperAudioPrefs,
    #[serde(default)]
    pub playlist: WallpaperPlaylist,
}

impl MigratedWallpaperState {
    /// Resolve the best static image path for `selandia-shell` `Background` layer & `selandia-lock`
    /// (returning the cached Workshop PNG `fallback` when `selection.mode == "live"`).
    pub fn resolved_static_backdrop(&self) -> Option<PathBuf> {
        if let Some(ref fb) = self.selection.fallback
            && !fb.is_empty()
            && Path::new(fb).is_file()
        {
            return Some(PathBuf::from(fb));
        }
        if !self.selection.path.is_empty() && Path::new(&self.selection.path).is_file() {
            return Some(PathBuf::from(&self.selection.path));
        }
        self.selection
            .fallback
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedPerformanceState {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub work_mode: String,
    #[serde(default = "default_true")]
    pub auto_dynamic: bool,
    #[serde(default = "default_true")]
    pub gaming_vrr: bool,
    #[serde(default = "default_true")]
    pub gaming_low_latency_audio: bool,
    #[serde(default = "default_true")]
    pub gaming_auto_dnd: bool,
    #[serde(default = "default_true")]
    pub gaming_mute_wallpaper: bool,
    #[serde(default = "default_true")]
    pub gaming_pause_wallpaper: bool,
}

fn default_true() -> bool {
    true
}

impl Default for MigratedPerformanceState {
    fn default() -> Self {
        Self {
            mode: "balanced".into(),
            work_mode: "balanced".into(),
            auto_dynamic: true,
            gaming_vrr: true,
            gaming_low_latency_audio: true,
            gaming_auto_dnd: true,
            gaming_mute_wallpaper: true,
            gaming_pause_wallpaper: true,
        }
    }
}

impl MigratedPerformanceState {
    pub fn resolved_perf_mode(&self) -> PerfMode {
        PerfMode::from_slug(&self.mode).unwrap_or(PerfMode::Balanced)
    }

    pub fn resolved_work_mode(&self) -> PerfMode {
        PerfMode::from_slug(&self.work_mode).unwrap_or(PerfMode::Balanced)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedPowerState {
    #[serde(default = "default_lock_min")]
    pub lock_minutes: u32,
    #[serde(default = "default_screen_min")]
    pub screen_minutes: u32,
    #[serde(default = "default_suspend_min")]
    pub suspend_minutes: u32,
}

fn default_lock_min() -> u32 {
    10
}
fn default_screen_min() -> u32 {
    15
}
fn default_suspend_min() -> u32 {
    30
}

impl Default for MigratedPowerState {
    fn default() -> Self {
        Self {
            lock_minutes: 10,
            screen_minutes: 15,
            suspend_minutes: 30,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedNightLightState {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_kelvin")]
    pub kelvin: u16,
    #[serde(default)]
    pub schedule: bool,
    #[serde(default = "default_start_hour")]
    pub start_hour: u8,
    #[serde(default = "default_end_hour")]
    pub end_hour: u8,
}

fn default_kelvin() -> u16 {
    4200
}
fn default_start_hour() -> u8 {
    21
}
fn default_end_hour() -> u8 {
    7
}

impl Default for MigratedNightLightState {
    fn default() -> Self {
        Self {
            enabled: false,
            kelvin: 4200,
            schedule: false,
            start_hour: 21,
            end_hour: 7,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UserDesktopState {
    pub language: MigratedLanguageState,
    pub appearance: MigratedAppearanceState,
    pub wallpaper: MigratedWallpaperState,
    pub performance: MigratedPerformanceState,
    pub power: MigratedPowerState,
    pub night_light: MigratedNightLightState,
    pub gpu_app_prefs: HashMap<String, GpuLaunchMode>,
}

#[derive(Deserialize)]
struct LegacyGpuPrefItem {
    #[serde(default)]
    mode: String,
}

#[derive(Deserialize)]
struct LegacyNotificationItem {
    #[serde(default)]
    id: Option<u32>,
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    urgency: u8,
    #[serde(default)]
    timestamp: f64,
}

fn read_json_or_default<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    let Ok(bytes) = fs::read(path) else {
        return T::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Safely load all existing user JSON settings from `~/.local/state/selandia-niri/` (read-only;
/// never modifies, truncates, or deletes user files).
pub fn load_user_desktop_state() -> UserDesktopState {
    load_user_desktop_state_from(&state_root_dir())
}

pub fn load_user_desktop_state_from(state_dir: &Path) -> UserDesktopState {
    let language = read_json_or_default(&state_dir.join("language.json"));
    let appearance = read_json_or_default(&state_dir.join("appearance.json"));
    let wallpaper = read_json_or_default(&state_dir.join("wallpaper.json"));
    let performance = read_json_or_default(&state_dir.join("performance.json"));
    let power = read_json_or_default(&state_dir.join("power.json"));
    let night_light = read_json_or_default(&state_dir.join("night-light.json"));

    let raw_gpu: HashMap<String, LegacyGpuPrefItem> =
        read_json_or_default(&state_dir.join("gpu_app_prefs.json"));
    let gpu_app_prefs = raw_gpu
        .into_iter()
        .map(|(k, v)| (k, GpuLaunchMode::from_legacy_str(&v.mode)))
        .collect();

    UserDesktopState {
        language,
        appearance,
        wallpaper,
        performance,
        power,
        night_light,
        gpu_app_prefs,
    }
}

/// Idempotently migrate legacy `notification_history.json` into the SQLite WAL `notifications` table
/// while loading the user's `zh_CN`, `wallpaper.json`, `performance.json`, and `power.json` state.
/// Returns `(UserDesktopState, imported_notification_count)`.
pub fn load_and_migrate_legacy_state(
    state_dir: &Path,
    store: &StateStore,
) -> Result<(UserDesktopState, usize), AppsStoreError> {
    let desktop_state = load_user_desktop_state_from(state_dir);

    if store.get_meta(LEGACY_NOTIF_MIGRATION_KEY)?.is_some() {
        return Ok((desktop_state, 0));
    }

    let notif_path = state_dir.join("notification_history.json");
    let mut imported = 0_usize;
    if notif_path.is_file()
        && let Ok(bytes) = fs::read(&notif_path)
        && let Ok(items) = serde_json::from_slice::<Vec<LegacyNotificationItem>>(&bytes)
    {
        for item in items.into_iter().rev() {
            let ts_ms = if item.timestamp > 0.0 {
                (item.timestamp * 1000.0) as i64
            } else {
                0
            };
            store.insert_notification(&NewNotification {
                external_id: item.id,
                app_name: item.app_name,
                app_icon: item.icon,
                summary: item.summary,
                body: item.body,
                category: item.category,
                urgency: item.urgency,
                actions: Vec::new(),
                timestamp_ms: ts_ms,
                read: true,
            })?;
            imported += 1;
        }
    }

    store.set_meta(LEGACY_NOTIF_MIGRATION_KEY, &imported.to_string())?;
    Ok((desktop_state, imported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omni_calculator_evaluates_math_hex_colors_and_unit_conversions() {
        let math = eval_omni_expression("1920 * 1.25").expect("eval 1920*1.25");
        assert_eq!(math.primary_output, "2400");

        let scale_4k = eval_omni_expression("3840 / 1.25").expect("eval 3840/1.25");
        assert_eq!(scale_4k.primary_output, "3072");

        let hex_color = eval_omni_expression("0x39C5BB").expect("eval 0x39C5BB");
        assert_eq!(hex_color.primary_output, "3786171");
        assert_eq!(
            hex_color.color.as_ref().map(|c| c.hex.as_str()),
            Some("#39C5BB")
        );

        let css_color = eval_omni_expression("#39c5bb").expect("eval #39c5bb");
        assert_eq!(css_color.primary_output, "#39C5BB");
        assert!(css_color.subtitle.contains("RGB(57, 197, 187)"));
        assert!(css_color.subtitle.contains("OKLCH("));

        let temp = eval_omni_expression("72F in C").expect("eval 72F in C");
        assert_eq!(temp.primary_output, "22.22 °C");

        let gib = eval_omni_expression("12809404416 B in GiB").expect("eval VRAM GiB");
        assert!(gib.primary_output.starts_with("11.929"), "got {}", gib.primary_output);
    }

    #[test]
    fn desktop_parser_and_bilingual_fuzzy_ranking_with_frecency_work() {
        let sample = "\
[Desktop Entry]
Type=Application
Name=Alacritty
Name[zh_CN]=Alacritty 终端
Comment=A fast, cross-platform, OpenGL terminal emulator
Comment[zh_CN]=极速 GPU 加速终端模拟器
Exec=alacritty %F
Icon=Alacritty
Terminal=false
Categories=System;TerminalEmulator;
Keywords=shell;prompt;command;终端;

[Desktop Action New]
Name=New Terminal
Exec=alacritty msg create-window
";
        let entry =
            parse_desktop_entry_str("Alacritty.desktop", Path::new("/usr/share/applications/Alacritty.desktop"), sample)
                .expect("parse Alacritty.desktop");
        assert_eq!(entry.name_en, "Alacritty");
        assert_eq!(entry.name_zh.as_deref(), Some("Alacritty 终端"));
        assert_eq!(entry.exec_argv, vec!["alacritty".to_string()]);
        assert_eq!(entry.localized_name("zh_CN"), "Alacritty 终端");

        let mut frec = HashMap::new();
        frec.insert(
            "Alacritty.desktop".to_string(),
            AppFrecency {
                launch_count: 15,
                last_launched_ms: 1_000_000,
            },
        );
        let hits_zh =
            rank_desktop_apps(std::slice::from_ref(&entry), "终端", &frec, 1_010_000, 5);
        assert_eq!(hits_zh.len(), 1);
        let hits_en = rank_desktop_apps(&[entry], "alcr", &frec, 1_010_000, 5);
        assert_eq!(hits_en.len(), 1);

        // Live XDG desktop scan sanity check
        let live_apps = scan_desktop_apps();
        assert!(!live_apps.is_empty(), "expected installed XDG .desktop apps on host");
    }

    #[test]
    fn reads_and_idempotently_migrates_live_user_state_readonly() {
        let live_dir = state_root_dir();
        if !live_dir.exists() {
            return;
        }
        let store = StateStore::open_in_memory().unwrap();
        let (state, first_import) =
            load_and_migrate_legacy_state(&live_dir, &store).expect("migrate legacy state");

        assert_eq!(state.language.ui_language, "zh_CN");
        assert!(state.power.lock_minutes > 0);

        // Second call must be strictly idempotent (0 duplicate imports!)
        let (_state2, second_import) =
            load_and_migrate_legacy_state(&live_dir, &store).expect("idempotent second run");
        assert_eq!(second_import, 0);
        if first_import > 0 {
            let stored = store.list_notifications(500, false).unwrap();
            assert_eq!(stored.len(), first_import);
        }
    }

    #[test]
    fn launch_desktop_app_succeeds_outside_tokio_runtime() {
        let sample = "[Desktop Entry]\nType=Application\nName=True\nExec=/usr/bin/true\nTerminal=false\n";
        let entry = parse_desktop_entry_str(
            "test-true.desktop",
            Path::new("/usr/share/applications/test-true.desktop"),
            sample,
        )
        .expect("parse synthetic .desktop");
        // Run on a plain OS thread with NO Tokio runtime (mirrors GTK4 main loop)
        let pid = std::thread::spawn(move || launch_desktop_app(&entry, GpuLaunchMode::Auto))
            .join()
            .expect("must not panic without a Tokio reactor")
            .expect("spawning /usr/bin/true should succeed");
        assert!(pid > 0);
    }

    #[test]
    fn launch_desktop_app_with_affinity_pins_child_cpus_allowed_list() {
        let out_file = env::temp_dir().join(format!(
            "selandia-launch-affinity-{}.txt",
            std::process::id()
        ));
        let _ = fs::remove_file(&out_file);

        let entry = DesktopAppEntry {
            desktop_id: "test-affinity.desktop".into(),
            desktop_path: PathBuf::from("/usr/share/applications/test-affinity.desktop"),
            name_en: "Affinity Probe".into(),
            name_zh: None,
            generic_name: None,
            comment_en: None,
            comment_zh: None,
            icon: None,
            exec_raw: format!("/bin/sh -c \"grep Cpus_allowed_list /proc/self/status > {}\"", out_file.display()),
            exec_argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                format!(
                    "grep Cpus_allowed_list /proc/self/status > '{}'",
                    out_file.display()
                ),
            ],
            working_dir: None,
            terminal: false,
            categories: vec![],
            keywords: vec![],
            startup_wm_class: None,
            prefers_dgpu: false,
        };

        let pid = launch_desktop_app_with_affinity(&entry, GpuLaunchMode::Auto, Some(&[0]))
            .expect("launch with CPU 0 affinity");
        assert!(pid > 0);

        let mut content = String::new();
        for _ in 0..40 {
            if let Ok(raw) = fs::read_to_string(&out_file)
                && !raw.trim().is_empty()
            {
                content = raw;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let _ = fs::remove_file(&out_file);

        let allowed = content
            .split_once(':')
            .map(|(_, v)| v.trim())
            .unwrap_or("");
        assert_eq!(
            allowed, "0",
            "expected child Cpus_allowed_list to be pinned to CPU 0, got: {content:?}"
        );
    }

    #[test]
    fn untrusted_hex_colors_and_deep_math_do_not_panic_or_overflow() {
        // Multi-byte UTF-8 payloads of byte length 3/6/8 must return None, never panic on slice.
        assert!(parse_hex_color("12🦀").is_none());
        assert!(parse_hex_color("1é2345").is_none());
        assert!(parse_hex_color("🦀").is_none());
        assert!(eval_omni_expression("#12🦀").is_none());
        assert!(eval_omni_expression("#1é2345").is_none());

        // Deeply nested parentheses / unary / exponentiation must abort cleanly at MAX_MATH_DEPTH.
        let deep_parens = format!("{}1{}", "(".repeat(200), ")".repeat(200));
        assert!(eval_omni_expression(&deep_parens).is_none());

        let deep_unary = format!("{}1", "-".repeat(200));
        assert!(eval_omni_expression(&deep_unary).is_none());
    }

    #[test]
    fn launch_plan_uses_systemd_user_scope_when_active_and_falls_back_cleanly() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = env::temp_dir().join(format!("selandia-launch-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let systemd_run = tmp.join("systemd-run");
        fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();
        // Non-executable `systemd-run` must be ignored
        fs::set_permissions(&systemd_run, fs::Permissions::from_mode(0o644)).unwrap();

        let path_str = tmp.to_string_lossy().into_owned();
        let entry = parse_desktop_entry_str(
            "steam.desktop",
            Path::new("/usr/share/applications/steam.desktop"),
            "[Desktop Entry]\nType=Application\nName=Steam\nExec=/usr/bin/steam -silent\nTerminal=false\n",
        )
        .unwrap();

        let sample_gpus = vec![
            GpuDeviceInfo {
                card_name: "card0".into(),
                sysfs_card_path: tmp.join("missing0"),
                sysfs_device_path: tmp.join("missing0/device"),
                render_node: None,
                pci_bdf: "0000:03:00.0".into(),
                vendor_id: "8086".into(),
                device_id: "e20b".into(),
                driver: "xe".into(),
                model_name: "Intel Arc B580".into(),
                has_connected_display: true,
            },
            GpuDeviceInfo {
                card_name: "card1".into(),
                sysfs_card_path: tmp.join("missing1"),
                sysfs_device_path: tmp.join("missing1/device"),
                render_node: None,
                pci_bdf: "0000:00:02.0".into(),
                vendor_id: "8086".into(),
                device_id: "7d67".into(),
                driver: "i915".into(),
                model_name: "Intel Arrow Lake Graphics".into(),
                has_connected_display: false,
            },
        ];

        let fallback = build_app_launch_spec_with_gpus(
            &entry,
            GpuLaunchMode::Dgpu,
            Some(&path_str),
            true,
            &sample_gpus,
        )
        .unwrap();
        assert!(!fallback.use_systemd_scope);
        assert_eq!(fallback.program, "/usr/bin/steam");
        assert_eq!(fallback.args, vec!["-silent"]);
        assert_eq!(
            fallback.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_03_00_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "8086:e20b".to_string()),
            ]
        );

        // Make `systemd-run` executable -> uses `--user --scope --slice=app.slice --quiet --collect --`
        fs::set_permissions(&systemd_run, fs::Permissions::from_mode(0o755)).unwrap();
        let scoped = build_app_launch_spec_with_gpus(
            &entry,
            GpuLaunchMode::Igpu,
            Some(&path_str),
            true,
            &sample_gpus,
        )
        .unwrap();
        assert!(scoped.use_systemd_scope);
        assert_eq!(scoped.program, "systemd-run");
        assert_eq!(
            scoped.args,
            vec![
                "--user",
                "--scope",
                "--slice=app.slice",
                "--quiet",
                "--collect",
                "--",
                "/usr/bin/steam",
                "-silent",
            ]
        );
        assert_eq!(
            scoped.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_00_02_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "8086:7d67".to_string()),
            ]
        );

        // If user systemd is inactive, even executable `systemd-run` falls back cleanly
        let no_systemd =
            build_app_launch_spec(&entry, GpuLaunchMode::Auto, Some(&path_str), false).unwrap();
        assert!(!no_systemd.use_systemd_scope);
        assert_eq!(no_systemd.program, "/usr/bin/steam");
        assert!(no_systemd.env_overrides.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gpu_offload_env_handles_all_multi_vendor_and_single_gpu_topologies() {
        let tmp = env::temp_dir().join(format!("selandia-gpu-offload-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        // Realistic AMD Ryzen APU sysfs on non-`00` PCI bus (`0000:c4:00.0`) behind `0000:00:08.1`
        // with 4 GiB UMA carveout + `0x1022` SoC sibling function.
        let nbio_dir = tmp.join("devices/pci0000:00/0000:00:08.1");
        let amd_apu_dev = nbio_dir.join("0000:c4:00.0");
        let amd_soc_sib = nbio_dir.join("0000:c4:00.2");
        fs::create_dir_all(&amd_apu_dev).unwrap();
        fs::create_dir_all(&amd_soc_sib).unwrap();
        fs::write(nbio_dir.join("vendor"), "0x1022\n").unwrap();
        fs::write(nbio_dir.join("class"), "0x060400\n").unwrap();
        fs::write(amd_apu_dev.join("vendor"), "0x1002\n").unwrap();
        fs::write(
            amd_apu_dev.join("mem_info_vram_total"),
            format!("{}\n", 4_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(
            amd_apu_dev.join("mem_info_gtt_total"),
            format!("{}\n", 16_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(amd_soc_sib.join("vendor"), "0x1022\n").unwrap();

        // Realistic AMD discrete Radeon RX sysfs (`0000:03:00.0`) with Navi switch + `pcie_bw`
        let navi_sw = tmp.join("devices/pci0000:00/0000:00:01.1/0000:01:00.0/0000:02:00.0");
        let amd_dgpu_dev = navi_sw.join("0000:03:00.0");
        fs::create_dir_all(&amd_dgpu_dev).unwrap();
        fs::write(navi_sw.join("vendor"), "0x1002\n").unwrap();
        fs::write(navi_sw.join("class"), "0x060400\n").unwrap();
        fs::write(amd_dgpu_dev.join("mem_info_vram_vendor"), "hynix\n").unwrap();
        fs::write(amd_dgpu_dev.join("pcie_bw"), "0 0 512\n").unwrap();

        let mk_gpu = |card: &str, dev_dir: PathBuf, bdf: &str, vid: &str, did: &str, drv: &str| {
            GpuDeviceInfo {
                card_name: card.into(),
                sysfs_card_path: tmp.join(card),
                sysfs_device_path: dev_dir,
                render_node: None,
                pci_bdf: bdf.into(),
                vendor_id: vid.into(),
                device_id: did.into(),
                driver: drv.into(),
                model_name: format!("{vid}:{did}"),
                has_connected_display: card == "card0",
            }
        };

        let intel_igpu = mk_gpu(
            "card0",
            tmp.join("missing/intel_igpu"),
            "0000:00:02.0",
            "8086",
            "7d67",
            "i915",
        );
        let intel_arc = mk_gpu(
            "card1",
            tmp.join("missing/intel_arc"),
            "0000:03:00.0",
            "8086",
            "e20b",
            "xe",
        );
        let amd_igpu = mk_gpu(
            "card0",
            amd_apu_dev,
            "0000:c4:00.0",
            "1002",
            "15bf",
            "amdgpu",
        );
        let amd_dgpu = mk_gpu(
            "card1",
            amd_dgpu_dev,
            "0000:03:00.0",
            "1002",
            "744c",
            "amdgpu",
        );
        let nvidia_prop = mk_gpu(
            "card1",
            tmp.join("missing/nvidia"),
            "0000:01:00.0",
            "10de",
            "2786",
            "nvidia",
        );
        let nvidia_nouveau = mk_gpu(
            "card1",
            tmp.join("missing/nouveau"),
            "0000:01:00.0",
            "10de",
            "2786",
            "nouveau",
        );

        let app_default = DesktopAppEntry {
            desktop_id: "vkcube.desktop".into(),
            desktop_path: PathBuf::from("/usr/share/applications/vkcube.desktop"),
            name_en: "VkCube".into(),
            name_zh: None,
            generic_name: None,
            comment_en: None,
            comment_zh: None,
            icon: None,
            exec_raw: "vkcube".into(),
            exec_argv: vec!["vkcube".into()],
            working_dir: None,
            terminal: false,
            categories: vec![],
            keywords: vec![],
            startup_wm_class: None,
            prefers_dgpu: false,
        };
        let mut app_prefers_dgpu = app_default.clone();
        app_prefers_dgpu.prefers_dgpu = true;

        // 1. Intel iGPU + Intel Arc dGPU
        let intel_pair = vec![intel_igpu.clone(), intel_arc.clone()];
        let spec_dgpu = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Dgpu,
            None,
            false,
            &intel_pair,
        )
        .unwrap();
        assert_eq!(
            spec_dgpu.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_03_00_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "8086:e20b".to_string()),
            ]
        );
        let spec_igpu = build_app_launch_spec_with_gpus(
            &app_prefers_dgpu,
            GpuLaunchMode::Igpu,
            None,
            false,
            &intel_pair,
        )
        .unwrap();
        assert_eq!(
            spec_igpu.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_00_02_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "8086:7d67".to_string()),
            ]
        );

        // 2. AMD Ryzen APU (4 GiB UMA on bus c4) + AMD Radeon dGPU
        let amd_pair = vec![amd_igpu.clone(), amd_dgpu.clone()];
        let spec_amd_dgpu = build_app_launch_spec_with_gpus(
            &app_prefers_dgpu,
            GpuLaunchMode::Auto,
            None,
            false,
            &amd_pair,
        )
        .unwrap();
        assert_eq!(
            spec_amd_dgpu.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_03_00_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "1002:744c".to_string()),
            ]
        );
        let spec_amd_igpu = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Igpu,
            None,
            false,
            &amd_pair,
        )
        .unwrap();
        assert_eq!(
            spec_amd_igpu.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_c4_00_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "1002:15bf".to_string()),
            ]
        );

        // 3. Intel iGPU + NVIDIA proprietary dGPU (and nouveau Mesa dGPU)
        let intel_nv_pair = vec![intel_igpu.clone(), nvidia_prop.clone()];
        let spec_intel_nv = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Dgpu,
            None,
            false,
            &intel_nv_pair,
        )
        .unwrap();
        assert_eq!(
            spec_intel_nv.env_overrides,
            vec![
                ("__NV_PRIME_RENDER_OFFLOAD", "1".to_string()),
                ("__GLX_VENDOR_LIBRARY_NAME", "nvidia".to_string()),
                ("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string()),
                ("DRI_PRIME", "1".to_string()),
            ]
        );
        assert_eq!(spec_intel_nv.env_removals, vec!["MESA_VK_DEVICE_SELECT"]);

        let spec_intel_nv_igpu = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Igpu,
            None,
            false,
            &intel_nv_pair,
        )
        .unwrap();
        assert_eq!(
            spec_intel_nv_igpu.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_00_02_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "8086:7d67".to_string()),
            ]
        );
        assert_eq!(
            spec_intel_nv_igpu.env_removals,
            vec![
                "__NV_PRIME_RENDER_OFFLOAD",
                "__GLX_VENDOR_LIBRARY_NAME",
                "__VK_LAYER_NV_optimus",
            ]
        );

        let intel_nouveau_pair = vec![intel_igpu.clone(), nvidia_nouveau];
        let spec_nouveau = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Dgpu,
            None,
            false,
            &intel_nouveau_pair,
        )
        .unwrap();
        assert_eq!(
            spec_nouveau.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_01_00_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "10de:2786".to_string()),
            ]
        );

        // 4. AMD Ryzen APU + NVIDIA proprietary dGPU
        let amd_nv_pair = vec![amd_igpu.clone(), nvidia_prop.clone()];
        let spec_amd_nv_dgpu = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Dgpu,
            None,
            false,
            &amd_nv_pair,
        )
        .unwrap();
        assert_eq!(
            spec_amd_nv_dgpu.env_overrides,
            vec![
                ("__NV_PRIME_RENDER_OFFLOAD", "1".to_string()),
                ("__GLX_VENDOR_LIBRARY_NAME", "nvidia".to_string()),
                ("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string()),
                ("DRI_PRIME", "1".to_string()),
            ]
        );
        let spec_amd_nv_igpu = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Igpu,
            None,
            false,
            &amd_nv_pair,
        )
        .unwrap();
        assert_eq!(
            spec_amd_nv_igpu.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_c4_00_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "1002:15bf".to_string()),
            ]
        );

        // 5. Single-GPU and zero-GPU systems must never force an invalid PCI address or `DRI_PRIME=1`
        for single in [
            vec![intel_igpu],
            vec![amd_igpu],
            vec![amd_dgpu.clone()],
            vec![nvidia_prop],
            Vec::new(),
        ] {
            for mode in [GpuLaunchMode::Auto, GpuLaunchMode::Igpu, GpuLaunchMode::Dgpu] {
                let s = build_app_launch_spec_with_gpus(&app_prefers_dgpu, mode, None, false, &single)
                    .unwrap();
                assert!(
                    s.env_overrides.is_empty(),
                    "single/empty GPU topology must not force offload overrides: {:?} -> {:?}",
                    single,
                    s.env_overrides
                );
            }
        }

        // 6. Dual identical discrete GPUs: `DRI_PRIME=pci-...` still targets exact slot,
        //    `MESA_VK_DEVICE_SELECT` is omitted (non-unique vendor:device), and `Igpu` degrades cleanly.
        let mut amd_dgpu_2 = amd_dgpu.clone();
        amd_dgpu_2.card_name = "card2".into();
        amd_dgpu_2.pci_bdf = "0000:05:00.0".into();
        let identical_dual = vec![amd_dgpu, amd_dgpu_2];
        let spec_dup_dgpu = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Dgpu,
            None,
            false,
            &identical_dual,
        )
        .unwrap();
        assert_eq!(
            spec_dup_dgpu.env_overrides,
            vec![("DRI_PRIME", "pci-0000_03_00_0".to_string())]
        );
        let spec_no_igpu = build_app_launch_spec_with_gpus(
            &app_default,
            GpuLaunchMode::Igpu,
            None,
            false,
            &identical_dual,
        )
        .unwrap();
        assert!(spec_no_igpu.env_overrides.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn desktop_parser_enforces_try_exec_only_show_in_and_not_show_in() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = env::temp_dir().join(format!("selandia-desktop-filter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let helper_bin = tmp.join("my-existing-helper");
        fs::write(&helper_bin, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&helper_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let search = tmp.to_string_lossy().into_owned();
        let p = Path::new("/usr/share/applications/test.desktop");

        // 1. TryExec missing or non-executable -> rejected; existing executable -> accepted
        let missing_try = "[Desktop Entry]\nType=Application\nName=Foo\nTryExec=does-not-exist-xyz\nExec=foo\n";
        assert!(parse_desktop_entry_with_path("foo.desktop", p, missing_try, Some(&search)).is_none());

        let ok_try = "[Desktop Entry]\nType=Application\nName=Foo\nTryExec=my-existing-helper\nExec=foo\n";
        assert!(parse_desktop_entry_with_path("foo.desktop", p, ok_try, Some(&search)).is_some());

        // 2. OnlyShowIn filters out GNOME/KDE/XFCE-only tools, keeps Niri/wlroots/universal
        for desktop in ["GNOME;", "KDE;", "XFCE;"] {
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=Tool\nOnlyShowIn={desktop}\nExec=tool\n"
            );
            assert!(
                parse_desktop_entry_with_path("tool.desktop", p, &content, Some(&search)).is_none(),
                "expected OnlyShowIn={desktop} to be filtered"
            );
        }
        for desktop in ["Niri;", "wlroots;", "GNOME;Niri;"] {
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=Tool\nOnlyShowIn={desktop}\nExec=tool\n"
            );
            assert!(
                parse_desktop_entry_with_path("tool.desktop", p, &content, Some(&search)).is_some(),
                "expected OnlyShowIn={desktop} to be kept"
            );
        }

        // 3. NotShowIn rejects Niri/wlroots while keeping KDE-excluded tools
        for desktop in ["Niri;", "wlroots;"] {
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=Hidden\nNotShowIn={desktop}\nExec=hid\n"
            );
            assert!(
                parse_desktop_entry_with_path("hid.desktop", p, &content, Some(&search)).is_none(),
                "expected NotShowIn={desktop} to be filtered"
            );
        }
        let kde_excl = "[Desktop Entry]\nType=Application\nName=Ok\nNotShowIn=KDE;\nExec=ok\n";
        assert!(parse_desktop_entry_with_path("ok.desktop", p, kde_excl, Some(&search)).is_some());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn omni_eval_supports_math_funcs_css_colors_and_desktop_units() {
        // Constants & math functions (including depth limit & domain errors returning None)
        let pi_res = eval_omni_expression("pi").unwrap();
        assert!(pi_res.primary_output.starts_with("3.14159"));
        assert!(eval_omni_expression("e").unwrap().primary_output.starts_with("2.71828"));
        assert_eq!(eval_omni_expression("sqrt(144)").unwrap().primary_output, "12");
        assert_eq!(eval_omni_expression("abs(-42.5)").unwrap().primary_output, "42.5");
        assert_eq!(eval_omni_expression("round(3.6)").unwrap().primary_output, "4");
        assert_eq!(eval_omni_expression("floor(3.9)").unwrap().primary_output, "3");
        assert_eq!(eval_omni_expression("ceil(3.1)").unwrap().primary_output, "4");
        assert_eq!(eval_omni_expression("sin(0)").unwrap().primary_output, "0");
        assert_eq!(eval_omni_expression("cos(0)").unwrap().primary_output, "1");
        assert_eq!(eval_omni_expression("log2(1024)").unwrap().primary_output, "10");
        assert_eq!(eval_omni_expression("log10(1000)").unwrap().primary_output, "3");
        assert!(eval_omni_expression("sqrt(-1)").is_none());
        assert!(eval_omni_expression("log2(0)").is_none());

        // Colors: #rgb, #rrggbb, rgb(...), hsl(...)
        let short_hex = eval_omni_expression("#0af").unwrap();
        assert_eq!(short_hex.primary_output, "#00AAFF");
        assert!(short_hex.color.is_some());

        let full_hex = eval_omni_expression("#39C5BB").unwrap();
        let sw = full_hex.color.unwrap();
        assert_eq!((sw.r, sw.g, sw.b), (57, 197, 187));
        assert!(sw.hsl_summary.starts_with("HSL("));
        assert!(sw.oklch_summary.starts_with("OKLCH("));

        let rgb_res = eval_omni_expression("rgb(57, 197, 187)").unwrap();
        assert_eq!(rgb_res.primary_output, "#39C5BB");
        assert_eq!(rgb_res.color.as_ref().unwrap().hex, "#39C5BB");

        let hsl_cyan = eval_omni_expression("hsl(180, 100%, 50%)").unwrap();
        assert_eq!(hsl_cyan.primary_output, "#00FFFF");
        let hsl_swatch = hsl_cyan.color.unwrap();
        assert_eq!((hsl_swatch.r, hsl_swatch.g, hsl_swatch.b), (0, 255, 255));
        assert!(hsl_swatch.hsl_summary.contains("180°"));
        assert!(hsl_swatch.oklch_summary.starts_with("OKLCH("));
        assert!(eval_omni_expression("rgb(999, 0, 0)").is_none());
        assert!(eval_omni_expression("hsl(120, 150%, 50%)").is_none());

        // Developer & desktop unit conversions
        assert_eq!(eval_omni_expression("160hz in ms").unwrap().primary_output, "6.25 ms");
        assert_eq!(eval_omni_expression("6.25ms to hz").unwrap().primary_output, "160 Hz");
        assert_eq!(eval_omni_expression("24px in rem").unwrap().primary_output, "1.5 rem");
        assert_eq!(eval_omni_expression("2rem to px").unwrap().primary_output, "32 px");
        assert_eq!(eval_omni_expression("2 GiB in MiB").unwrap().primary_output, "2048 MiB");
        assert_eq!(eval_omni_expression("1024 KiB in MiB").unwrap().primary_output, "1 MiB");
        assert_eq!(eval_omni_expression("1 TiB in GiB").unwrap().primary_output, "1024 GiB");
        assert_eq!(eval_omni_expression("100°C in °F").unwrap().primary_output, "212 °F");
        assert_eq!(eval_omni_expression("10 km in mi").unwrap().primary_output, "6.2137 mi");
        assert_eq!(eval_omni_expression("100 kg in lb").unwrap().primary_output, "220.4623 lb");
        assert_eq!(eval_omni_expression("10 inch in cm").unwrap().primary_output, "25.4 cm");
    }

    #[test]
    fn fuzz_eval_omni_expression_never_panics_over_1200_inputs() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let edge_cases = [
            "",
            "=",
            "#",
            "#zzzzzz",
            "rgb(",
            "rgb(,,)",
            "hsl(NaN, NaN%, NaN%)",
            "160hz in",
            "0hz in ms",
            "0ms in hz",
            "1 / 0",
            "2 ** 100000",
            &format!("{}1{}", "(".repeat(128), ")".repeat(128)),
            "pi * sqrt(-1)",
            "é()",
            "1<<999999999",
            "9999999999999999999999999999 in hex",
        ];
        for s in edge_cases {
            let _ = eval_omni_expression(s);
        }

        let tokens = [
            "0", "1", "9", ".", "_", "+", "-", "*", "/", "^", "(", ")", ",", "#", "x", "rgb(",
            "hsl(", "sqrt(", "log2(", "pi", "hz", "ms", "px", "rem", "GiB", " in ", " to ", "°C",
            "°F", "\u{3C0}", "\u{1F431}", "\0", "NaN", "Inf", "%", " ",
        ];
        for _ in 0..1200 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let len = ((seed >> 24) as usize % 20) + 1;
            let mut q = String::new();
            for _ in 0..len {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                q.push_str(tokens[(seed >> 40) as usize % tokens.len()]);
            }
            let _ = eval_omni_expression(&q);
        }
    }

    #[test]
    fn desktop_scanner_survives_symlink_cycles_broken_links_and_oversized_files() {
        use std::os::unix::fs::symlink;

        let dir = env::temp_dir().join(format!(
            "selandia-desktop-cycle-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        fs::write(
            dir.join("valid.desktop"),
            "[Desktop Entry]\nType=Application\nName=Valid App\nExec=sh\n",
        )
        .unwrap();
        // Cyclic directory symlink pointing back to root
        symlink(&dir, dir.join("loop")).unwrap();
        // Broken symlink `.desktop`
        symlink(dir.join("missing.desktop"), dir.join("broken.desktop")).unwrap();
        // Oversized > 256 KiB `.desktop`
        let giant = vec![b'#'; MAX_DESKTOP_FILE_BYTES + 1024];
        fs::write(dir.join("giant.desktop"), giant).unwrap();

        let apps = scan_desktop_apps_in(std::slice::from_ref(&dir));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].desktop_id, "valid.desktop");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn omni_ray_sqlite_clipboard_and_notification_pruning_roundtrip() {
        use crate::db::MAX_NOTIFICATION_ENTRIES;

        let dir = env::temp_dir().join(format!(
            "selandia-omni-sqlite-roundtrip-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("state.db");

        let store = StateStore::open_wal(&db_path).expect("open WAL store");

        // 1. Insert pinned + unpinned clipboard rows (UTF-8 text + PNG header payloads)
        let mut png_a = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png_a.extend_from_slice(&13_u32.to_be_bytes());
        png_a.extend_from_slice(b"IHDR");
        png_a.extend_from_slice(&3840_u32.to_be_bytes());
        png_a.extend_from_slice(&2160_u32.to_be_bytes());
        png_a.extend_from_slice(b"pinned-frame");

        let mut png_b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png_b.extend_from_slice(&13_u32.to_be_bytes());
        png_b.extend_from_slice(b"IHDR");
        png_b.extend_from_slice(&1920_u32.to_be_bytes());
        png_b.extend_from_slice(&1080_u32.to_be_bytes());
        png_b.extend_from_slice(b"transient-frame");

        let id_pinned_text = store
            .record_clipboard("text/plain;charset=utf-8", b"pinned-secret-note", 100)
            .unwrap();
        assert!(store.set_clipboard_pinned(id_pinned_text, true).unwrap());

        let id_pinned_png = store.record_clipboard("image/png", &png_a, 200).unwrap();
        assert!(store.set_clipboard_pinned(id_pinned_png, true).unwrap());

        let id_unpinned_text = store
            .record_clipboard("text/plain;charset=utf-8", b"transient-scratch-100%", 300)
            .unwrap();
        let id_unpinned_png = store.record_clipboard("image/png", &png_b, 400).unwrap();

        let summaries = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(summaries.len(), 4);
        assert_eq!(
            store.search_clipboard_summaries("100%", 10).unwrap()[0].id,
            id_unpinned_text
        );
        let pinned_png_summary = summaries.iter().find(|s| s.id == id_pinned_png).unwrap();
        assert_eq!(pinned_png_summary.dimensions(), Some((3840, 2160)));
        assert_eq!(pinned_png_summary.payload_len, png_a.len());

        // 2. Lazy payload fetch returns exact bytes without inflating summary scans
        assert_eq!(
            store.get_clipboard_payload(id_pinned_png).unwrap().as_deref(),
            Some(png_a.as_slice())
        );
        assert_eq!(
            store
                .get_clipboard_payload(id_unpinned_text)
                .unwrap()
                .as_deref(),
            Some(b"transient-scratch-100%".as_slice())
        );

        // 3. Clearing unpinned preserves pinned text + pinned PNG while purging transient rows
        assert_eq!(store.clear_unpinned_clipboard().unwrap(), 2);
        let remaining = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().all(|s| s.pinned));
        assert!(remaining.iter().any(|s| s.id == id_pinned_text));
        assert!(remaining.iter().any(|s| s.id == id_pinned_png));
        assert!(store.get_clipboard_payload(id_unpinned_png).unwrap().is_none());

        // 4. Evaluate chained math + unit + CSS-color Omni-Ray expressions
        let chained_px = eval_omni_expression("((24 * 2) + 12) px in rem").unwrap();
        assert_eq!(chained_px.primary_output, "3.75 rem");
        let chained_vram = eval_omni_expression("(1024 * 2 + 512) MiB in GiB").unwrap();
        assert_eq!(chained_vram.primary_output, "2.5 GiB");
        let chained_hz = eval_omni_expression("sqrt(144) * 20 hz in ms").unwrap();
        assert_eq!(chained_hz.primary_output, "4.1667 ms");
        let pow_mem = eval_omni_expression("2 ** 10 KiB in MiB").unwrap();
        assert_eq!(pow_mem.primary_output, "1 MiB");

        let css_hex = eval_omni_expression("#39c5bb").unwrap();
        assert_eq!(css_hex.primary_output, "#39C5BB");
        assert!(css_hex.subtitle.contains("RGB(57, 197, 187)"));
        assert!(css_hex.subtitle.contains("OKLCH("));
        let css_rgb = eval_omni_expression("rgb(57, 197, 187)").unwrap();
        assert_eq!(css_rgb.primary_output, "#39C5BB");
        let css_hsl = eval_omni_expression("hsl(180, 100%, 50%)").unwrap();
        assert_eq!(css_hsl.primary_output, "#00FFFF");

        // 5. Burst-insert 600 notifications -> exact 500-entry retention cap + clean WAL checkpoint
        for i in 0..600_i64 {
            store
                .insert_notification(&NewNotification {
                    external_id: Some(i as u32),
                    app_name: "selandia-test".into(),
                    app_icon: "dialog-information".into(),
                    summary: format!("notif-{i}"),
                    body: "roundtrip".into(),
                    category: "system".into(),
                    urgency: 1,
                    actions: Vec::new(),
                    timestamp_ms: 10_000 + i,
                    read: i % 2 == 0,
                })
                .unwrap();
        }
        let stored_notifs = store.list_notifications(1_000, false).unwrap();
        assert_eq!(stored_notifs.len(), MAX_NOTIFICATION_ENTRIES);
        assert_eq!(stored_notifs[0].summary, "notif-599");
        assert_eq!(stored_notifs[MAX_NOTIFICATION_ENTRIES - 1].summary, "notif-100");
        assert_eq!(store.unread_notification_count().unwrap(), 250);

        store.checkpoint_wal_passive().expect("clean passive WAL checkpoint");
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_launch_profile_wraps_gamemode_mangohud_wayland_custom_env_and_gpu_offload() {
        use std::collections::BTreeMap;
        use std::os::unix::fs::PermissionsExt;

        let tmp = env::temp_dir().join(format!(
            "selandia-launch-recipe-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        for bin in ["systemd-run", "gamemoderun", "mangohud", "alacritty"] {
            let p = tmp.join(bin);
            fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path_str = tmp.to_string_lossy().into_owned();

        let entry = parse_desktop_entry_str(
            "cyber-game.desktop",
            Path::new("/usr/share/applications/cyber-game.desktop"),
            "[Desktop Entry]\nType=Application\nName=CyberGame\nExec=/usr/games/cyber -dx12\nTerminal=false\n",
        )
        .unwrap();

        let gpus = vec![
            GpuDeviceInfo {
                card_name: "card0".into(),
                sysfs_card_path: tmp.join("missing0"),
                sysfs_device_path: tmp.join("missing0/device"),
                render_node: None,
                pci_bdf: "0000:00:02.0".into(),
                vendor_id: "8086".into(),
                device_id: "7d67".into(),
                driver: "i915".into(),
                model_name: "Intel Integrated".into(),
                has_connected_display: false,
            },
            GpuDeviceInfo {
                card_name: "card1".into(),
                sysfs_card_path: tmp.join("missing1"),
                sysfs_device_path: tmp.join("missing1/device"),
                render_node: None,
                pci_bdf: "0000:03:00.0".into(),
                vendor_id: "8086".into(),
                device_id: "e20b".into(),
                driver: "xe".into(),
                model_name: "Intel Arc B580".into(),
                has_connected_display: true,
            },
        ];

        let mut custom_env = BTreeMap::new();
        custom_env.insert("DXVK_HUD".to_string(), "fps,frametimes".to_string());
        custom_env.insert("LD_PRELOAD".to_string(), "/tmp/bad.so".to_string());
        custom_env.insert("BAD_VAL".to_string(), "one\ntwo".to_string());

        let profile = AppLaunchProfile {
            gamemode: true,
            mangohud: true,
            force_wayland: true,
            custom_env,
        };

        let spec = build_app_launch_spec_with_gpus_and_profile(
            &entry,
            GpuLaunchMode::Dgpu,
            Some(&path_str),
            true,
            &gpus,
            &profile,
        )
        .unwrap();

        assert!(spec.use_systemd_scope);
        assert_eq!(spec.program, "systemd-run");
        assert_eq!(
            spec.args,
            vec![
                "--user",
                "--scope",
                "--slice=app.slice",
                "--quiet",
                "--collect",
                "--",
                "gamemoderun",
                "mangohud",
                "/usr/games/cyber",
                "-dx12",
            ]
        );
        assert_eq!(
            spec.env_overrides,
            vec![
                ("DRI_PRIME", "pci-0000_03_00_0".to_string()),
                ("MESA_VK_DEVICE_SELECT", "8086:e20b".to_string()),
                ("PROTON_ENABLE_WAYLAND", "1".to_string()),
                ("SDL_VIDEODRIVER", "wayland".to_string()),
                ("ELECTRON_OZONE_PLATFORM_HINT", "wayland".to_string()),
            ]
        );
        assert_eq!(
            spec.custom_env_overrides,
            vec![("DXVK_HUD".to_string(), "fps,frametimes".to_string())]
        );

        // Missing gamemoderun/mangohud in PATH degrades gracefully without failing or wrapping
        let empty_bin_dir = tmp.join("empty_bin");
        fs::create_dir_all(&empty_bin_dir).unwrap();
        let empty_path = empty_bin_dir.to_string_lossy().into_owned();
        let degraded = build_app_launch_spec_with_gpus_and_profile(
            &entry,
            GpuLaunchMode::Auto,
            Some(&empty_path),
            false,
            &gpus,
            &profile,
        )
        .unwrap();
        assert_eq!(degraded.program, "/usr/games/cyber");
        assert_eq!(degraded.args, vec!["-dx12"]);
        assert_eq!(
            degraded.env_overrides,
            vec![
                ("PROTON_ENABLE_WAYLAND", "1".to_string()),
                ("SDL_VIDEODRIVER", "wayland".to_string()),
                ("ELECTRON_OZONE_PLATFORM_HINT", "wayland".to_string()),
            ]
        );

        // Terminal=true wraps gamemoderun/mangohud inside the terminal invocation
        let mut term_entry = entry.clone();
        term_entry.terminal = true;
        let term_spec = build_app_launch_spec_with_gpus_and_profile(
            &term_entry,
            GpuLaunchMode::Auto,
            Some(&path_str),
            false,
            &gpus,
            &profile,
        )
        .unwrap();
        assert_eq!(term_spec.program, "alacritty");
        assert_eq!(
            term_spec.args,
            vec!["-e", "gamemoderun", "mangohud", "/usr/games/cyber", "-dx12"]
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
