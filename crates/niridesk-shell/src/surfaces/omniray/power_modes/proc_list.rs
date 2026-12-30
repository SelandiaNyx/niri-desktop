//! On-demand user process rows for the launcher's ! mode. Read only bounded
//! kernel status, stat and identity data in the worker. Command arguments
//! never enter the snapshot, search index, preview, diagnostics or callbacks.
//! Only rows bound by ProcessTarget are actionable. Synthetic roots stay read-only.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::fs;
use std::path::Path;

use niridesk_sys::ProcessTarget;
use niridesk_sys::fs_safe::read_bytes_bounded_strict;

use super::fuzzy_score::score_text_fuzzy;
use crate::surfaces::omniray::sanitize::is_bidi_format_char;

pub(super) const MAX_PROC_SCAN_ENTRIES: usize = 8_192;
pub(crate) const MAX_PROC_SNAPSHOT_ITEMS: usize = 2_048;
pub(super) const MAX_PROC_STATUS_BYTES: usize = 16 * 1024;
const MAX_PROC_STAT_BYTES: usize = 4096;

/// Pin both the process lifetime and the displayed query. Frame zero
/// belongs to the worker's cache and never authorizes an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcessChoice {
    pub identity: ProcessTarget,
    pub frame: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserProcessEntry {
    pub target: Option<ProcessChoice>,
    pub pid: i32,
    pub name: String,
    pub rss_kib: Option<u64>,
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

/// A single ranking policy for the worker's bounded heap and subsequent
/// GTK cache lookups. Only visible names and decimal PIDs are searchable.
fn rank(pid: i32, name: &str, query: &str) -> f64 {
    if query.is_empty() {
        return 1.0;
    }
    let digits = pid.to_string();
    if digits == query {
        260.0
    } else if digits.starts_with(query) {
        210.0
    } else {
        score_text_fuzzy(name, query)
    }
}

pub(crate) fn filter_cached_user_processes(
    snapshot: &[UserProcessEntry],
    query: &str,
    limit: usize,
) -> Vec<UserProcessEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let query = query.trim().to_lowercase();
    let mut ranked = snapshot
        .iter()
        .filter_map(|entry| {
            let score = rank(entry.pid, &entry.name, &query);
            (score > 0.0).then_some(((score, entry.rss_kib, entry.pid), entry))
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable_by(|a, b| cmp_proc_key(a.0, b.0));
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, entry)| entry.clone())
        .collect()
}

pub(crate) fn list_user_processes(query: &str, active: impl Fn() -> bool) -> Vec<UserProcessEntry> {
    // SAFETY: geteuid is infallible and does not change process credentials.
    let uid = unsafe { libc::geteuid() };
    scan(
        Path::new("/proc"),
        std::process::id(),
        uid,
        query,
        MAX_PROC_SNAPSHOT_ITEMS,
        active,
    )
}

/// Reverse display priority so `BinaryHeap::peek()` yields the weakest entry to evict:
/// lower score > higher score; lower RSS > higher RSS; higher PID > lower PID.
fn cmp_proc_key(a: (f64, Option<u64>, i32), b: (f64, Option<u64>, i32)) -> Ordering {
    b.0.total_cmp(&a.0)
        .then_with(|| b.1.cmp(&a.1))
        .then_with(|| a.2.cmp(&b.2))
}

