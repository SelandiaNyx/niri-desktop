//! Bounded non-blocking `$HOME` file quick-jump (`.`) and detached opener for Omni-Ray.
//!
//! - **What this file owns**: `FileSearchResult`, `is_safe_file_search_root`,
//!   `should_skip_dir_name`, `search_home_files_bounded`, `resolve_safe_home_dir`,
//!   `build_open_path_attempts`, and `open_path_detached`.
//! - **Safety invariants**: Never scans `/`, skips heavy dev/cache trees and symlinks, uses
//!   `symlink_metadata` for file size, caps depth/entries/time, and detaches handlers via `setsid`.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::fuzzy_score::score_text_fuzzy;

/// Maximum directory traversal depth under `$HOME` for `.` quick-jump.
pub(crate) const MAX_FILE_DEPTH: usize = 4;
/// Maximum filesystem entries inspected per `.` search query.
pub(crate) const MAX_SCANNED_ENTRIES: usize = 1500;
/// Hard wall-clock budget per `.` search query (`250 ms`).
pub(crate) const MAX_FILE_SCAN_DURATION: Duration = Duration::from_millis(250);

/// Directory names skipped during bounded `$HOME` traversal to avoid massive dev/cache trees.
const FILE_SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".cache",
    ".cargo",
    ".rustup",
    "__pycache__",
    ".venv",
    ".npm",
    ".gradle",
    ".m2",
    "Trash",
];

/// Bounded search hit returned by `.` file quick-jump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileSearchResult {
    pub path: PathBuf,
    pub name: String,
    pub rel_display: String,
    pub is_dir: bool,
    pub size_bytes: u64,
}

/// Return `true` only if `root` is safe to traverse for `.` quick-jump (never `/`, empty, or
/// any path containing `..` parent traversal segments such as `/..`).
pub(crate) fn is_safe_file_search_root(root: &Path) -> bool {
    root.is_absolute()
        && root != Path::new("/")
        && root.parent().is_some()
        && !root.components().any(|c| matches!(c, Component::ParentDir))
}

/// Return `true` if a directory name should be skipped during bounded `$HOME` traversal.
pub(crate) fn should_skip_dir_name(name: &str) -> bool {
    FILE_SKIP_DIRS.contains(&name)
}

/// Perform a strictly bounded, cancellable iterative BFS under `root` (caller passes `$HOME`).
/// Respects `MAX_FILE_DEPTH`, `MAX_SCANNED_ENTRIES`, `MAX_FILE_SCAN_DURATION`, and `cancel_gen`.
pub(crate) fn search_home_files_bounded(
    root: &Path,
    query: &str,
    cancel_gen: &AtomicU64,
    expected_gen: u64,
    limit: usize,
) -> Vec<FileSearchResult> {
    if limit == 0 || !is_safe_file_search_root(root) || !root.is_dir() {
        return Vec::new();
    }

    let started = Instant::now();
    let q_low = query.trim().to_lowercase();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0));

    let mut scanned = 0usize;
    let mut matches: Vec<(f64, bool, FileSearchResult)> = Vec::new();

    while let Some((dir, depth)) = queue.pop_front() {
        if cancel_gen.load(Ordering::Relaxed) != expected_gen
            || scanned >= MAX_SCANNED_ENTRIES
            || started.elapsed() >= MAX_FILE_SCAN_DURATION
        {
            break;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };

        for entry_res in read_dir {
            if cancel_gen.load(Ordering::Relaxed) != expected_gen
                || scanned >= MAX_SCANNED_ENTRIES
                || started.elapsed() >= MAX_FILE_SCAN_DURATION
            {
                break;
            }
            let Ok(entry) = entry_res else {
                continue;
            };
            scanned += 1;

            let file_name_os = entry.file_name();
            let Some(name) = file_name_os.to_str() else {
                continue;
            };
            if should_skip_dir_name(name) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // Skip symlinks to prevent directory loops and escapes outside `$HOME`.
            if ft.is_symlink() {
                continue;
            }
            let is_dir = ft.is_dir();
            let full_path = entry.path();
            let rel_display = full_path
                .strip_prefix(root)
                .ok()
                .map_or_else(|| name.to_string(), |p| p.to_string_lossy().into_owned());

            // When query is empty, hide dotfiles from top-level browse clutter; explicit queries match all.
            let is_hidden = name.starts_with('.');
            let should_include = if q_low.is_empty() {
                depth == 0 && !is_hidden
            } else {
                true
            };

            if should_include {
                let score = if q_low.is_empty() {
                    if is_dir { 20.0 } else { 15.0 }
                } else {
                    let s_name = score_text_fuzzy(name, &q_low) * 1.4;
                    let s_rel = score_text_fuzzy(&rel_display, &q_low) * 0.9;
                    s_name.max(s_rel)
                };
                if score.is_finite() && score > 0.0 {
                    let size_bytes = if is_dir {
                        0
                    } else {
                        fs::symlink_metadata(&full_path).map_or(0, |m| m.len())
                    };
                    matches.push((
                        score,
                        is_dir,
                        FileSearchResult {
                            path: full_path.clone(),
                            name: name.to_string(),
                            rel_display,
                            is_dir,
                            size_bytes,
                        },
                    ));
                }
            }

            if is_dir && depth < MAX_FILE_DEPTH && (!is_hidden || !q_low.is_empty()) {
                queue.push_back((full_path, depth + 1));
            }
        }
    }

    matches.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.rel_display.cmp(&b.2.rel_display))
    });
    matches.into_iter().take(limit).map(|(_, _, r)| r).collect()
}

