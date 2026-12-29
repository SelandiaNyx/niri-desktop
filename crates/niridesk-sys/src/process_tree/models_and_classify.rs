//! Process-tree data models, cgroup v2 unit parser, subprocess role classifier, barrier/wrapper
//! guards, and path-compressed [`UnionFind`] for `niridesk_sys::process_tree`.
//!
//! - **What this file owns**: [`MAX_PROCESS_TREE_DEPTH`], [`ProcessAppIdentity`],
//!   [`ProcessGroupSort`], [`CgroupGroupUnit`], [`SubprocessRole`], [`ProcessTreeNode`],
//!   [`ProcessGroup`], [`GroupOpSummary`], [`extract_cgroup_grouping_unit`],
//!   [`classify_subprocess_role`], and internal grouping helpers.
//! - **Does NOT own**: 5-pass grouping (`grouping.rs`) or batch signals (`group_actions.rs`).
//! - **Safety boundaries**: Pure classification; zero `/proc` I/O or signal syscalls.

use serde::{Deserialize, Serialize};

use crate::system_ops::ProcessEntry;

/// Maximum indentation depth for subprocess tree rendering inside a single application group.
pub const MAX_PROCESS_TREE_DEPTH: u8 = 4;

/// Resolved desktop-application identity supplied by the caller (e.g. `DesktopAppIndex` in Studio)
/// so `niridesk-sys` stays decoupled from GTK icon themes while grouping by real app names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessAppIdentity {
    /// Native desktop stem or exact case-sensitive sandbox identifier.
    pub app_key: String,
    /// Localized display name (e.g. `"谷歌浏览器"` / `"Google Chrome"`).
    pub display_name: String,
    /// Optional GTK icon name or absolute path.
    pub icon: Option<String>,
    /// True when matched from a real `.desktop` entry (vs a generic semantic fallback icon).
    pub is_desktop_app: bool,
}

/// Sorting criterion shared between top-level application groups and intra-group sibling nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessGroupSort {
    Cpu,
    Memory,
    Name,
}

/// Dedicated cgroup v2 grouping unit extracted from `/proc/<pid>/cgroup`.
///
/// Generic catch-all slices (`/`, `init.scope`, `session-*.scope`, `user@*.service`, `app.slice`,
/// `session.slice`) intentionally return `None` so unrelated processes never get merged together.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CgroupGroupUnit {
    /// Systemd app/launcher scope (e.g. `app-com.google.Chrome-15855.scope`, `run-p105155-i106422.scope`).
    AppScope {
        unit: String,
        /// Root launcher PID encoded in systemd scope naming (`app-*-<pid>.scope` or `run-p<pid>-i*.scope`),
        /// enabling cross-scope unification when Chromium/Electron splits main + helper processes
        /// between `app-<class>-<pid>.scope` and `run-p<pid>-i<id>.scope`.
        root_pid: Option<i32>,
        /// True for per-game Steam scopes (`app-steam-app<appid>-*.scope`) which must remain
        /// separate top-level groups from the Steam launcher itself.
        is_distinct_game_scope: bool,
    },
    /// Dedicated systemd service unit (e.g. `niri.service`, `niridesk-shell.service`, `pipewire.service`).
    Service { unit: String },
    /// Container payload/monitor cgroup (e.g. Waydroid LXC, Docker, Podman).
    Container { container_key: String },
}

/// Functional role of a child subprocess inside a multi-process application group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubprocessRole {
    GpuProcess,
    Renderer,
    Utility,
    Zygote,
    CrashReporter,
    WebHelper,
    AudioService,
    WineProton,
    WaylandBridge,
    ShellHelper,
}

/// A single process positioned inside a [`ProcessGroup`]'s indented subprocess tree.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessTreeNode {
    pub process: ProcessEntry,
    /// Visual tree depth (`0` = group root/top-level member, `1..=4` = nested descendant).
    pub depth: u8,
    /// True when this node is the last child of its parent at this level (for `└─` vs `├─` guides).
    pub is_last_sibling: bool,
    /// Optional resolved per-process app identity (useful e.g. for an Android game inside Waydroid).
    pub app_identity: Option<ProcessAppIdentity>,
    /// Inferred helper role (GPU, Renderer, Utility, etc.) when applicable.
    pub role: Option<SubprocessRole>,
}

