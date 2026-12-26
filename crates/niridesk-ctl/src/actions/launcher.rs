//! Zero-Python `execvp` application launcher and `mimeapps.list` default-handler resolver.
//!
//! - **Owns**: `resolve_launch_plan`, `candidate_apps_for_category`, `mimeapps.list` parsing,
//!   `.desktop` `Exec=` extraction, Alacritty default theme config lookup, and `$PATH` executable search.
//! - **Does NOT own**: CLI RPC dispatch (`dispatch.rs`) or terminal formatting (`format_human.rs`).
//! - **Safety invariants**: Rejects symlinks for `components.json`, skips NUL/control/Bidi-containing
//!   and path-traversal desktop IDs, resolves binaries strictly from absolute `PATH` segments without
//!   `..` or control bytes, and wraps TUI tools (`yazi`, `nvim`) in the user's terminal without a TTY.

use std::env;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use super::{CtlError, LaunchPlan};
use crate::cli::{LaunchCategory, is_bidi_format_char, sanitize_terminal_text};

/// Resolve a fast zero-Python [`LaunchPlan`] for `niridesk-ctl launch <category>`.
pub fn resolve_launch_plan(
    category: LaunchCategory,
    extra_args: &[String],
    search_path_override: Option<&str>,
    stdin_is_tty: bool,
) -> Result<LaunchPlan, CtlError> {
    let candidates = candidate_apps_for_category(category, search_path_override.is_none());

    let mut chosen: Option<PathBuf> = None;
    for cand in &candidates {
        if let Some(bin) = resolve_binary_spec(cand, search_path_override) {
            chosen = Some(bin);
            break;
        }
    }

    let Some(program) = chosen else {
        return Err(CtlError::AppNotFound {
            category: category.as_slug(),
            candidates: sanitize_terminal_text(&candidates.join(", ")),
        });
    };

    if let Some(bad_arg) = extra_args.iter().find(|a| a.contains('\0')) {
        return Err(CtlError::ExecFailed {
            program: sanitize_terminal_text(&program.display().to_string()),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "argument contains NUL byte: {}",
                    sanitize_terminal_text(bad_arg)
                ),
            ),
        });
    }

    let bin_name = program
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();

    // Terminal-hosted TUI tools (`yazi`, `nvim`) launched from a Niri hotkey (no controlling TTY)
    // must be wrapped inside the user's terminal emulator so they render a window immediately.
    if !stdin_is_tty
        && matches!(bin_name, "yazi" | "nvim")
        && category != LaunchCategory::Terminal
        && let Ok(term_plan) =
            resolve_launch_plan(LaunchCategory::Terminal, &[], search_path_override, true)
    {
        let term_name = term_plan
            .program
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let mut args = term_plan.args;
        match term_name {
            "foot" | "kitty" => args.push("--".to_string()),
            "wezterm" => {
                args.push("start".to_string());
                args.push("--".to_string());
            }
            _ => args.push("-e".to_string()),
        }
        args.push(program.display().to_string());
        args.extend_from_slice(extra_args);
        return Ok(LaunchPlan {
            program: term_plan.program,
            args,
        });
    }

    let mut args = Vec::new();
    if category == LaunchCategory::Terminal
        && bin_name == "alacritty"
        && search_path_override.is_none()
        && !extra_args
            .iter()
            .any(|a| a == "--config-file" || a.starts_with("--config-file="))
        && !user_alacritty_config_exists()
        && let Some(cfg_file) = default_alacritty_theme_config()
    {
        args.push("--config-file".to_string());
        args.push(cfg_file.display().to_string());
    }
    args.extend_from_slice(extra_args);

    Ok(LaunchPlan { program, args })
}

