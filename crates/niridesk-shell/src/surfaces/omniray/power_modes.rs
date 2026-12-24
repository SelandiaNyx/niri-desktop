//! Bounded non-blocking `$HOME` file quick-jump (`.`), UID-filtered `/proc` user process
//! quick-manager (`!`), and fuzzy/acronym window matching for Omni-Ray Power Modes 2.0.
//!
//! - **What this file owns**:
//!   - [`FileSearchResult`] and [`search_home_files_bounded`] (pure-Rust iterative BFS capped at
//!     depth `4`, `1500` scanned entries, `250ms` wall time, and atomic generation cancellation).
//!   - [`open_path_detached`] (off-main-thread `gio open` / `xdg-open` with `--` separator).
//!   - [`UserProcessEntry`], [`is_safe_target_pid`], [`list_user_processes`],
//!     [`list_user_processes_in`], and [`format_rss_human`].
//!   - [`score_window_fuzzy`] (exact / prefix / word-boundary / acronym / subsequence scoring).
//! - **Explicitly does NOT own**: Daemon background indexing (0 idle daemons!), `state.rs` events,
//!   or GTK4 widget rendering (`list_rendering.rs`).
//! - **Safety & hardware-agnostic invariants**:
//!   - Never scans `/` or non-directory roots; skips `.git`, `target`, `node_modules`, `.cache`,
//!     `.cargo`, `.rustup`, and symlinks to prevent traversal loops or main-thread hangs.
//!   - Process manager strictly restricts targets to `pid > 1`, `pid != own_pid`, and `uid == euid`
//!     and delegates signaling to `niridesk_sys::system_ops::terminate_user_process`.

use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use niridesk_sys::NiriWindow;

/// Maximum directory traversal depth under `$HOME` for `.` quick-jump.
pub(crate) const MAX_FILE_DEPTH: usize = 4;
/// Maximum filesystem entries inspected per `.` search query.
pub(crate) const MAX_SCANNED_ENTRIES: usize = 1500;
/// Hard wall-clock budget per `.` search query (`250 ms`).
pub(crate) const MAX_FILE_SCAN_DURATION: Duration = Duration::from_millis(250);
/// Maximum bytes read from `/proc/<pid>/cmdline`.
const MAX_PROC_CMDLINE_BYTES: usize = 512;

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

/// Snapshot of one running user-owned process from `/proc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserProcessEntry {
    pub pid: i32,
    pub name: String,
    pub cmdline: String,
    pub rss_kib: u64,
    pub state: char,
}

