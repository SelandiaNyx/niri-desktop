//! Filesystem discovery and INI entry parsing for FreeDesktop `.desktop` session files.
//!
//! Scans Wayland (`/usr/share/wayland-sessions`) and X11 (`/usr/share/xsessions`) session
//! directories using bounded strict reads via `niridesk_sys::fs_safe`, validates optional
//! `TryExec=` binaries against `PATH`, deduplicates per `(SessionKind, stem)`, and falls back
//! to [`DesktopSession::default_niri`] when no valid session entries are found.
//!
//! Zero-GTK module boundary: depends only on `std` and `niridesk_sys::fs_safe`.
//!
//! - **Does NOT own**: `Exec=` tokenization (`exec_parser.rs`) or session priority selection
//!   (`selection.rs`).

use std::collections::HashSet;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::exec_parser::parse_desktop_exec;
use super::types::{DesktopSession, SessionKind};

/// Default system Wayland sessions directory.
pub const WAYLAND_SESSIONS_DIR: &str = "/usr/share/wayland-sessions";

/// Fallback system X11 sessions directory.
pub const X11_SESSIONS_DIR: &str = "/usr/share/xsessions";

/// Check if an executable referenced by `TryExec=` exists and has execute permissions.
pub fn executable_exists(program: &str) -> bool {
    let trimmed = program.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return false;
    }
    let path = Path::new(trimmed);
    if trimmed.contains('/') {
        if !path.is_absolute()
            || trimmed
                .as_bytes()
                .split(|&b| b == b'/')
                .any(|seg| seg == b"." || seg == b"..")
        {
            return false;
        }
        return is_executable_file(path);
    }
    if matches!(trimmed, "." | "..") {
        return false;
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            // Skip empty segments and relative PATH entries to avoid cwd/relative hijacking.
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                continue;
            }
            if is_executable_file(&dir.join(trimmed)) {
                return true;
            }
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

/// Parse the text of a single `.desktop` session entry.
///
/// When `verify_try_exec` is `true`, entries whose `TryExec=` binary is missing are skipped.
pub fn parse_desktop_file_str(
    content: &str,
    id: &str,
    kind: SessionKind,
    source_path: Option<PathBuf>,
    verify_try_exec: bool,
) -> Option<DesktopSession> {
    let mut in_desktop_entry = false;
    let mut name: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut desktop_names_raw: Option<String> = None;
    let mut try_exec: Option<String> = None;
    let mut hidden: Option<bool> = None;
    let mut no_display: Option<bool> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Name" if name.is_none() => {
                if !val.is_empty() {
                    name = Some(val.to_string());
                }
            }
            "Exec" if exec_raw.is_none() => {
                if !val.is_empty() {
                    exec_raw = Some(val.to_string());
                }
            }
            "DesktopNames" if desktop_names_raw.is_none() => {
                if !val.is_empty() {
                    desktop_names_raw = Some(val.to_string());
                }
            }
            "TryExec" if try_exec.is_none() => {
                if !val.is_empty() {
                    try_exec = Some(val.to_string());
                }
            }
            "Hidden" if hidden.is_none() && !val.is_empty() => {
                hidden = Some(val.eq_ignore_ascii_case("true"));
            }
            "NoDisplay" if no_display.is_none() && !val.is_empty() => {
                no_display = Some(val.eq_ignore_ascii_case("true"));
            }
            _ => {}
        }
    }

    if hidden == Some(true) || no_display == Some(true) {
        return None;
    }

    if verify_try_exec
        && let Some(ref prog) = try_exec
        && !executable_exists(prog)
    {
        return None;
    }

    let name = name?;
    let exec_raw = exec_raw?;
    let command = parse_desktop_exec(&exec_raw).ok()?;
    let desktop_names: Vec<String> = desktop_names_raw
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    Some(DesktopSession {
        id: id.to_string(),
        name,
        exec_raw,
        command,
        desktop_names,
        kind,
        source_path,
    })
}

/// Discover sessions from standard system `/usr/share/wayland-sessions` and `/usr/share/xsessions`.
pub fn discover_sessions() -> Vec<DesktopSession> {
    discover_sessions_in_dirs(
        &[Path::new(WAYLAND_SESSIONS_DIR)],
        &[Path::new(X11_SESSIONS_DIR)],
        true,
    )
}

/// Discover sessions from explicit Wayland and X11 directories (guarantees at least `Niri` fallback).
pub fn discover_sessions_in_dirs(
    wayland_dirs: &[&Path],
    x11_dirs: &[&Path],
    verify_try_exec: bool,
) -> Vec<DesktopSession> {
    let mut sessions = Vec::new();
    let mut seen_keys: HashSet<(SessionKind, String)> = HashSet::new();

    for (dirs, kind) in [
        (wayland_dirs, SessionKind::Wayland),
        (x11_dirs, SessionKind::X11),
    ] {
        for dir in dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"))
                })
                .collect();
            paths.sort();

            for path in paths {
                let Some(stem) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned)
                else {
                    continue;
                };
                if !seen_keys.insert((kind, stem.to_ascii_lowercase())) {
                    continue;
                }
                let Ok(content) =
                    niridesk_sys::fs_safe::read_string_bounded_strict(&path, 256 * 1024, false)
                else {
                    continue;
                };
                if let Some(session) =
                    parse_desktop_file_str(&content, &stem, kind, Some(path), verify_try_exec)
                {
                    sessions.push(session);
                }
            }
        }
    }

    if sessions.is_empty() {
        sessions.push(DesktopSession::default_niri());
    }

    sessions
}