fn candidate_apps_for_category(category: LaunchCategory, honor_env_and_state: bool) -> Vec<String> {
    let mut list: Vec<String> = Vec::with_capacity(8);

    if honor_env_and_state {
        match category {
            LaunchCategory::Terminal => {
                push_env_candidate(&mut list, "NIRIDESK_TERMINAL");
                push_env_candidate(&mut list, "TERMINAL");
                if let Some(pref) = read_state_component_pref("terminal") {
                    push_unique(&mut list, pref);
                }
                if let Some(xdg_bin) =
                    resolve_xdg_default_app_binary(&["x-scheme-handler/terminal"])
                {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Files => {
                push_env_candidate(&mut list, "NIRIDESK_FILES");
                push_env_candidate(&mut list, "FILE_MANAGER");
                if let Some(xdg_bin) = resolve_xdg_default_app_binary(&["inode/directory"]) {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Browser => {
                push_env_candidate(&mut list, "NIRIDESK_BROWSER");
                push_env_candidate(&mut list, "BROWSER");
                if let Some(xdg_bin) = resolve_xdg_default_app_binary(&[
                    "x-scheme-handler/https",
                    "x-scheme-handler/http",
                    "text/html",
                ]) {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Editor => {
                push_env_candidate(&mut list, "NIRIDESK_EDITOR");
                push_env_candidate(&mut list, "VISUAL");
                push_env_candidate(&mut list, "EDITOR");
                if let Some(xdg_bin) = resolve_xdg_default_app_binary(&["text/plain"]) {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Input => {}
        }
    }

    let defaults: &[&str] = match category {
        LaunchCategory::Terminal => &["alacritty", "kitty", "foot", "ghostty", "wezterm"],
        LaunchCategory::Files => &["nautilus", "yazi", "thunar"],
        LaunchCategory::Browser => &["firefox", "chromium", "google-chrome-stable", "brave"],
        LaunchCategory::Editor => &["antigravity", "zeditor", "zed", "nvim"],
        LaunchCategory::Input => &["fcitx5-config-qt", "fcitx5-configtool"],
    };

    for &item in defaults {
        push_unique(&mut list, item.to_string());
    }
    list
}

fn is_safe_bin_token(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.starts_with('-')
        && !raw.chars().any(|c| c.is_control() || is_bidi_format_char(c))
}

fn push_env_candidate(out: &mut Vec<String>, key: &str) {
    if let Ok(raw) = env::var(key) {
        let trimmed = raw.trim();
        if let Some(first_word) = trimmed.split_whitespace().next()
            && is_safe_bin_token(first_word)
        {
            push_unique(out, first_word.to_string());
        }
    }
}

fn push_unique(out: &mut Vec<String>, candidate: String) {
    if !candidate.is_empty() && !out.iter().any(|existing| existing == &candidate) {
        out.push(candidate);
    }
}

fn safe_xdg_dir(env_key: &str, home_fallback_rel: &str) -> Option<PathBuf> {
    if let Some(val) = env::var_os(env_key).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(val);
        if is_safe_exec_path(&p) {
            return Some(p);
        }
    }
    let home = PathBuf::from(env::var_os("HOME").filter(|s| !s.is_empty())?);
    if !is_safe_exec_path(&home) {
        return None;
    }
    Some(home.join(home_fallback_rel))
}

fn read_state_component_pref(key: &str) -> Option<String> {
    let state_base = safe_xdg_dir("XDG_STATE_HOME", ".local/state")?;
    let path = state_base.join("niridesk/components.json");
    let raw = super::read_string_bounded(&path, 256 * 1024, true)?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get(key)?.as_str().map(str::to_string)
}

/// Resolve the user's `xdg-mime` / `mimeapps.list` default `.desktop` handler into its launchable
/// executable name (<0.1ms pure file read, zero subprocess overhead) so Studio's Default Apps
/// card directly governs `Mod+Return` / `Mod+E` / `Mod+W` / `Mod+C`.
fn resolve_xdg_default_app_binary(mime_types: &[&str]) -> Option<String> {
    let mut mimeapps_paths = Vec::new();
    if let Some(cfg) = safe_xdg_dir("XDG_CONFIG_HOME", ".config") {
        mimeapps_paths.push(cfg.join("mimeapps.list"));
    }
    if let Some(data) = safe_xdg_dir("XDG_DATA_HOME", ".local/share") {
        mimeapps_paths.push(data.join("applications/mimeapps.list"));
    }
    let desktop_id = mimeapps_paths
        .iter()
        .find_map(|p| parse_mimeapps_default(p, mime_types))?;
    resolve_desktop_entry_exec_bin(&desktop_id)
}

fn is_safe_desktop_id(id: &str) -> bool {
    id.len() > ".desktop".len()
        && id.ends_with(".desktop")
        && !id.contains(['/', '\\'])
        && !id.chars().any(|c| c.is_control() || is_bidi_format_char(c))
}

fn parse_mimeapps_default(path: &Path, mime_types: &[&str]) -> Option<String> {
    let raw = super::read_string_bounded(path, 512 * 1024, false)?;
    let mut in_defaults = false;
    let mut matches: Vec<(&str, String)> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_defaults = trimmed == "[Default Applications]";
            continue;
        }
        if !in_defaults {
            continue;
        }
        if let Some((mime, rhs)) = trimmed.split_once('=') {
            let mime_k = mime.trim();
            if mime_types.contains(&mime_k)
                && let Some(first_id) = rhs
                    .split(';')
                    .map(str::trim)
                    .find(|s| is_safe_desktop_id(s))
            {
                matches.push((mime_k, first_id.to_string()));
            }
        }
    }
    for &wanted in mime_types {
        if let Some((_, id)) = matches.iter().find(|(k, _)| *k == wanted) {
            return Some(id.clone());
        }
    }
    None
}

fn resolve_desktop_entry_exec_bin(desktop_id: &str) -> Option<String> {
    if !is_safe_desktop_id(desktop_id) {
        return None;
    }
    let mut app_dirs = Vec::new();
    if let Some(data) = safe_xdg_dir("XDG_DATA_HOME", ".local/share") {
        app_dirs.push(data.join("applications"));
        app_dirs.push(data.join("flatpak/exports/share/applications"));
    }
    app_dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    app_dirs.push(PathBuf::from("/usr/local/share/applications"));
    app_dirs.push(PathBuf::from("/usr/share/applications"));

    let entry_path = app_dirs
        .into_iter()
        .map(|d| d.join(desktop_id))
        .find(|p| p.is_file())?;
    let raw = super::read_string_bounded(&entry_path, 512 * 1024, false)?;
    let mut in_entry = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_entry = trimmed == "[Desktop Entry]";
            continue;
        }
        if in_entry && let Some(exec_val) = trimmed.strip_prefix("Exec=") {
            return extract_desktop_exec_binary(exec_val);
        }
    }
    None
}

fn extract_desktop_exec_binary(exec_val: &str) -> Option<String> {
    for raw in exec_val.split_whitespace() {
        let clean = raw.trim_matches('"').trim_matches('\'');
        if clean.is_empty() || clean == "env" || clean.contains('=') {
            continue;
        }
        if is_safe_bin_token(clean) {
            return Some(clean.to_string());
        }
        return None;
    }
    None
}

fn user_alacritty_config_exists() -> bool {
    let Some(cfg_base) = safe_xdg_dir("XDG_CONFIG_HOME", ".config") else {
        return false;
    };
    cfg_base.join("alacritty/alacritty.toml").is_file()
}

fn default_alacritty_theme_config() -> Option<PathBuf> {
    let cfg_base = safe_xdg_dir("XDG_CONFIG_HOME", ".config")?;
    let candidate = cfg_base.join("niri/theme/alacritty.toml");
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

fn is_safe_exec_path(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    bytes.starts_with(b"/")
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && !path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn resolve_binary_spec(spec: &str, search_path_override: Option<&str>) -> Option<PathBuf> {
    if !is_safe_bin_token(spec) {
        return None;
    }
    if spec.contains('/') {
        let p = PathBuf::from(spec);
        return is_strict_executable_file(&p).then_some(p);
    }
    find_executable_in_path(spec, search_path_override)
}

/// Strict POSIX `$PATH` lookup requiring absolute `PATH` segments without `..`, control/NUL
/// bytes, or relative hijacking, checking regular file + execute permission bits (`mode & 0o111 != 0`).
pub fn find_executable_in_path(name: &str, search_path_override: Option<&str>) -> Option<PathBuf> {
    if !is_safe_bin_token(name) || name == "." || name == ".." || name.contains('/') {
        return None;
    }
    let path_os = match search_path_override {
        Some(explicit) => std::ffi::OsString::from(explicit),
        None => env::var_os("PATH")?,
    };
    for dir in env::split_paths(&path_os) {
        if dir.as_os_str().is_empty() || !is_safe_exec_path(&dir) {
            continue;
        }
        let candidate = dir.join(name);
        if is_strict_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn is_strict_executable_file(path: &Path) -> bool {
    if !is_safe_exec_path(path) {
        return false;
    }
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}
