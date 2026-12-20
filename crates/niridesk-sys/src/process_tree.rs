//! Windows-style application process grouping, internal parent-child tree construction,
//! kernel PSS memory aggregation, subprocess role classification, and safe batch group
//! governance (`SIGTERM`/`SIGKILL`, `SIGSTOP`/`SIGCONT`, and CPU core affinity) for NiriDesk.
//!
//! ## What This Module Owns
//! - [`extract_cgroup_grouping_unit`]: Universal Arch/systemd/LXC/Flatpak cgroup v2 unit parser
//!   that ignores catch-all session slices while extracting dedicated app scopes, services,
//!   containers, and encoded launcher root PIDs.
//! - [`build_process_groups`]: Deterministic 5-pass Union-Find grouper that accurately unifies
//!   multi-process apps (Chrome/Chromium/Electron/Firefox/Steam/QQ/Telegram/Waydroid/services)
//!   across cross-scope `app-*-<pid>.scope` + `run-p<pid>-*.scope` splits, keeps distinct Steam
//!   games separate from the Steam launcher, computes true proportional memory (`sum(PSS)` with
//!   graceful `VmRSS` fallback for unprivileged targets), and builds an indented cycle-safe
//!   internal `PPid -> Pid` subprocess tree inside every group.
//! - [`classify_subprocess_role`]: Pure heuristic identifying common browser/Electron/Steam/Wine
//!   helper roles (GPU, Renderer, Utility, Zygote, Crash Reporter, Web Helper, etc.).
//! - Safe batch group operations ([`terminate_user_process_group`],
//!   [`suspend_or_resume_process_group`], [`apply_cpu_affinity_to_group`]) strictly enforcing
//!   `pid > 1`, `pid != self`, and active-UID ownership on every PID.
//!
//! ## What This Module Does NOT Own
//! - `/proc` polling (`system_ops/gaming_and_affinity.rs`), GTK4 widget construction
//!   (`niridesk-studio`), or single-PID `nice`/detail popovers (`process_ctrl.rs`).
//!
//! ## Hardware & Fault-Isolation Invariants
//! - Zero host paths, zero hardcoded hardware IDs, and zero assumptions that systemd user scopes
//!   exist: on non-scope / terminal-launched processes, gracefully falls back to `.desktop`
//!   identity + `PPid` tree + non-generic daemon name grouping.
//! - Tree construction is strictly cycle-safe against hostile or recycled `ppid` chains.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::process_ctrl::suspend_or_resume_process;
use crate::system_ops::{
    ProcessEntry, SystemOpsError, apply_cpu_affinity_to_pid, terminate_user_process,
};

/// Maximum indentation depth for subprocess tree rendering inside a single application group.
pub const MAX_PROCESS_TREE_DEPTH: u8 = 4;

