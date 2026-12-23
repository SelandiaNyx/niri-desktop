//! Bounded `/proc/<pid>/{comm,cmdline,exe}` process identity resolver for SNI tray items.
//!
//! Safety invariant: strictly read-only with bounded byte reads; never panics on vanished PIDs.

use std::io::Read;
use std::path::Path;

use super::{MAX_PROC_CMDLINE_BYTES, MAX_PROC_COMM_BYTES, MAX_PROCESS_NAME_CHARS};

pub(super) fn strip_simple_html_tags(input: &str) -> String {
    if !input.contains('<') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

/// Return `true` when a process name is a generic runtime/launcher wrapper rather than an app name.
fn is_generic_process_name(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    if low.is_empty() {
        return true;
    }
    if matches!(
        low.as_str(),
        "mainthread"
            | "wine64-preloader"
            | "wine-preloader"
            | "wine"
            | "wine64"
            | "node"
            | "nodejs"
            | "java"
            | "javaw"
            | "sh"
            | "bash"
            | "dash"
            | "zsh"
            | "env"
            | "app.asar"
            | "index.js"
            | "main.js"
    ) {
        return true;
    }
    for prefix in ["python", "electron"] {
        if let Some(rest) = low.strip_prefix(prefix)
            && (rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
        {
            return true;
        }
    }
    low.starts_with("ld-linux")
}

/// Extract a clean basename from a POSIX (`/`) or Windows/Wine (`\`) path token.
fn cross_platform_basename(raw: &str) -> &str {
    raw.rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(raw)
}

/// Strip control characters / newlines and clamp process names to a safe display length.
fn sanitize_process_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_PROCESS_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn extract_name_from_cmdline_bytes(bytes: &[u8]) -> Option<String> {
    let args: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();
    if args.is_empty() {
        return None;
    }

    let mut skip_next = false;
    for (idx, arg) in args.iter().enumerate() {
        if skip_next {
            skip_next = false;
            // Flag argument for `-m <module>` or `-jar <file.jar>` is often the real app identity.
            let base = cross_platform_basename(arg);
            if let Some(clean) = sanitize_process_name(base)
                && !is_generic_process_name(&clean)
            {
                return Some(clean);
            }
            continue;
        }
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if idx > 0 && trimmed.starts_with('-') {
            if matches!(trimmed, "-m" | "-jar" | "-c") {
                skip_next = trimmed != "-c";
            }
            continue;
        }

        let base = cross_platform_basename(trimmed);
        let base_low = base.to_ascii_lowercase();
        // Electron packages often pass `/usr/lib/<app>/app.asar` — use `<app>` parent directory.
        if base_low == "app.asar"
            && let Some(parent) = trimmed
                .rsplit(['/', '\\'])
                .nth(1)
                .filter(|p| !p.is_empty())
        {
            let p_low = parent.to_ascii_lowercase();
            if !matches!(
                p_low.as_str(),
                "lib" | "lib64" | "usr" | "opt" | "bin" | "share" | "resources" | "app"
            ) && let Some(clean) = sanitize_process_name(parent)
                && !is_generic_process_name(&clean)
            {
                return Some(clean);
            }
        }

        if let Some(clean) = sanitize_process_name(base)
            && !is_generic_process_name(&clean)
        {
            return Some(clean);
        }
    }
    None
}

/// Resolve the most informative process name for `pid` from `<proc_root>/<pid>/{comm,cmdline,exe}`.
///
/// Pure and parameterized on `proc_root` for deterministic unit testing without touching host `/proc`.
/// When `comm` is generic (`python3`, `electron`, `node`, `java`, `MainThread`, `wine64-preloader`,
/// etc.), falls back to `/proc/<pid>/cmdline` script/binary basename and then `/proc/<pid>/exe` stem.
pub fn resolve_process_name_from_proc_in(proc_root: &Path, pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let pid_dir = proc_root.join(pid.to_string());
    let comm = read_bounded_bytes(&pid_dir.join("comm"), MAX_PROC_COMM_BYTES)
        .and_then(|b| sanitize_process_name(&String::from_utf8_lossy(&b)));

    if let Some(ref c) = comm
        && !is_generic_process_name(c)
    {
        // Linux truncates `/proc/<pid>/comm` at 15 bytes (`TASK_COMM_LEN - 1`).
        // Prefer the full `exe` filename if it is simply the untruncated version of `comm`.
        if c.len() == 15
            && let Ok(exe_path) = std::fs::read_link(pid_dir.join("exe"))
            && let Some(exe_name) = exe_path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(sanitize_process_name)
            && !is_generic_process_name(&exe_name)
            && exe_name.to_ascii_lowercase().starts_with(&c.to_ascii_lowercase())
        {
            return Some(exe_name);
        }
        return Some(c.clone());
    }

    if let Some(from_cmd) = read_bounded_bytes(&pid_dir.join("cmdline"), MAX_PROC_CMDLINE_BYTES)
        .and_then(|b| extract_name_from_cmdline_bytes(&b))
    {
        return Some(from_cmd);
    }

    if let Ok(exe_path) = std::fs::read_link(pid_dir.join("exe")) {
        let stem = exe_path
            .file_stem()
            .or_else(|| exe_path.file_name())
            .and_then(|s| s.to_str())
            .and_then(sanitize_process_name);
        if let Some(s) = stem
            && !is_generic_process_name(&s)
        {
            return Some(s);
        }
    }

    comm
}