struct RankedProc {
    score: f64,
    rss_kib: Option<u64>,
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

#[cfg(test)]
pub(super) fn list_user_processes_in(
    root: &Path,
    own_pid: u32,
    uid: u32,
    query: &str,
    limit: usize,
) -> Vec<UserProcessEntry> {
    filter_cached_user_processes(
        &scan(root, own_pid, uid, query, limit, || true),
        query,
        limit,
    )
}

/// Keep a bounded cache that favors exact matches before RSS. A full cache
/// will be rebuilt on a different query so an initially small process can
/// displace a large unrelated one.
pub(super) fn scan(
    root: &Path,
    own_pid: u32,
    uid: u32,
    query: &str,
    limit: usize,
    active: impl Fn() -> bool,
) -> Vec<UserProcessEntry> {
    let limit = limit.min(MAX_PROC_SNAPSHOT_ITEMS);
    if limit == 0 || !active() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let query = query.trim().to_lowercase();
    let mut top = BinaryHeap::<RankedProc>::with_capacity(limit.min(64));
    let live = root == Path::new("/proc");

    // Try a canonical, exact PID before the directory cap. Nonnumeric input
    // and noncanonical paths never become filesystem components.
    let direct = query
        .parse::<i32>()
        .ok()
        .filter(|pid| *pid > 1 && *pid as u32 != own_pid && pid.to_string() == query);
    let remaining = MAX_PROC_SCAN_ENTRIES - usize::from(direct.is_some());
    let ids = entries.take(remaining).filter_map(|entry| {
        let entry = entry.ok()?;
        let raw = entry.file_name();
        let pid = raw.to_str()?.parse::<i32>().ok()?;
        (Some(pid) != direct && pid > 1 && pid as u32 != own_pid && raw == pid.to_string().as_str())
            .then_some(pid)
    });
    for pid in direct.into_iter().chain(ids) {
        if !active() {
            return Vec::new();
        }
        let dir = root.join(pid.to_string());
        if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        // Start ticks must precede the displayed name. Reopening a PID that
        // exited during the scan must never attach a replacement to that name.
        let stat = live
            .then(|| read_record(&dir.join("stat"), MAX_PROC_STAT_BYTES))
            .flatten();
        let Some(status) = read_record(&dir.join("status"), MAX_PROC_STATUS_BYTES) else {
            continue;
        };
        let Some((name, euid, rss_kib, state)) = parse_proc_status_summary(&status) else {
            continue;
        };
        if !is_safe_target_pid(pid, own_pid, euid, uid) {
            continue;
        }
        let score = rank(pid, &name, &query);
        let key = (score, rss_kib, pid);
        if top.len() == limit
            && top.peek().is_some_and(|last| {
                cmp_proc_key(key, (last.score, last.rss_kib, last.pid)) != Ordering::Less
            })
        {
            continue;
        }
        let target = stat
            .as_deref()
            .and_then(|stat| ProcessTarget::from_stat_sample(pid, stat, &status).ok())
            .map(|target| ProcessChoice {
                identity: target,
                frame: 0,
            });
        if top.len() == limit {
            let _ = top.pop();
        }
        top.push(RankedProc {
            score,
            rss_kib,
            pid,
            entry: UserProcessEntry {
                target,
                pid,
                name,
                rss_kib,
                state,
            },
        });
    }
    top.into_sorted_vec().into_iter().map(|r| r.entry).collect()
}

fn read_record(path: &Path, limit: usize) -> Option<String> {
    let raw = read_bytes_bounded_strict(path, limit, true).ok()?;
    Some(String::from_utf8_lossy(&raw).into_owned())
}

fn parse_proc_status_summary(status: &str) -> Option<(String, u32, Option<u64>, char)> {
    let mut name = None;
    let mut uid = None;
    let mut rss = None;
    let mut state = None;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("Name:") {
            let clean = sanitize_proc_text(value);
            if clean.is_empty() || clean.len() > 512 || name.replace(clean).is_some() {
                return None;
            }
        } else if let Some(value) = line.strip_prefix("Uid:") {
            // Display follows the effective uid. The action path checks
            // all four credentials, leader identity and protected binaries.
            let mut fields = value.split_ascii_whitespace();
            let real = fields.next()?;
            let effective = fields.next().unwrap_or(real).parse().ok()?;
            if uid.replace(effective).is_some() {
                return None;
            }
        } else if let Some(value) = line.strip_prefix("VmRSS:") {
            let mut parts = value.split_ascii_whitespace();
            let size = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|_| parts.next() == Some("kB") && parts.next().is_none());
            if rss.replace(size).is_some() {
                return None;
            }
        } else if let Some(value) = line.strip_prefix("State:") {
            let status = sanitize_proc_text(value).chars().next().unwrap_or('?');
            if state.replace(status).is_some() {
                return None;
            }
        }
    }
    Some((name?, uid?, rss.flatten(), state.unwrap_or('?')))
}

/// Format KiB RSS values concisely with attached binary units (`512KiB`, `2.0MiB`, `2.0GiB`)
/// so both `ZhCn` and `EnUs` copy validators treat them as valid numeric measurement tokens.
pub(crate) fn format_rss_human(rss_kib: Option<u64>) -> String {
    let Some(rss_kib) = rss_kib else {
        return "-".into();
    };
    if rss_kib >= 1024 * 1024 {
        format!("{:.1}GiB", rss_kib as f64 / (1024.0 * 1024.0))
    } else if rss_kib >= 1024 {
        format!("{:.1}MiB", rss_kib as f64 / 1024.0)
    } else {
        format!("{rss_kib}KiB")
    }
}
