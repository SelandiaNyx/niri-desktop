//! UID-filtered `/proc` user process quick-manager (`!`) for Omni-Ray.
//!
//! - **What this file owns**: `UserProcessEntry`, `is_safe_target_pid`, bounded `/proc`
//!   scan/snapshot caps (`MAX_PROC_SCAN_ENTRIES`, `MAX_PROC_SNAPSHOT_ITEMS`), status (`16 KiB`)
//!   and cmdline (`512 B`) readers, Bidi/control text sanitization (via shared `sanitize`),
//!   `filter_cached_user_processes` (with fuzzy fallback), `list_user_processes`, and
//!   `format_rss_human`.
//! - **Safety invariants**: Strictly restricts targets to `pid > 1`, `pid != own_pid`, and
//!   `uid == euid`; strips control and Unicode Bidi format characters from untrusted process names.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::fs;
use std::io::Read;
use std::path::Path;

use crate::surfaces::omniray::sanitize::is_bidi_format_char;

use super::fuzzy_score::score_text_fuzzy;

/// Maximum `/proc` directory entries inspected per snapshot to bound syscalls and latency.
pub(super) const MAX_PROC_SCAN_ENTRIES: usize = 8_192;
/// Maximum matching user process entries retained in a single `/proc` snapshot.
pub(super) const MAX_PROC_SNAPSHOT_ITEMS: usize = 2_048;
/// Maximum bytes read from `/proc/<pid>/status`.
pub(super) const MAX_PROC_STATUS_BYTES: u64 = 16 * 1024;
/// Maximum bytes read from `/proc/<pid>/cmdline`.
const MAX_PROC_CMDLINE_BYTES: usize = 512;

/// Snapshot of one running user-owned process from `/proc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserProcessEntry {
    /// Protected and non-live records are searchable but never actionable.
    pub target: Option<niridesk_sys::ProcessTarget>,
    pub pid: i32,
    pub name: String,
    pub cmdline: String,
    pub rss_kib: u64,
    pub state: char,
}

/// Strip Unicode Bidi override/isolate format characters and ASCII/C1 control characters
/// from untrusted `/proc` process metadata so spoofing/wrapping cannot corrupt UI rows.
/// Collapses whitespace (`is_whitespace()`) before `is_control()` so `\n`, `\r`, `\t`, `\x0B`,
/// `\x0C`, `\u{0085}`, and all 18 non-ASCII Unicode whitespace chars separate tokens cleanly.
pub(super) fn sanitize_proc_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL and Unicode WS separate tokens.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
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
                    260.0
                } else if pid_s.starts_with(&q_low) {
                    210.0
                } else if name_low == q_low {
                    240.0
                } else if name_low.starts_with(&q_low) {
                    190.0
                } else if name_low.contains(&q_low) {
                    130.0
                } else if cmd_low.contains(&q_low) {
                    85.0
                } else {
                    let fuzzy = score_text_fuzzy(&entry.name, &q_low);
                    if fuzzy > 0.0 {
                        fuzzy
                    } else {
                        return None;
                    }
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
    // SAFETY: `geteuid()` is thread-safe and infallible.
    let current_uid = unsafe { libc::geteuid() };
    let own_pid = std::process::id();
    list_user_processes_in(Path::new("/proc"), own_pid, current_uid, query, limit)
}

/// Reverse display priority so `BinaryHeap::peek()` yields the weakest entry to evict:
/// lower score > higher score; lower RSS > higher RSS; higher PID > lower PID.
fn cmp_proc_key(a: (f64, u64, i32), b: (f64, u64, i32)) -> Ordering {
    b.0.total_cmp(&a.0)
        .then_with(|| b.1.cmp(&a.1))
        .then_with(|| a.2.cmp(&b.2))
}

struct RankedProc {
    score: f64,
    rss_kib: u64,
    pid: i32,
    entry: UserProcessEntry,
}