/// Resolve the user's home directory safely without falling back to `/`.
pub(crate) fn resolve_safe_home_dir() -> Option<PathBuf> {
    let dir = niridesk_sys::fs_safe::resolve_home_dir_trusted().ok()?;
    is_safe_file_search_root(&dir).then_some(dir)
}

/// Build ordered detached open attempts (`gio open --` first, falling back to `xdg-open`).
/// `gio` receives `--` before `path`. Arch Linux `xdg-open` rejects `--` (and any argument
/// starting with `-`) as an unexpected option, so the fallback omits `--` and prefixes relative
/// leading-dash paths with `./` to preserve safety.
pub(crate) fn build_open_path_attempts(path: &Path) -> [(&'static str, Vec<std::ffi::OsString>); 2] {
    let target = path.as_os_str().to_os_string();
    let xdg_target = if target.as_encoded_bytes().starts_with(b"-") {
        let mut prefixed = std::ffi::OsString::from("./");
        prefixed.push(&target);
        prefixed
    } else {
        target.clone()
    };
    [
        ("gio", vec!["open".into(), "--".into(), target]),
        ("xdg-open", vec![xdg_target]),
    ]
}

/// Linker and shell startup variables stripped from detached desktop-opener children while
/// preserving GUI session variables (`WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`,
/// `XDG_RUNTIME_DIR`, `HOME`, `NIRI_SOCKET`, `DISPLAY`, `PATH`, etc.).
const STRIPPED_GUI_ENV_VARS: &[&str] = &["LD_PRELOAD", "LD_AUDIT", "BASH_ENV", "ENV", "CDPATH"];

/// Resolve a bare opener binary strictly from absolute `$PATH` entries (no relative/cwd lookup,
/// no `..`, no control/NUL/Bidi chars) and require a regular executable file.
pub(super) fn resolve_opener_in_path(name: &str, search_path: Option<&OsStr>) -> Option<PathBuf> {
    use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
    use std::os::unix::fs::PermissionsExt;

    let has_forbidden_char = |s: &str| {
        s.chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch))
    };

    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\0'])
        || has_forbidden_char(name)
    {
        return None;
    }
    let path_var = search_path?;
    for dir in std::env::split_paths(path_var) {
        let raw = dir.as_os_str().as_encoded_bytes();
        // Use `to_string_lossy()` so UTF-8 C1 controls and 17 Bidi chars are rejected even when
        // paired with invalid trailing bytes in a non-UTF-8 `$PATH` entry.
        if raw.is_empty()
            || raw.iter().any(|&b| b < 0x20 || b == 0x7f)
            || has_forbidden_char(&dir.to_string_lossy())
            || !dir.is_absolute()
            || dir.components().any(|c| matches!(c, Component::ParentDir))
        {
            continue;
        }
        let candidate = dir.join(name);
        if fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        {
            return Some(candidate);
        }
    }
    None
}

/// Open a file or directory detached via `gio open --` (falling back to `xdg-open`) on a dedicated
/// reaper thread so long-lived handlers never pin a GLib `GTask` thread-pool slot. Resolves each
/// opener strictly to an absolute regular executable file, strips hazardous linker/shell vars
/// while keeping GUI session env intact, uses direct `OsStr` argv (`--` for `gio`; leading-dash
/// `./` guard without `--` for `xdg-open`), and isolates via `setsid()` with zero shell invocation.
pub(crate) fn open_path_detached(path: PathBuf) {
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("niridesk-open-reap".to_string())
        .spawn(move || {
            use std::os::unix::process::CommandExt;

            let env_path = std::env::var_os("PATH");
            for (bin, args) in build_open_path_attempts(&path) {
                let Some(exe) = resolve_opener_in_path(bin, env_path.as_deref()) else {
                    continue;
                };
                let mut cmd = Command::new(exe);
                for key in STRIPPED_GUI_ENV_VARS {
                    cmd.env_remove(key);
                }
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                // SAFETY: `libc::setsid()` is async-signal-safe and detaches the launched desktop
                // handler into its own session so restarting `niridesk-shell` never signals user-opened apps.
                unsafe {
                    cmd.pre_exec(|| {
                        let _ = libc::setsid();
                        Ok(())
                    });
                }
                // Wait on the dedicated reaper thread so handlers stay alive and are cleanly reaped.
                if let Ok(mut child) = cmd.spawn()
                    && child.wait().is_ok_and(|st| st.success())
                {
                    break;
                }
            }
        });
}