/// Aggregated application/service process group analogous to Windows Task Manager's expandable rows.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessGroup {
    /// Stable deterministic key used to preserve UI expand/collapse state across 2s live refreshes.
    pub key: String,
    /// Human-readable group name (`.desktop` localized app name, container/game name, or main binary).
    pub display_name: String,
    /// Best icon spec for the group header.
    pub icon: Option<String>,
    /// Representative root/leader PID of the group.
    pub leader_pid: i32,
    /// Optional cgroup unit label for tooltip diagnostics (e.g. `app-com.google.Chrome-15855.scope`).
    pub cgroup_label: Option<String>,
    /// Sum of CPU% across all member processes.
    pub total_cpu_percent: f32,
    /// Aggregated true memory footprint (`sum(effective_mem_kib)`, preferring kernel PSS).
    pub total_mem_kib: u64,
    /// Aggregated raw `VmRSS` (kept for tooltip/comparison alongside PSS).
    pub total_rss_kib: u64,
    /// True when at least one non-zero-memory member supplied kernel PSS (`smaps_rollup`).
    pub uses_pss: bool,
    /// True when every non-zero-memory member supplied exact kernel PSS (no RSS fallback mixed in).
    pub all_pss_exact: bool,
    /// True when any member process holds an open `/dev/dri/*` DRM file descriptor.
    pub uses_drm_gpu: bool,
    /// True when every member is owned by the active user UID.
    pub owned_by_current_user: bool,
    /// All user-controllable (`pid > 1`, `pid != self`, owned by current user) PIDs in this group.
    pub controllable_pids: Vec<i32>,
    /// Pre-order flattened subprocess tree nodes ready for direct UI rendering.
    pub members: Vec<ProcessTreeNode>,
}

/// Outcome report for batch process-group control actions (terminate, suspend/resume, CPU affinity).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupOpSummary {
    pub requested: usize,
    pub succeeded: usize,
    pub already_exited: usize,
    pub skipped_protected: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

/// Parse a dedicated cgroup v2 grouping unit from `/proc/<pid>/cgroup`.
///
/// Returns `None` for generic session/root slices, traversal segments (`.` / `..`), relative
/// paths, oversized strings, or control/Bidi characters so unrelated or hostile paths never merge.
pub fn extract_cgroup_grouping_unit(cgroup_path: &str) -> Option<CgroupGroupUnit> {
    if cgroup_path
        .chars()
        .any(|c| c.is_control() || crate::process_ctrl::is_bidi_format_char(c))
    {
        return None;
    }
    let raw_trimmed = cgroup_path.trim();
    if raw_trimmed.is_empty() || raw_trimmed.len() > 4096 || !raw_trimmed.starts_with('/') {
        return None;
    }
    let trimmed = raw_trimmed.trim_matches('/');
    if trimmed.is_empty() || trimmed.split('/').any(|seg| seg == "." || seg == "..") {
        return None;
    }

    // 1. Waydroid & LXC containers (`/lxc.payload.waydroid`, `/lxc.monitor.waydroid`, etc.)
    for seg in trimmed.split('/') {
        if let Some(name) = seg
            .strip_prefix("lxc.payload.")
            .or_else(|| seg.strip_prefix("lxc.monitor."))
            && !name.is_empty()
            && !name.starts_with('-')
            && !name.starts_with('.')
            && !name.contains('\\')
            && !name.chars().any(char::is_whitespace)
        {
            // Only the system-managed LXC roots represent Waydroid. A user
            // can name a delegated sub-cgroup identically; it must never be
            // joined to the real guest or inherit the Android group label.
            if name == "waydroid" {
                let (prefix, leaf) = cgroup_path.rsplit_once('/')?;
                if leaf != seg || !matches!(
                    prefix,
                    "" | "/system.slice" | "/system.slice/waydroid-container.service"
                ) {
                    return None;
                }
            }
            return Some(CgroupGroupUnit::Container {
                container_key: format!("lxc:{name}"),
            });
        }
        if seg.starts_with("docker-") && seg.ends_with(".scope") {
            return Some(CgroupGroupUnit::Container {
                container_key: seg.to_string(),
            });
        }
        if seg.starts_with("libpod-") && seg.ends_with(".scope") {
            return Some(CgroupGroupUnit::Container {
                container_key: seg.to_string(),
            });
        }
    }

    // Inspect the leaf cgroup segment.
    let leaf = trimmed.rsplit('/').next()?.trim();
    if leaf.is_empty() {
        return None;
    }

    // Reject generic catch-all session/init/slice cgroups.
    if leaf == "init.scope"
        || leaf.ends_with(".slice")
        || leaf.starts_with("session-") && leaf.ends_with(".scope")
        || (leaf.starts_with("user@") && leaf.ends_with(".service"))
    {
        return None;
    }

    if let Some(stem) = leaf.strip_suffix(".scope") {
        if stem.is_empty() || leaf.chars().any(char::is_whitespace) {
            return None;
        }
        let lower = leaf.to_ascii_lowercase();
        let is_distinct_game_scope =
            lower.starts_with("app-steam-app") || lower.contains("paradox\\x2dlauncher");
        let root_pid = parse_scope_root_pid(leaf);
        return Some(CgroupGroupUnit::AppScope {
            unit: leaf.to_string(),
            root_pid,
            is_distinct_game_scope,
        });
    }

    if let Some(stem) = leaf.strip_suffix(".service") {
        if stem.is_empty() || leaf.chars().any(char::is_whitespace) {
            return None;
        }
        return Some(CgroupGroupUnit::Service {
            unit: leaf.to_string(),
        });
    }

    None
}