/// Resolved desktop-application identity supplied by the caller (e.g. `DesktopAppIndex` in Studio)
/// so `niridesk-sys` stays decoupled from GTK icon themes while grouping by real app names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessAppIdentity {
    /// Canonical lowercase app key (e.g. `.desktop` stem like `"google-chrome"`, `"qq"`, `"waydroid"`).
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
/// Returns `None` for generic session/root slices so unrelated apps are never falsely collapsed.
pub fn extract_cgroup_grouping_unit(cgroup_path: &str) -> Option<CgroupGroupUnit> {
    let trimmed = cgroup_path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    // 1. Waydroid & LXC containers (`/lxc.payload.waydroid`, `/lxc.monitor.waydroid`, etc.)
    for seg in trimmed.split('/') {
        if let Some(name) = seg
            .strip_prefix("lxc.payload.")
            .or_else(|| seg.strip_prefix("lxc.monitor."))
            && !name.is_empty()
        {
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

    if leaf.ends_with(".scope") {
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

    if leaf.ends_with(".service") {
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
        let pid = pid_str.parse::<i32>().ok()?;
        return (pid > 1).then_some(pid);
    }
    if stem.starts_with("app-") {
        let tail = stem.rsplit('-').next()?;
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
fn is_session_barrier_process(proc: &ProcessEntry) -> bool {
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
fn is_wrapper_or_generic_comm(comm: &str) -> bool {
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
fn can_merge_by_comm_fallback(proc: &ProcessEntry) -> bool {
    let lower = proc.name.trim().to_ascii_lowercase();
    if lower.is_empty() || is_wrapper_or_generic_comm(&lower) || is_session_barrier_process(proc) {
        return false;
    }
    // Keep individual kernel threads separate unless they share exact name.
    true
}

/// Small path-compressed Union-Find (Disjoint Set Union) for deterministic O(N α(N)) grouping.
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let grand = self.parent[self.parent[x]];
            self.parent[x] = grand;
            x = grand;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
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

/// Build Windows-style aggregated application process groups with cycle-safe internal subprocess
/// trees and true PSS memory totals.
///
/// `resolve_app` lets callers (such as `niridesk-studio`'s `DesktopAppIndex`) attach localized
/// `.desktop` names & icons to each process before grouping.
pub fn build_process_groups<F>(
    procs: &[ProcessEntry],
    sort: ProcessGroupSort,
    self_pid: i32,
    resolve_app: F,
) -> Vec<ProcessGroup>
where
    F: Fn(&ProcessEntry) -> Option<ProcessAppIdentity>,
{
    let n = procs.len();
    if n == 0 {
        return Vec::new();
    }

    let mut pid_to_idx: HashMap<i32, usize> = HashMap::with_capacity(n);
    let mut cgroups: Vec<Option<CgroupGroupUnit>> = Vec::with_capacity(n);
    let mut identities: Vec<Option<ProcessAppIdentity>> = Vec::with_capacity(n);

    for (i, p) in procs.iter().enumerate() {
        pid_to_idx.insert(p.pid, i);
        cgroups.push(extract_cgroup_grouping_unit(&p.cgroup_path));
        identities.push(resolve_app(p));
    }

    let mut uf = UnionFind::new(n);

    // Pass 1: Merge all processes belonging to the exact same dedicated cgroup unit
    // (`app-*.scope`, `run-p*.scope`, `*.service`, `/lxc.payload.waydroid`, etc.).
    let mut by_cgroup: HashMap<CgroupGroupUnit, usize> = HashMap::new();
    for (i, cg) in cgroups.iter().enumerate() {
        if let Some(unit) = cg {
            if let Some(&first) = by_cgroup.get(unit) {
                uf.union(first, i);
            } else {
                by_cgroup.insert(unit.clone(), i);
            }
        }
    }

    // Pass 2: Cross-scope root-PID bridge!
    // Handles Chromium/Electron apps where Niri/Chrome moves the main window process into
    // `app-<WM_CLASS>-<ROOT_PID>.scope` while child helpers remain in `run-p<ROOT_PID>-i*.scope`
    // (or `app-niri-sh-<ROOT_PID>.scope`), while keeping distinct Steam game scopes separate.
    let mut by_scope_root_pid: HashMap<i32, usize> = HashMap::new();
    for (i, cg) in cgroups.iter().enumerate() {
        if let Some(CgroupGroupUnit::AppScope {
            root_pid: Some(rpid),
            ..
        }) = cg
        {
            if let Some(&first) = by_scope_root_pid.get(rpid) {
                uf.union(first, i);
            } else {
                by_scope_root_pid.insert(*rpid, i);
            }
            if let Some(&root_idx) = pid_to_idx.get(rpid)
                && !is_session_barrier_process(&procs[root_idx])
                && procs[root_idx].uid == procs[i].uid
            {
                uf.union(root_idx, i);
            }
        }
    }

    // Pass 3: Compatible PPid parent-child bridge for processes without a conflicting dedicated
    // cgroup unit (e.g. terminal-launched apps, non-systemd environments, or helpers spawned
    // outside a scope). Never merges across session roots (`systemd`/`niri`) or into a child that
    // explicitly owns a distinct dedicated scope/service/container (such as a Steam game).
    for (i, p) in procs.iter().enumerate() {
        let Some(&parent_idx) = pid_to_idx.get(&p.ppid) else {
            continue;
        };
        if parent_idx == i {
            continue;
        }
        let parent = &procs[parent_idx];
        if parent.uid != p.uid || is_session_barrier_process(parent) {
            continue;
        }
        let compatible = match (&cgroups[i], &cgroups[parent_idx]) {
            (None, _) => true,
            (Some(a), Some(b)) if a == b => true,
            // Allow child in `run-p*` or `app-niri-*` to bridge to parent if they share a desktop app
            (
                Some(CgroupGroupUnit::AppScope {
                    is_distinct_game_scope: false,
                    ..
                }),
                Some(CgroupGroupUnit::AppScope {
                    is_distinct_game_scope: false,
                    ..
                }),
            ) => match (&identities[i], &identities[parent_idx]) {
                (Some(ai), Some(ap)) => ai.is_desktop_app && ap.is_desktop_app && ai.app_key == ap.app_key,
                _ => false,
            },
            _ => false,
        };
        if compatible {
            uf.union(parent_idx, i);
        }
    }

    // Collect intermediate clusters so Pass 4 can check whether a cluster is a distinct game scope
    // or a multi-app container before unifying by `.desktop` app_key.
    let mut cluster_has_distinct_game: HashMap<usize, bool> = HashMap::new();
    let mut cluster_is_service: HashMap<usize, bool> = HashMap::new();
    for (i, cg) in cgroups.iter().enumerate() {
        let r = uf.find(i);
        match cg {
            Some(CgroupGroupUnit::AppScope {
                is_distinct_game_scope: true,
                ..
            }) => {
                cluster_has_distinct_game.insert(r, true);
            }
            Some(CgroupGroupUnit::Service { .. }) => {
                cluster_is_service.insert(r, true);
            }
            _ => {}
        }
    }

    // Pass 4: Desktop App Identity unification (merges multiple instances/scopes of the same
    // desktop app, e.g. two Chrome windows or Waydroid host session + `/lxc.payload.waydroid`,
    // while keeping distinct Steam games and systemd daemons isolated).
    let mut by_desktop_app: HashMap<(u32, String), usize> = HashMap::new();
    for i in 0..n {
        let r = uf.find(i);
        if *cluster_has_distinct_game.get(&r).unwrap_or(&false)
            || *cluster_is_service.get(&r).unwrap_or(&false)
        {
            continue;
        }
        // Only unify by desktop app_key when the process itself carries a real `.desktop` match.
        // Skip Android sub-app entries (`waydroid.*`) so they stay inside their Waydroid container
        // rather than pulling unrelated host processes.
        if let Some(ref id) = identities[i]
            && id.is_desktop_app
            && !id.app_key.is_empty()
            && !id.app_key.starts_with("waydroid.")
        {
            let key = (procs[i].uid, id.app_key.clone());
            if let Some(&first) = by_desktop_app.get(&key) {
                let r_first = uf.find(first);
                if !*cluster_has_distinct_game.get(&r_first).unwrap_or(&false)
                    && !*cluster_is_service.get(&r_first).unwrap_or(&false)
                {
                    uf.union(first, i);
                }
            } else {
                by_desktop_app.insert(key, i);
            }
        }
    }

    // Pass 5: Fallback grouping for ungrouped identical multi-worker non-generic daemons
    // (same UID + same executable name, neither in a dedicated app/game scope nor matched to
    // different desktop apps).
    let mut cluster_sizes: HashMap<usize, usize> = HashMap::new();
    for i in 0..n {
        *cluster_sizes.entry(uf.find(i)).or_insert(0) += 1;
    }
    let mut by_singleton_comm: HashMap<(u32, String), usize> = HashMap::new();
    for i in 0..n {
        let r = uf.find(i);
        if cluster_sizes.get(&r).copied().unwrap_or(0) != 1 {
            continue;
        }
        if cgroups[i].is_some() || !can_merge_by_comm_fallback(&procs[i]) {
            continue;
        }
        let key = (procs[i].uid, procs[i].name.trim().to_ascii_lowercase());
        if let Some(&first) = by_singleton_comm.get(&key) {
            uf.union(first, i);
        } else {
            by_singleton_comm.insert(key, i);
        }
    }

    // Materialize final groups.
    let mut buckets: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        buckets.entry(uf.find(i)).or_default().push(i);
    }

    let mut groups: Vec<ProcessGroup> = Vec::with_capacity(buckets.len());
    for (_, member_indices) in buckets {
        groups.push(assemble_process_group(
            procs,
            &cgroups,
            &identities,
            &member_indices,
            sort,
            self_pid,
        ));
    }

    sort_process_groups(&mut groups, sort);
    groups
}

fn assemble_process_group(
    procs: &[ProcessEntry],
    cgroups: &[Option<CgroupGroupUnit>],
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    sort: ProcessGroupSort,
    self_pid: i32,
) -> ProcessGroup {
    let mut total_cpu_percent: f32 = 0.0;
    let mut total_mem_kib: u64 = 0;
    let mut total_rss_kib: u64 = 0;
    let mut uses_pss = false;
    let mut saw_rss_only_nonzero = false;
    let mut uses_drm_gpu = false;
    let mut owned_by_current_user = true;
    let mut controllable_pids: Vec<i32> = Vec::new();
    let mut cgroup_label: Option<String> = None;
    let mut is_waydroid_container = false;

    for &idx in member_indices {
        let p = &procs[idx];
        total_cpu_percent += p.cpu_percent;
        let eff = p.effective_mem_kib();
        total_mem_kib = total_mem_kib.saturating_add(eff);
        total_rss_kib = total_rss_kib.saturating_add(p.rss_kib);
        if p.pss_kib.is_some() && eff > 0 {
            uses_pss = true;
        } else if p.rss_kib > 0 {
            saw_rss_only_nonzero = true;
        }
        if p.uses_drm_gpu {
            uses_drm_gpu = true;
        }
        if !p.owned_by_current_user {
            owned_by_current_user = false;
        }
        if p.owned_by_current_user && p.pid > 1 && p.pid != self_pid {
            controllable_pids.push(p.pid);
        }
        if let Some(ref cg) = cgroups[idx] {
            match cg {
                CgroupGroupUnit::Container { container_key } => {
                    if container_key == "lxc:waydroid" {
                        is_waydroid_container = true;
                    }
                    if cgroup_label.is_none() {
                        cgroup_label = Some(container_key.clone());
                    }
                }
                CgroupGroupUnit::AppScope { unit, .. } => {
                    // Prefer descriptive `app-*.scope` label over opaque `run-p*.scope`.
                    let replace = match cgroup_label.as_deref() {
                        None => true,
                        Some(cur) => cur.starts_with("run-p") && unit.starts_with("app-"),
                    };
                    if replace {
                        cgroup_label = Some(unit.clone());
                    }
                }
                CgroupGroupUnit::Service { unit } => {
                    if cgroup_label.is_none() {
                        cgroup_label = Some(unit.clone());
                    }
                }
            }
        }
    }
    controllable_pids.sort_unstable();

    // Pick group leader (best representative for display name, icon, and stable group key).
    let leader_idx = choose_group_leader(procs, identities, member_indices, is_waydroid_container);
    let leader = &procs[leader_idx];

    let (display_name, icon, stable_identity) = if is_waydroid_container {
        // Prefer the Waydroid desktop entry if any member resolved to it, otherwise "Waydroid".
        let waydroid_id = member_indices.iter().find_map(|&idx| {
            identities[idx]
                .as_ref()
                .filter(|id| id.is_desktop_app && id.app_key == "waydroid")
        });
        if let Some(id) = waydroid_id {
            (
                id.display_name.clone(),
                id.icon.clone().or_else(|| Some("waydroid".to_string())),
                "container:waydroid".to_string(),
            )
        } else {
            (
                "Waydroid".to_string(),
                Some("waydroid".to_string()),
                "container:waydroid".to_string(),
            )
        }
    } else if let Some(ref id) = identities[leader_idx] {
        let key = if id.is_desktop_app && !id.app_key.is_empty() {
            if let Some(ref cg_lbl) = cgroup_label
                && (cg_lbl.to_ascii_lowercase().starts_with("app-steam-app")
                    || cg_lbl.to_ascii_lowercase().contains("paradox\\x2dlauncher"))
            {
                format!("scope:{cg_lbl}")
            } else {
                format!("app:{}:{}", leader.uid, id.app_key)
            }
        } else if let Some(ref cg_lbl) = cgroup_label {
            format!("cg:{cg_lbl}")
        } else {
            format!("comm:{}:{}", leader.uid, leader.name.to_ascii_lowercase())
        };
        (id.display_name.clone(), id.icon.clone(), key)
    } else {
        let fallback_icon = member_indices
            .iter()
            .find_map(|&idx| identities[idx].as_ref().and_then(|id| id.icon.clone()));
        let key = if let Some(ref cg_lbl) = cgroup_label {
            format!("cg:{cg_lbl}")
        } else if member_indices.len() == 1 {
            format!("pid:{}", leader.pid)
        } else {
            format!("comm:{}:{}", leader.uid, leader.name.to_ascii_lowercase())
        };
        (leader.name.clone(), fallback_icon, key)
    };

    let members = build_internal_tree(procs, identities, member_indices, sort);

    ProcessGroup {
        key: stable_identity,
        display_name,
        icon,
        leader_pid: leader.pid,
        cgroup_label,
        total_cpu_percent,
        total_mem_kib,
        total_rss_kib,
        uses_pss,
        all_pss_exact: uses_pss && !saw_rss_only_nonzero,
        uses_drm_gpu,
        owned_by_current_user,
        controllable_pids,
        members,
    }
}

/// Choose the most representative member index in a group to provide the group headline & icon.
fn choose_group_leader(
    procs: &[ProcessEntry],
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    is_waydroid_container: bool,
) -> usize {
    let member_pids: HashSet<i32> = member_indices.iter().map(|&i| procs[i].pid).collect();
    let mut best_idx = member_indices[0];
    let mut best_score: (u8, u8, u8, u64, i32) = (0, 0, 0, 0, i32::MIN);

    for &idx in member_indices {
        let p = &procs[idx];
        let id = identities[idx].as_ref();
        let desktop_tier: u8 = match id {
            Some(i) if i.is_desktop_app => {
                if is_waydroid_container && i.app_key == "waydroid" {
                    3
                } else if is_waydroid_container && i.app_key.starts_with("waydroid.") {
                    1
                } else {
                    2
                }
            }
            _ => 0,
        };
        let non_wrapper: u8 = u8::from(!is_wrapper_or_generic_comm(&p.name));
        // Prefer top-level group roots (whose parent is outside the group) over deep helpers.
        let is_root: u8 = u8::from(!member_pids.contains(&p.ppid));
        let mem = p.effective_mem_kib();
        let score = (desktop_tier, non_wrapper, is_root, mem, -p.pid);
        if score > best_score {
            best_score = score;
            best_idx = idx;
        }
    }
    best_idx
}

/// Build a cycle-safe pre-order indented subprocess tree from `PPid -> Pid` within a single group.
fn build_internal_tree(
    procs: &[ProcessEntry],
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    sort: ProcessGroupSort,
) -> Vec<ProcessTreeNode> {
    let mut pid_to_idx: HashMap<i32, usize> = HashMap::with_capacity(member_indices.len());
    for &idx in member_indices {
        pid_to_idx.insert(procs[idx].pid, idx);
    }

    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for &idx in member_indices {
        let ppid = procs[idx].ppid;
        if let Some(&p_idx) = pid_to_idx.get(&ppid)
            && p_idx != idx
        {
            children.entry(p_idx).or_default().push(idx);
        } else {
            roots.push(idx);
        }
    }

    // Guard against cyclic PPid graphs where no node had an external parent.
    if roots.is_empty() && !member_indices.is_empty() {
        let mut fallback = member_indices.to_vec();
        sort_member_indices(&mut fallback, procs, identities, sort);
        roots.push(fallback[0]);
    } else {
        sort_member_indices(&mut roots, procs, identities, sort);
    }

    for list in children.values_mut() {
        sort_member_indices(list, procs, identities, sort);
    }

    struct TreeDfsCtx<'a> {
        procs: &'a [ProcessEntry],
        identities: &'a [Option<ProcessAppIdentity>],
        children: &'a HashMap<usize, Vec<usize>>,
        visited: HashSet<usize>,
        out: Vec<ProcessTreeNode>,
    }

    fn dfs(idx: usize, depth: u8, is_last: bool, ctx: &mut TreeDfsCtx<'_>) {
        if !ctx.visited.insert(idx) {
            return;
        }
        let proc = ctx.procs[idx].clone();
        let role = classify_subprocess_role(&proc);
        ctx.out.push(ProcessTreeNode {
            process: proc,
            depth: depth.min(MAX_PROCESS_TREE_DEPTH),
            is_last_sibling: is_last,
            app_identity: ctx.identities[idx].clone(),
            role,
        });
        if let Some(kids) = ctx.children.get(&idx) {
            let unvisited_kids: Vec<usize> = kids
                .iter()
                .copied()
                .filter(|k| !ctx.visited.contains(k))
                .collect();
            let last_pos = unvisited_kids.len().saturating_sub(1);
            for (pos, kid) in unvisited_kids.into_iter().enumerate() {
                dfs(kid, depth.saturating_add(1), pos == last_pos, ctx);
            }
        }
    }

    let mut ctx = TreeDfsCtx {
        procs,
        identities,
        children: &children,
        visited: HashSet::with_capacity(member_indices.len()),
        out: Vec::with_capacity(member_indices.len()),
    };

    let root_last = roots.len().saturating_sub(1);
    for (pos, r) in roots.into_iter().enumerate() {
        dfs(r, 0, pos == root_last, &mut ctx);
    }

    // Drain any disconnected cycle members so zero processes are ever lost.
    if ctx.visited.len() < member_indices.len() {
        let mut orphans: Vec<usize> = member_indices
            .iter()
            .copied()
            .filter(|idx| !ctx.visited.contains(idx))
            .collect();
        sort_member_indices(&mut orphans, procs, identities, sort);
        let orphan_last = orphans.len().saturating_sub(1);
        for (pos, idx) in orphans.into_iter().enumerate() {
            dfs(idx, 0, pos == orphan_last, &mut ctx);
        }
    }

    ctx.out
}

fn sort_member_indices(
    indices: &mut [usize],
    procs: &[ProcessEntry],
    identities: &[Option<ProcessAppIdentity>],
    sort: ProcessGroupSort,
) {
    indices.sort_unstable_by(|&a, &b| {
        let pa = &procs[a];
        let pb = &procs[b];
        match sort {
            ProcessGroupSort::Cpu => pb
                .cpu_percent
                .partial_cmp(&pa.cpu_percent)
                .unwrap_or(Ordering::Equal)
                .then_with(|| pb.effective_mem_kib().cmp(&pa.effective_mem_kib()))
                .then_with(|| pa.pid.cmp(&pb.pid)),
            ProcessGroupSort::Memory => pb
                .effective_mem_kib()
                .cmp(&pa.effective_mem_kib())
                .then_with(|| {
                    pb.cpu_percent
                        .partial_cmp(&pa.cpu_percent)
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| pa.pid.cmp(&pb.pid)),
            ProcessGroupSort::Name => {
                let na = identities[a]
                    .as_ref()
                    .map(|i| i.display_name.as_str())
                    .unwrap_or(&pa.name)
                    .to_ascii_lowercase();
                let nb = identities[b]
                    .as_ref()
                    .map(|i| i.display_name.as_str())
                    .unwrap_or(&pb.name)
                    .to_ascii_lowercase();
                na.cmp(&nb).then_with(|| pa.pid.cmp(&pb.pid))
            }
        }
    });
}

fn sort_process_groups(groups: &mut [ProcessGroup], sort: ProcessGroupSort) {
    groups.sort_unstable_by(|a, b| match sort {
        ProcessGroupSort::Cpu => b
            .total_cpu_percent
            .partial_cmp(&a.total_cpu_percent)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.total_mem_kib.cmp(&a.total_mem_kib))
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
        ProcessGroupSort::Memory => b
            .total_mem_kib
            .cmp(&a.total_mem_kib)
            .then_with(|| {
                b.total_cpu_percent
                    .partial_cmp(&a.total_cpu_percent)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
        ProcessGroupSort::Name => a
            .display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
    });
}

/// Deduplicate & validate PID list, refusing protected PIDs (`<= 1` or `self_pid`).
fn partition_safe_group_pids(pids: &[i32]) -> (Vec<i32>, usize) {
    let self_pid = std::process::id() as i32;
    let mut seen = HashSet::with_capacity(pids.len());
    let mut safe = Vec::with_capacity(pids.len());
    let mut skipped_protected = 0usize;

    for &pid in pids {
        if !seen.insert(pid) {
            continue;
        }
        if pid <= 1 || pid == self_pid {
            skipped_protected += 1;
            continue;
        }
        safe.push(pid);
    }
    (safe, skipped_protected)
}

/// Safely terminate every user-owned process in a group (`SIGTERM` or `SIGKILL`), strictly
/// enforcing `pid > 1`, `pid != self`, and active-UID ownership on each PID.
///
/// Tolerates processes that already exited (`no longer exists`) after their parent terminated.
pub fn terminate_user_process_group(
    pids: &[i32],
    force_sigkill: bool,
) -> Result<GroupOpSummary, SystemOpsError> {
    let (safe_pids, skipped_protected) = partition_safe_group_pids(pids);
    if safe_pids.is_empty() {
        return Err(SystemOpsError::PermissionDenied(
            "no user-controllable PIDs in target process group".into(),
        ));
    }
    let mut summary = GroupOpSummary {
        requested: safe_pids.len(),
        skipped_protected,
        ..GroupOpSummary::default()
    };
    for pid in safe_pids {
        match terminate_user_process(pid, force_sigkill) {
            Ok(()) => summary.succeeded += 1,
            Err(SystemOpsError::Validation(msg)) if msg.contains("no longer exists") => {
                summary.already_exited += 1;
            }
            Err(SystemOpsError::PermissionDenied(_)) => {
                summary.skipped_protected += 1;
            }
            Err(err) => {
                summary.failed += 1;
                if summary.first_error.is_none() {
                    summary.first_error = Some(err.to_string());
                }
            }
        }
    }
    if summary.succeeded == 0 && summary.already_exited == 0 {
        return Err(SystemOpsError::PermissionDenied(
            summary
                .first_error
                .unwrap_or_else(|| "unable to terminate any process in group".into()),
        ));
    }
    Ok(summary)
}

/// Safely suspend (`SIGSTOP`) or resume (`SIGCONT`) every user-owned process in a group.
pub fn suspend_or_resume_process_group(
    pids: &[i32],
    suspend: bool,
) -> Result<GroupOpSummary, SystemOpsError> {
    let (safe_pids, skipped_protected) = partition_safe_group_pids(pids);
    if safe_pids.is_empty() {
        return Err(SystemOpsError::PermissionDenied(
            "no user-controllable PIDs in target process group".into(),
        ));
    }
    let mut summary = GroupOpSummary {
        requested: safe_pids.len(),
        skipped_protected,
        ..GroupOpSummary::default()
    };
    for pid in safe_pids {
        match suspend_or_resume_process(pid, suspend) {
            Ok(()) => summary.succeeded += 1,
            Err(SystemOpsError::Validation(msg)) if msg.contains("no longer exists") => {
                summary.already_exited += 1;
            }
            Err(SystemOpsError::PermissionDenied(_)) => {
                summary.skipped_protected += 1;
            }
            Err(err) => {
                summary.failed += 1;
                if summary.first_error.is_none() {
                    summary.first_error = Some(err.to_string());
                }
            }
        }
    }
    if summary.succeeded == 0 && summary.already_exited == 0 {
        return Err(SystemOpsError::PermissionDenied(
            summary
                .first_error
                .unwrap_or_else(|| "unable to signal any process in group".into()),
        ));
    }
    Ok(summary)
}

/// Apply live CPU core affinity (`sched_setaffinity` across all threads) to every user-owned
/// process in a group.
pub fn apply_cpu_affinity_to_group(
    pids: &[i32],
    cpu_ids: &[u32],
) -> Result<GroupOpSummary, SystemOpsError> {
    if cpu_ids.is_empty() {
        return Err(SystemOpsError::Validation(
            "CPU affinity list cannot be empty".into(),
        ));
    }
    let (safe_pids, skipped_protected) = partition_safe_group_pids(pids);
    if safe_pids.is_empty() {
        return Err(SystemOpsError::PermissionDenied(
            "no user-controllable PIDs in target process group".into(),
        ));
    }
    let mut summary = GroupOpSummary {
        requested: safe_pids.len(),
        skipped_protected,
        ..GroupOpSummary::default()
    };
    for pid in safe_pids {
        match apply_cpu_affinity_to_pid(pid, cpu_ids) {
            Ok(_) => summary.succeeded += 1,
            Err(SystemOpsError::Validation(msg)) if msg.contains("no longer exists") => {
                summary.already_exited += 1;
            }
            Err(SystemOpsError::PermissionDenied(_)) => {
                summary.skipped_protected += 1;
            }
            Err(err) => {
                summary.failed += 1;
                if summary.first_error.is_none() {
                    summary.first_error = Some(err.to_string());
                }
            }
        }
    }
    if summary.succeeded == 0 && summary.already_exited == 0 {
        return Err(SystemOpsError::PermissionDenied(
            summary
                .first_error
                .unwrap_or_else(|| "unable to apply CPU affinity to any process in group".into()),
        ));
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn mk_proc(
        pid: i32,
        ppid: i32,
        name: &str,
        cmdline: &str,
        cpu: f32,
        rss_kib: u64,
        pss_kib: Option<u64>,
        cgroup_path: &str,
        gpu: bool,
    ) -> ProcessEntry {
        ProcessEntry {
            pid,
            ppid,
            uid: 1000,
            owned_by_current_user: true,
            name: name.to_string(),
            cmdline: cmdline.to_string(),
            cpu_percent: cpu,
            rss_kib,
            pss_kib,
            cgroup_path: cgroup_path.to_string(),
            uses_drm_gpu: gpu,
        }
    }

    #[test]
    fn cgroup_parser_extracts_app_scopes_services_and_containers_while_ignoring_generic_slices() {
        assert_eq!(
            extract_cgroup_grouping_unit("/user.slice/user-1000.slice/session-9.scope"),
            None
        );
        assert_eq!(
            extract_cgroup_grouping_unit("/user.slice/user-1000.slice/user@1000.service/init.scope"),
            None
        );
        assert_eq!(extract_cgroup_grouping_unit("/"), None);

        assert_eq!(
            extract_cgroup_grouping_unit(
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope"
            ),
            Some(CgroupGroupUnit::AppScope {
                unit: "app-com.google.Chrome-15855.scope".into(),
                root_pid: Some(15855),
                is_distinct_game_scope: false,
            })
        );
        assert_eq!(
            extract_cgroup_grouping_unit(
                "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p279678-i320630.scope"
            ),
            Some(CgroupGroupUnit::AppScope {
                unit: "run-p279678-i320630.scope".into(),
                root_pid: Some(279678),
                is_distinct_game_scope: false,
            })
        );
        assert_eq!(
            extract_cgroup_grouping_unit(
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam-app394360-405036.scope"
            ),
            Some(CgroupGroupUnit::AppScope {
                unit: "app-steam-app394360-405036.scope".into(),
                root_pid: Some(405036),
                is_distinct_game_scope: true,
            })
        );
        assert_eq!(
            extract_cgroup_grouping_unit("/lxc.payload.waydroid"),
            Some(CgroupGroupUnit::Container {
                container_key: "lxc:waydroid".into(),
            })
        );
        assert_eq!(
            extract_cgroup_grouping_unit(
                "/user.slice/user-1000.slice/user@1000.service/session.slice/niridesk-shell.service"
            ),
            Some(CgroupGroupUnit::Service {
                unit: "niridesk-shell.service".into(),
            })
        );
    }

    #[test]
    fn groups_chrome_qq_steam_game_and_waydroid_accurately_with_true_pss_totals() {
        let procs = vec![
            // Chrome split across app-com.google.Chrome-15855.scope + app-niri-sh-15855.scope
            mk_proc(
                15855,
                13844,
                "chrome",
                "/opt/google/chrome/chrome",
                4.0,
                400_000,
                Some(220_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope",
                false,
            ),
            mk_proc(
                15876,
                15855,
                "chrome",
                "/opt/google/chrome/chrome --type=gpu-process",
                6.5,
                500_000,
                Some(280_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope",
                true,
            ),
            mk_proc(
                15860,
                15855,
                "cat",
                "cat",
                0.0,
                4_000,
                Some(500),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.google.Chrome-15855.scope",
                false,
            ),
            mk_proc(
                15863,
                13844,
                "chrome_crashpad",
                "/opt/google/chrome/chrome_crashpad_handler",
                0.1,
                10_000,
                Some(2_500),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-niri-sh-15855.scope",
                false,
            ),
            // QQ split across app-org.chromium.Chromium-279678.scope + run-p279678-i320630.scope
            mk_proc(
                279678,
                13844,
                "qq",
                "/opt/QQ/qq",
                2.0,
                300_000,
                Some(150_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.chromium.Chromium-279678.scope",
                true,
            ),
            mk_proc(
                279684,
                279678,
                "qq",
                "/opt/QQ/qq --type=renderer",
                1.5,
                250_000,
                Some(90_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p279678-i320630.scope",
                false,
            ),
            // Steam launcher in run-p105155-i106422.scope
            mk_proc(
                105155,
                13844,
                "bash",
                "bash /usr/bin/steam",
                0.0,
                4_000,
                Some(1_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p105155-i106422.scope",
                false,
            ),
            mk_proc(
                108639,
                105155,
                "steam",
                "/home/user/.local/share/Steam/ubuntu12_32/steam",
                1.2,
                300_000,
                Some(180_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p105155-i106422.scope",
                false,
            ),
            mk_proc(
                108689,
                108639,
                "steamwebhelper",
                "steamwebhelper --type=renderer",
                2.3,
                450_000,
                Some(200_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p105155-i106422.scope",
                true,
            ),
            // Distinct Steam game scope MUST stay separate from Steam launcher!
            mk_proc(
                405036,
                108639,
                "hoi4",
                "/games/steamapps/common/Hearts of Iron IV/hoi4",
                42.0,
                2_000_000,
                Some(1_900_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam-app394360-405036.scope",
                true,
            ),
            // Waydroid host session + LXC payload merge into 1 Waydroid group
            mk_proc(
                15343,
                13844,
                "python3",
                "python3 /usr/bin/waydroid session start",
                0.2,
                40_000,
                Some(22_000),
                "/user.slice/user-1000.slice/user@1000.service/app.slice/run-p15343-i8989.scope",
                false,
            ),
            mk_proc(
                15561,
                15389,
                "surfaceflinger",
                "/system/bin/surfaceflinger",
                1.0,
                90_000,
                Some(65_000),
                "/lxc.payload.waydroid",
                true,
            ),
        ];

        let groups = build_process_groups(&procs, ProcessGroupSort::Memory, 999_999, |p| {
            let cmd = p.cmdline.to_ascii_lowercase();
            if cmd.contains("/opt/google/chrome/") {
                Some(ProcessAppIdentity {
                    app_key: "google-chrome".into(),
                    display_name: "Google Chrome".into(),
                    icon: Some("google-chrome".into()),
                    is_desktop_app: true,
                })
            } else if cmd.contains("/opt/qq/") {
                Some(ProcessAppIdentity {
                    app_key: "qq".into(),
                    display_name: "QQ".into(),
                    icon: Some("qq".into()),
                    is_desktop_app: true,
                })
            } else if cmd.contains("steam") && !cmd.contains("hoi4") {
                Some(ProcessAppIdentity {
                    app_key: "steam".into(),
                    display_name: "Steam".into(),
                    icon: Some("steam".into()),
                    is_desktop_app: true,
                })
            } else if cmd.contains("waydroid") || p.cgroup_path.contains("waydroid") {
                Some(ProcessAppIdentity {
                    app_key: "waydroid".into(),
                    display_name: "Waydroid".into(),
                    icon: Some("waydroid".into()),
                    is_desktop_app: true,
                })
            } else {
                None
            }
        });

        assert_eq!(groups.len(), 5, "expected Game, Chrome, Steam, QQ, Waydroid");

        // Top by memory: Steam game `hoi4` kept separate from Steam launcher.
        assert_eq!(groups[0].display_name, "hoi4");
        assert_eq!(groups[0].members.len(), 1);
        assert_eq!(groups[0].total_mem_kib, 1_900_000);

        let chrome = groups
            .iter()
            .find(|g| g.display_name == "Google Chrome")
            .expect("Chrome group");
        assert_eq!(chrome.members.len(), 4, "chrome + gpu + cat + crashpad merged");
        assert_eq!(chrome.total_mem_kib, 503_000, "exact sum(PSS), not inflated RSS");
        assert_eq!(chrome.total_rss_kib, 914_000);
        assert!(chrome.uses_pss && chrome.all_pss_exact);
        assert!(chrome.uses_drm_gpu);
        // Verify internal tree depth: 15855 at depth 0, 15876 & 15860 at depth 1
        let gpu_node = chrome
            .members
            .iter()
            .find(|m| m.process.pid == 15876)
            .unwrap();
        assert_eq!(gpu_node.depth, 1);
        assert_eq!(gpu_node.role, Some(SubprocessRole::GpuProcess));

        let qq = groups.iter().find(|g| g.display_name == "QQ").expect("QQ group");
        assert_eq!(qq.members.len(), 2, "cross-scope QQ processes merged");
        assert_eq!(qq.total_mem_kib, 240_000);

        let steam = groups
            .iter()
            .find(|g| g.display_name == "Steam")
            .expect("Steam group");
        assert_eq!(steam.members.len(), 3, "bash + steam + steamwebhelper merged");
        assert_eq!(steam.total_mem_kib, 381_000);

        let waydroid = groups
            .iter()
            .find(|g| g.display_name == "Waydroid")
            .expect("Waydroid group");
        assert_eq!(waydroid.members.len(), 2, "host python3 + lxc.payload merged");
        assert_eq!(waydroid.total_mem_kib, 87_000);
    }

    #[test]
    fn cyclic_ppid_graphs_never_loop_or_drop_members_and_protected_group_ops_fail_closed() {
        let cyclic = vec![
            mk_proc(200, 201, "worker", "worker a", 1.0, 10_000, Some(5_000), "/app.slice/app-worker-200.scope", false),
            mk_proc(201, 200, "worker", "worker b", 2.0, 12_000, Some(6_000), "/app.slice/app-worker-200.scope", false),
        ];
        let groups = build_process_groups(&cyclic, ProcessGroupSort::Cpu, 999_999, |_| None);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members.len(), 2);

        // Batch operations strictly reject protected/self PIDs.
        let self_pid = std::process::id() as i32;
        assert!(terminate_user_process_group(&[0, 1, self_pid], false).is_err());
        assert!(suspend_or_resume_process_group(&[1, self_pid], true).is_err());
        assert!(apply_cpu_affinity_to_group(&[1, self_pid], &[0]).is_err());
        assert!(apply_cpu_affinity_to_group(&[999_999], &[]).is_err());
    }
}