/// Return `true` only if `root` is safe to traverse for `.` quick-jump (never `/` or empty).
pub(crate) fn is_safe_file_search_root(root: &Path) -> bool {
    root.is_absolute() && root != Path::new("/") && root.parent().is_some()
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
                if score > 0.0 {
                    let size_bytes = if is_dir {
                        0
                    } else {
                        entry.metadata().map_or(0, |m| m.len())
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
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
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

/// Build ordered detached open attempts (`gio open` first, falling back to `xdg-open`),
/// always placing `--` immediately before `path` so leading-dash filenames are never parsed as flags.
pub(crate) fn build_open_path_attempts(path: &Path) -> [(&'static str, Vec<std::ffi::OsString>); 2] {
    let target = path.as_os_str().to_os_string();
    [
        ("gio", vec!["open".into(), "--".into(), target.clone()]),
        ("xdg-open", vec!["--".into(), target]),
    ]
}

/// Open a file or directory detached via `gio open` (falling back to `xdg-open`) on a dedicated
/// reaper thread so long-lived handlers never pin a GLib `GTask` thread-pool slot. Uses direct
/// `OsStr` argv, `--` separator, and `setsid()` session isolation with zero shell interpolation.
pub(crate) fn open_path_detached(path: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("niridesk-open-reap".to_string())
        .spawn(move || {
            use std::os::unix::process::CommandExt;

            for (bin, args) in build_open_path_attempts(&path) {
                let mut cmd = Command::new(bin);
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
                if let Ok(mut child) = cmd.spawn()
                    && child.wait().is_ok_and(|st| st.success())
                {
                    break;
                }
            }
        });
}

/// Strict safety predicate for `!` process manager: refuses PID `<= 1`, own PID, and foreign UIDs.
pub(crate) const fn is_safe_target_pid(
    pid: i32,
    own_pid: u32,
    target_uid: u32,
    current_uid: u32,
) -> bool {
    pid > 1 && (pid as u32) != own_pid && target_uid == current_uid
}

/// Pure in-memory filter and ranker over a pre-fetched user process snapshot for `!` mode.
pub(crate) fn filter_cached_user_processes(
    snapshot: &[UserProcessEntry],
    query: &str,
    limit: usize,
) -> Vec<UserProcessEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let q_low = query.trim().to_lowercase();
    let mut ranked: Vec<(f64, u64, i32, &UserProcessEntry)> = snapshot
        .iter()
        .filter_map(|entry| {
            let score = if q_low.is_empty() {
                1.0
            } else {
                let name_low = entry.name.to_lowercase();
                let cmd_low = entry.cmdline.to_lowercase();
                let pid_s = entry.pid.to_string();
                if pid_s == q_low {
                    200.0
                } else if pid_s.starts_with(&q_low) {
                    150.0
                } else if name_low == q_low {
                    180.0
                } else if name_low.starts_with(&q_low) {
                    120.0
                } else if name_low.contains(&q_low) {
                    80.0
                } else if cmd_low.contains(&q_low) {
                    40.0
                } else {
                    return None;
                }
            };
            Some((score, entry.rss_kib, entry.pid, entry))
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, _, e)| e.clone())
        .collect()
}

/// List running user-owned processes from `/proc`, excluding PID 1 and the current process.
pub(crate) fn list_user_processes(query: &str, limit: usize) -> Vec<UserProcessEntry> {
    // SAFETY: `getuid()` is thread-safe and infallible.
    let current_uid = unsafe { libc::getuid() };
    let own_pid = std::process::id();
    list_user_processes_in(Path::new("/proc"), own_pid, current_uid, query, limit)
}

/// Testable `/proc` enumerator scoped to `proc_root` with explicit `own_pid` and `current_uid`.
pub(crate) fn list_user_processes_in(
    proc_root: &Path,
    own_pid: u32,
    current_uid: u32,
    query: &str,
    limit: usize,
) -> Vec<UserProcessEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(read_dir) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let q_low = query.trim().to_lowercase();
    let mut ranked: Vec<(f64, u64, i32, UserProcessEntry)> = Vec::new();

    for entry_res in read_dir {
        let Ok(entry) = entry_res else {
            continue;
        };
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<i32>() else {
            continue;
        };
        if pid <= 1 || (pid as u32) == own_pid {
            continue;
        }
        let proc_dir = entry.path();
        let Ok(status_txt) = fs::read_to_string(proc_dir.join("status")) else {
            continue;
        };
        let Some((name, uid, rss_kib, state)) = parse_proc_status_summary(&status_txt) else {
            continue;
        };
        if !is_safe_target_pid(pid, own_pid, uid, current_uid) {
            continue;
        }
        let cmdline = read_proc_cmdline_bounded(&proc_dir.join("cmdline"));

        let score = if q_low.is_empty() {
            1.0
        } else if pid_str == q_low {
            400.0
        } else {
            let s_name = score_text_fuzzy(&name, &q_low) * 1.4;
            let s_cmd = score_text_fuzzy(&cmdline, &q_low) * 0.9;
            let s_pid = if pid_str.starts_with(&q_low) {
                180.0
            } else {
                0.0
            };
            s_name.max(s_cmd).max(s_pid)
        };
        if score <= 0.0 {
            continue;
        }

        ranked.push((
            score,
            rss_kib,
            pid,
            UserProcessEntry {
                pid,
                name,
                cmdline,
                rss_kib,
                state,
            },
        ));
    }

    ranked.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    ranked.into_iter().take(limit).map(|(_, _, _, p)| p).collect()
}

fn parse_proc_status_summary(status_txt: &str) -> Option<(String, u32, u64, char)> {
    let mut name = String::new();
    let mut uid: Option<u32> = None;
    let mut rss_kib: u64 = 0;
    let mut state = '?';

    for line in status_txt.lines() {
        if let Some(rest) = line.strip_prefix("Name:") {
            name = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("State:") {
            state = rest.trim().chars().next().unwrap_or('?');
        }
    }
    let resolved_uid = uid?;
    if name.is_empty() {
        return None;
    }
    Some((name, resolved_uid, rss_kib, state))
}

fn read_proc_cmdline_bounded(path: &Path) -> String {
    let Ok(file) = fs::File::open(path) else {
        return String::new();
    };
    let mut buf = Vec::with_capacity(128);
    if file
        .take(MAX_PROC_CMDLINE_BYTES as u64)
        .read_to_end(&mut buf)
        .is_err()
        || buf.is_empty()
    {
        return String::new();
    }
    buf.split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Format KiB RSS values concisely with binary units (`KiB` / `MiB` / `GiB`).
pub(crate) fn format_rss_human(rss_kib: u64) -> String {
    if rss_kib >= 1024 * 1024 {
        format!("{:.1} GiB", rss_kib as f64 / (1024.0 * 1024.0))
    } else if rss_kib >= 1024 {
        format!("{:.1} MiB", rss_kib as f64 / 1024.0)
    } else {
        format!("{rss_kib} KiB")
    }
}

/// Fuzzy + acronym scorer for Windows mode (`Ctrl+3`).
/// Returns `Some(score)` if every whitespace-separated token matches `title` or `app_id`.
pub(crate) fn score_window_fuzzy(win: &NiriWindow, query: &str) -> Option<f64> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Some(if win.is_focused { 10.0 } else { 1.0 });
    }
    let title = win.title.as_deref().unwrap_or("");
    let app_id = win.app_id.as_deref().unwrap_or("");
    let title_acr = extract_acronym(title);
    let app_acr = extract_acronym(app_id);

    let mut total = 0.0_f64;
    for tok in &tokens {
        let s_title = score_text_fuzzy(title, tok) * 1.32;
        let s_app = score_text_fuzzy(app_id, tok) * 1.24;
        let s_acr = score_text_fuzzy(&title_acr, tok)
            .max(score_text_fuzzy(&app_acr, tok))
            * 1.05;
        let best = s_title.max(s_app).max(s_acr);
        if best <= 0.0 {
            return None;
        }
        total += best;
    }
    let focus_bonus = if win.is_focused { 8.0 } else { 0.0 };
    Some(total / (tokens.len() as f64).sqrt() + focus_bonus)
}

/// Extract word-boundary and camelCase acronym characters in lowercase (e.g. `"Visual Studio Code"` -> `"vsc"`).
pub(crate) fn extract_acronym(text: &str) -> String {
    let mut out = String::new();
    let mut prev_is_sep = true;
    let mut prev_is_lower = false;
    for ch in text.chars() {
        if !ch.is_alphanumeric() {
            prev_is_sep = true;
            prev_is_lower = false;
            continue;
        }
        if prev_is_sep || (prev_is_lower && ch.is_uppercase()) {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
        prev_is_sep = false;
        prev_is_lower = ch.is_lowercase();
    }
    out
}

/// Shared fuzzy token scorer: exact > prefix > word-boundary > substring > contiguous-streak subsequence.
pub(crate) fn score_text_fuzzy(haystack: &str, needle_lower: &str) -> f64 {
    if haystack.is_empty() || needle_lower.is_empty() {
        return 0.0;
    }
    let hay_lower = haystack.to_lowercase();
    if hay_lower == needle_lower {
        return 245.0;
    }
    if hay_lower.starts_with(needle_lower) {
        return 195.0 - ((hay_lower.len() - needle_lower.len()).min(40) as f64 * 0.4);
    }
    if let Some(pos) = hay_lower.find(needle_lower) {
        let word_boundary = pos == 0
            || hay_lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric());
        if word_boundary {
            return 165.0 - (pos.min(40) as f64 * 0.3);
        }
        return 112.0 - (pos.min(40) as f64 * 0.3);
    }

    if needle_lower.chars().count() < 2 {
        return 0.0;
    }
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let mut n_idx = 0usize;
    let mut streak = 0u32;
    let mut subseq = 0.0_f64;

    for ch in hay_lower.chars() {
        if n_idx < needle_chars.len() && ch == needle_chars[n_idx] {
            n_idx += 1;
            streak += 1;
            subseq += 8.0 + f64::from(streak * 3);
        } else {
            streak = 0;
        }
    }

    if n_idx == needle_chars.len() {
        subseq.min(82.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use niridesk_sys::NiriWindowLayout;

    use super::*;

    fn mk_win(id: u64, title: &str, app_id: &str, focused: bool) -> NiriWindow {
        NiriWindow {
            id,
            title: Some(title.to_string()),
            app_id: Some(app_id.to_string()),
            pid: Some(1234),
            workspace_id: Some(1),
            is_focused: focused,
            is_floating: false,
            is_urgent: false,
            focus_timestamp: None,
            layout: NiriWindowLayout::default(),
        }
    }

    #[test]
    fn fuzzy_window_scoring_matches_acronyms_subseq_and_multi_tokens() {
        let vsc = mk_win(1, "Visual Studio Code - main.rs", "code-oss", false);
        let gcr = mk_win(2, "Google Chrome", "google-chrome", false);
        let term = mk_win(3, "Alacritty", "Alacritty", true);

        assert!(score_window_fuzzy(&vsc, "vsc").is_some());
        assert!(score_window_fuzzy(&vsc, "vs main").is_some());
        assert!(score_window_fuzzy(&gcr, "gc").is_some());
        assert!(score_window_fuzzy(&term, "alcr").is_some());
        assert!(score_window_fuzzy(&gcr, "firefox").is_none());

        // Exact title match outranks acronym/subseq match
        let exact = score_window_fuzzy(&term, "Alacritty").unwrap();
        let sub = score_window_fuzzy(&term, "alcr").unwrap();
        assert!(exact > sub);
        assert_eq!(extract_acronym("Visual Studio Code"), "vsc");
    }

    #[test]
    fn safe_target_pid_guard_blocks_init_self_and_foreign_uid() {
        assert!(!is_safe_target_pid(0, 500, 1000, 1000));
        assert!(!is_safe_target_pid(-5, 500, 1000, 1000));
        assert!(!is_safe_target_pid(1, 500, 1000, 1000));
        assert!(!is_safe_target_pid(500, 500, 1000, 1000));
        assert!(!is_safe_target_pid(700, 500, 0, 1000));
        assert!(is_safe_target_pid(700, 500, 1000, 1000));
    }

    #[test]
    fn list_user_processes_in_filters_mock_proc_by_uid_and_excludes_protected_pids() {
        let base = std::env::temp_dir().join(format!(
            "niridesk-omniray-proc-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let mk_proc = |pid: &str, name: &str, uid: u32, rss: u64, cmd: &str| {
            let d = base.join(pid);
            fs::create_dir_all(&d).unwrap();
            fs::write(
                d.join("status"),
                format!("Name:\t{name}\nState:\tS (sleeping)\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nVmRSS:\t{rss} kB\n"),
            )
            .unwrap();
            fs::write(d.join("cmdline"), cmd).unwrap();
        };

        mk_proc("1", "systemd", 1000, 20000, "/sbin/init");
        mk_proc("42", "niridesk-shell", 1000, 180000, "niridesk-shell");
        mk_proc("100", "root-daemon", 0, 50000, "/usr/bin/rootd");
        mk_proc("200", "firefox", 1000, 512000, "firefox\0--private-window");
        mk_proc("300", "alacritty", 1000, 48000, "alacritty");

        let all = list_user_processes_in(&base, 42, 1000, "", 20);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].pid, 200); // higher RSS first
        assert_eq!(all[0].cmdline, "firefox --private-window");
        assert_eq!(all[1].pid, 300);

        let by_pid = list_user_processes_in(&base, 42, 1000, "300", 20);
        assert_eq!(by_pid.len(), 1);
        assert_eq!(by_pid[0].name, "alacritty");

        assert_eq!(format_rss_human(512), "512 KiB");
        assert_eq!(format_rss_human(2048), "2.0 MiB");
        assert_eq!(format_rss_human(2 * 1024 * 1024), "2.0 GiB");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bounded_home_file_search_skips_heavy_dirs_refuses_root_and_honors_cancel() {
        let cancel = AtomicU64::new(7);
        assert!(!is_safe_file_search_root(Path::new("/")));
        assert!(search_home_files_bounded(Path::new("/"), "etc", &cancel, 7, 10).is_empty());

        let base = std::env::temp_dir().join(format!(
            "niridesk-omniray-files-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("docs")).unwrap();
        fs::create_dir_all(base.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(base.join("target/debug")).unwrap();
        fs::create_dir_all(base.join(".git/objects")).unwrap();
        fs::write(base.join("docs/notes.md"), "hello").unwrap();
        fs::write(base.join("node_modules/pkg/notes.md"), "skip").unwrap();
        fs::write(base.join("target/debug/notes.md"), "skip").unwrap();
        fs::write(base.join(".git/objects/notes.md"), "skip").unwrap();

        let hits = search_home_files_bounded(&base, "notes", &cancel, 7, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel_display, "docs/notes.md");

        // Stale generation returns empty immediately
        let cancelled = search_home_files_bounded(&base, "notes", &cancel, 99, 10);
        assert!(cancelled.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn file_search_empty_query_hides_dotfiles_and_respects_max_depth() {
        let cancel = AtomicU64::new(1);
        let base = std::env::temp_dir().join(format!(
            "niridesk-omniray-depth-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("a/b/c/d/e/f")).unwrap();
        fs::write(base.join(".hidden"), "h").unwrap();
        fs::write(base.join("visible.txt"), "v").unwrap();
        fs::write(base.join("a/b/c/d/shallow.txt"), "ok").unwrap();
        fs::write(base.join("a/b/c/d/e/f/too_deep.txt"), "no").unwrap();

        let top = search_home_files_bounded(&base, "", &cancel, 1, 10);
        assert!(top.iter().any(|r| r.name == "visible.txt"));
        assert!(!top.iter().any(|r| r.name == ".hidden"));

        let shallow = search_home_files_bounded(&base, "shallow", &cancel, 1, 10);
        assert_eq!(shallow.len(), 1);
        let deep = search_home_files_bounded(&base, "too_deep", &cancel, 1, 10);
        assert!(deep.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fuzzy_window_scoring_handles_empty_query_and_camel_case_acronyms() {
        let focused = mk_win(10, "NiriDeskStudio", "niridesk-studio", true);
        let unfocused = mk_win(11, "NiriDeskStudio", "niridesk-studio", false);
        assert!(score_window_fuzzy(&focused, "").unwrap() > score_window_fuzzy(&unfocused, "").unwrap());
        assert_eq!(extract_acronym("NiriDeskStudio"), "nds");
        assert!(score_window_fuzzy(&focused, "nds").is_some());
    }

    #[test]
    fn open_path_attempts_prefer_gio_and_protect_leading_dash_paths() {
        let evil = Path::new("/tmp/-rf --evil");
        let attempts = build_open_path_attempts(evil);
        assert_eq!(attempts[0].0, "gio");
        assert_eq!(
            attempts[0].1,
            vec![
                std::ffi::OsString::from("open"),
                std::ffi::OsString::from("--"),
                evil.as_os_str().to_os_string(),
            ]
        );
        assert_eq!(attempts[1].0, "xdg-open");
        assert_eq!(
            attempts[1].1,
            vec![
                std::ffi::OsString::from("--"),
                evil.as_os_str().to_os_string(),
            ]
        );
    }
}