impl PartialEq for RankedProc {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for RankedProc {}

impl PartialOrd for RankedProc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RankedProc {
    fn cmp(&self, other: &Self) -> Ordering {
        cmp_proc_key(
            (self.score, self.rss_kib, self.pid),
            (other.score, other.rss_kib, other.pid),
        )
    }
}

/// Testable `/proc` enumerator scoped to `proc_root` with explicit `own_pid` and `current_uid`.
/// Scans at most [`MAX_PROC_SCAN_ENTRIES`] directory entries and retains at most
/// [`MAX_PROC_SNAPSHOT_ITEMS`] highest-ranked matches.
pub(crate) fn list_user_processes_in(
    proc_root: &Path,
    own_pid: u32,
    current_uid: u32,
    query: &str,
    limit: usize,
) -> Vec<UserProcessEntry> {
    let effective_limit = limit.min(MAX_PROC_SNAPSHOT_ITEMS);
    if effective_limit == 0 {
        return Vec::new();
    }
    let Ok(read_dir) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let q_low = query.trim().to_lowercase();
    let mut top: BinaryHeap<RankedProc> = BinaryHeap::with_capacity(effective_limit.min(64));

    for entry_res in read_dir.take(MAX_PROC_SCAN_ENTRIES) {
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
        let Some(status_txt) = read_proc_status_bounded(&proc_dir.join("status")) else {
            continue;
        };
        let Some((name, uid, rss_kib, state)) = parse_proc_status_summary(&status_txt) else {
            continue;
        };
        if !is_safe_target_pid(pid, own_pid, uid, current_uid) {
            continue;
        }
        if q_low.is_empty() && top.len() >= effective_limit {
            let dominates_worst = top.peek().is_some_and(|worst| {
                cmp_proc_key((1.0, rss_kib, pid), (worst.score, worst.rss_kib, worst.pid))
                    == Ordering::Less
            });
            if !dominates_worst {
                continue;
            }
        }
        // Capture the reference before reading the displayed command. The mock
        // enumerator must never attach a live host process to a fixture with the same PID.
        let target = if proc_root == Path::new("/proc") {
            niridesk_sys::ProcessTarget::observe(pid).ok()
        } else { None };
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
        if !score.is_finite() || score <= 0.0 {
            continue;
        }

        let candidate = RankedProc {
            score,
            rss_kib,
            pid,
            entry: UserProcessEntry {
                target,
                pid,
                name,
                cmdline,
                rss_kib,
                state,
            },
        };
        if top.len() < effective_limit {
            top.push(candidate);
        } else {
            let beats_worst = top.peek().is_some_and(|worst| candidate < *worst);
            if beats_worst {
                let _ = top.pop();
                top.push(candidate);
            }
        }
    }

    top.into_sorted_vec().into_iter().map(|r| r.entry).collect()
}

fn read_proc_status_bounded(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(1024);
    file.take(MAX_PROC_STATUS_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_proc_status_summary(status_txt: &str) -> Option<(String, u32, u64, char)> {
    let mut name = String::new();
    let mut uid: Option<u32> = None;
    let mut rss_kib: u64 = 0;
    let mut state = '?';

    for line in status_txt.lines() {
        if let Some(rest) = line.strip_prefix("Name:") {
            name = sanitize_proc_text(rest);
        } else if let Some(rest) = line.strip_prefix("Uid:") {
            // Linux `/proc/<pid>/status` orders `real effective saved fs`; match effective UID
            // (col 1) so setuid processes are rejected, falling back to col 0 for 1-col mocks.
            let mut cols = rest.split_whitespace();
            let real_uid = cols.next();
            let effective_uid = cols.next();
            uid = effective_uid.or(real_uid).and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("State:") {
            state = sanitize_proc_text(rest).chars().next().unwrap_or('?');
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
    let joined = buf
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    sanitize_proc_text(&joined)
}

/// Format KiB RSS values concisely with attached binary units (`512KiB`, `2.0MiB`, `2.0GiB`)
/// so both `ZhCn` and `EnUs` copy validators treat them as valid numeric measurement tokens.
pub(crate) fn format_rss_human(rss_kib: u64) -> String {
    if rss_kib >= 1024 * 1024 {
        format!("{:.1}GiB", rss_kib as f64 / (1024.0 * 1024.0))
    } else if rss_kib >= 1024 {
        format!("{:.1}MiB", rss_kib as f64 / 1024.0)
    } else {
        format!("{rss_kib}KiB")
    }
}