/// Extract the launcher root PID embedded by systemd/Niri/xdg-desktop-portal in scope names:
/// - `run-p105155-i106422.scope` -> `Some(105155)`
/// - `app-com.google.Chrome-15855.scope` -> `Some(15855)`
/// - `app-flatpak-org.mozilla.firefox-12345.scope` -> `Some(12345)`
fn parse_scope_root_pid(unit: &str) -> Option<i32> {
    let stem = unit.strip_suffix(".scope")?;
    if let Some(rest) = stem.strip_prefix("run-p") {
        let pid_str = rest.split('-').next()?;
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let pid = pid_str.parse::<i32>().ok()?;
        return (pid > 1).then_some(pid);
    }
    if stem.starts_with("app-") {
        let tail = stem.rsplit('-').next()?;
        if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let pid = tail.parse::<i32>().ok()?;
        return (pid > 1).then_some(pid);
    }
    None
}

/// Classify a subprocess's functional helper role from its `comm` and `cmdline`.
pub fn classify_subprocess_role(proc: &ProcessEntry) -> Option<SubprocessRole> {
    let comm = proc.name.trim().to_ascii_lowercase();
    let cmd = proc.cmdline.to_ascii_lowercase();

    if cmd.contains("--type=gpu-process") {
        return Some(SubprocessRole::GpuProcess);
    }
    if cmd.contains("--type=renderer") || comm == "web content" || comm == "isolated web co" {
        return Some(SubprocessRole::Renderer);
    }
    if cmd.contains("--type=utility") {
        return Some(SubprocessRole::Utility);
    }
    if cmd.contains("--type=zygote") {
        return Some(SubprocessRole::Zygote);
    }
    if comm.contains("crashpad") || cmd.contains("--type=crashpad") {
        return Some(SubprocessRole::CrashReporter);
    }
    if comm.contains("steamwebhelper") {
        return Some(SubprocessRole::WebHelper);
    }
    if comm == "xwayland" || comm.starts_with("xwayland-sat") {
        return Some(SubprocessRole::WaylandBridge);
    }
    if comm == "wineserver"
        || comm.starts_with("wine64")
        || comm.starts_with("proton")
        || comm == "pv-adverb"
        || comm == "srt-bwrap"
        || comm == "reaper"
    {
        return Some(SubprocessRole::WineProton);
    }
    if comm == "pactl" || comm == "pipewire-pulse" || comm == "wireplumber" {
        return Some(SubprocessRole::AudioService);
    }
    if matches!(
        comm.as_str(),
        "cat" | "sh" | "bash" | "fish" | "zsh" | "srt-logger"
    ) {
        return Some(SubprocessRole::ShellHelper);
    }
    None
}

/// Returns true for system/session root processes across which `PPid` merging must NEVER cross.
pub(super) fn is_session_barrier_process(proc: &ProcessEntry) -> bool {
    if proc.pid <= 1 {
        return true;
    }
    let comm = proc.name.trim().to_ascii_lowercase();
    matches!(
        comm.as_str(),
        "systemd"
            | "(sd-pam)"
            | "init"
            | "niri"
            | "niri-session"
            | "dbus-broker"
            | "dbus-broker-lau"
            | "dbus-daemon"
            | "greetd"
            | "login"
            | "sshd"
            | "sshd-session"
            | "kthreadd"
    )
}

/// Returns true for generic wrapper/launcher executables that should NOT be chosen as a group's
/// headline display name when a real application binary exists inside the same group.
pub(super) fn is_wrapper_or_generic_comm(comm: &str) -> bool {
    let lower = comm.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "sh" | "bash"
            | "dash"
            | "zsh"
            | "fish"
            | "cat"
            | "env"
            | "python"
            | "python3"
            | "node"
            | "java"
            | "perl"
            | "ruby"
            | "srt-logger"
            | "srt-bwrap"
            | "srt-client-cont"
            | "pv-adverb"
            | "reaper"
            | "chrome_crashpad"
            | "crashpad_handle"
            | "x86_64-linux-gn"
            | "bwrap"
    )
}

/// Returns true for multi-worker daemon names that can safely merge by `(uid, comm)` when
/// ungrouped (explicitly excluding generic shells/interpreters so unrelated scripts stay separate).
pub(super) fn can_merge_by_comm_fallback(proc: &ProcessEntry) -> bool {
    let lower = proc.name.trim().to_ascii_lowercase();
    if lower.is_empty() || is_wrapper_or_generic_comm(&lower) || is_session_barrier_process(proc) {
        return false;
    }
    // Keep individual kernel threads separate unless they share exact name.
    true
}

/// Small path-compressed Union-Find (Disjoint Set Union) for deterministic O(N α(N)) grouping.
pub(super) struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    pub(super) fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    pub(super) fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let grand = self.parent[self.parent[x]];
            self.parent[x] = grand;
            x = grand;
        }
        x
    }

    pub(super) fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] = self.rank[ra].saturating_add(1);
        }
    }
}
