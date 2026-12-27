//! Waydroid LXC cgroup v2 `cpuset` pinning, privileged PID `taskset` pinning, and
//! `sched_ext` (`scx-scheds`) / Feral `gamemoded` read-only probing.
//!
//! - **What this file owns**: Waydroid desktop-ID classifiers, LXC config cpuset editor, Polkit
//!   container/PID pinning scripts, and [`probe_scx_and_gamemode`].
//! - **Explicitly does NOT own**: Unprivileged `sched_setaffinity` (`cpu_gpu_affinity.rs`) or
//!   MangoHud preset rendering (`mangohud.rs`).
//! - **Safety invariant**: All Polkit arguments pass validated numeric cpulists via positional `$1`.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::system_ops::storage_and_packages::systemctl_is_active;
use crate::system_ops::{SystemOpsError, command_in_path};

use super::sanitize_single_line_text;
use super::cpu_gpu_affinity::format_linux_cpulist;

/// Return `true` if `desktop_id` is the top-level Waydroid container entry (`Waydroid.desktop`).
pub fn is_waydroid_container_desktop_id(desktop_id: &str) -> bool {
    desktop_id.trim().eq_ignore_ascii_case("waydroid.desktop")
}

/// If `desktop_id` is a Waydroid-exported Android sub-app (`waydroid.<android.pkg>.desktop`),
/// return its lowercase Android package identifier (e.g. `"com.bilibili.azurlane"`).
pub fn waydroid_subapp_android_package(desktop_id: &str) -> Option<String> {
    let lower = desktop_id.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".desktop").unwrap_or(&lower);
    let rest = stem.strip_prefix("waydroid.")?;
    if rest.is_empty()
        || rest.len() > 255
        || rest.starts_with('.')
        || rest.ends_with('.')
        || rest.contains("..")
        || !rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
    {
        return None;
    }
    Some(rest.to_string())
}

/// Validate strict Linux kernel cpulist syntax (`<u32>` or `<u32>-<u32>` with `start <= end`,
/// comma-separated non-empty ASCII-digit tokens, max 256 bytes).
fn is_valid_linux_cpulist(spec: &str) -> bool {
    if spec.is_empty() || spec.len() > 256 {
        return false;
    }
    spec.split(',').all(|token| {
        if token.is_empty() {
            return false;
        }
        if let Some((a, b)) = token.split_once('-') {
            !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
                && matches!((a.parse::<u32>(), b.parse::<u32>()), (Ok(start), Ok(end)) if start <= end)
        } else {
            token.bytes().all(|c| c.is_ascii_digit()) && token.parse::<u32>().is_ok()
        }
    })
}

/// Pure helper updating `lxc.cgroup2.cpuset.cpus` inside a Waydroid LXC config string.
pub fn update_waydroid_lxc_cpuset_text(existing: &str, cpulist: &str) -> String {
    let mut lines: Vec<&str> = existing
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("lxc.cgroup2.cpuset.cpus") {
                !rest.trim_start().starts_with('=')
            } else {
                true
            }
        })
        .collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    let clean = cpulist.trim();
    if is_valid_linux_cpulist(clean) {
        out.push_str(&format!("lxc.cgroup2.cpuset.cpus = {clean}\n"));
    }
    out
}

/// Kernel-verified outcome of updating Waydroid LXC container cgroup v2 `cpuset.cpus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaydroidAffinityOutcome {
    pub effective_cpuset: Option<String>,
    pub container_procs: usize,
    pub lxc_config_updated: bool,
}

/// Read the active kernel-enforced `cpuset.cpus.effective` of the running Waydroid container (if active).
pub fn read_waydroid_effective_cpuset() -> Option<String> {
    crate::fs_safe::read_string_bounded_strict(
        Path::new("/sys/fs/cgroup/lxc.payload.waydroid/cpuset.cpus.effective"),
        16 * 1024,
        false,
    )
    .ok()
    .map(|s| sanitize_single_line_text(s.trim(), 256))
    .filter(|s| !s.is_empty())
}

fn validate_strict_cpulist(cpus: Option<&[u32]>) -> Result<String, SystemOpsError> {
    let Some(list) = cpus.filter(|v| !v.is_empty()) else {
        return Ok(String::new());
    };
    if list.iter().any(|&id| (id as usize) >= libc::CPU_SETSIZE as usize) {
        return Err(SystemOpsError::Validation(
            "CPU ID exceeds libc::CPU_SETSIZE".into(),
        ));
    }
    let formatted = format_linux_cpulist(list);
    if !is_valid_linux_cpulist(&formatted) {
        return Err(SystemOpsError::Validation(format!(
            "invalid cpulist string: {formatted}"
        )));
    }
    Ok(formatted)
}

const WAYDROID_CPUSET_PKEXEC_SCRIPT: &str = r#"
cpulist="$1"
for cg in /sys/fs/cgroup/lxc.payload.waydroid /sys/fs/cgroup/lxc.monitor.waydroid; do
    if [ -w "$cg/cpuset.cpus" ]; then
        printf '%s\n' "$cpulist" > "$cg/cpuset.cpus"
    fi
done
if [ -z "$cpulist" ]; then
    all_cpus="$(cat /sys/devices/system/cpu/online 2>/dev/null || true)"
    if [ -n "$all_cpus" ] && [ -r /sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs ] && command -v taskset >/dev/null 2>&1; then
        while IFS= read -r p; do
            [ -n "$p" ] && taskset -apc "$all_cpus" "$p" >/dev/null 2>&1 || true
        done < /sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs
    fi
fi
lxc_cfg="/var/lib/waydroid/lxc/waydroid/config"
if [ -f "$lxc_cfg" ] && [ ! -L "$lxc_cfg" ]; then
    mode=$(stat -c %a "$lxc_cfg" 2>/dev/null || printf '0644')
    tmp=$(mktemp "${lxc_cfg}.niridesk-tmp.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    grep -v -E '^[[:space:]]*lxc\.cgroup2\.cpuset\.cpus[[:space:]]*=' "$lxc_cfg" > "$tmp" || true
    if [ -n "$cpulist" ]; then
        printf 'lxc.cgroup2.cpuset.cpus = %s\n' "$cpulist" >> "$tmp"
    fi
    chmod "$mode" "$tmp"
    mv -f "$tmp" "$lxc_cfg"
fi
if command -v systemctl >/dev/null 2>&1 && systemctl list-unit-files waydroid-container.service >/dev/null 2>&1; then
    systemctl set-property waydroid-container.service "AllowedCPUs=$cpulist" 2>/dev/null || true
fi
"#;

/// Apply CPU core affinity to the ENTIRE Waydroid LXC container via Polkit (`pkexec`):
/// 1. Live-writes `/sys/fs/cgroup/lxc.{payload,monitor}.waydroid/cpuset.cpus` so every running
///    container daemon (`zygote64`, `system_server`, `surfaceflinger`, `composer`) and every
///    Android app inside Waydroid moves immediately onto the target cores (and all future
///    Android apps forked by `zygote` inherit the exact same cpuset!).
/// 2. Persists `lxc.cgroup2.cpuset.cpus = <cpulist>` in `/var/lib/waydroid/lxc/waydroid/config`
///    and updates `waydroid-container.service` `AllowedCPUs=` so the binding survives restarts/reboots.
pub fn apply_waydroid_container_cpu_affinity(
    cpus: Option<&[u32]>,
) -> Result<WaydroidAffinityOutcome, SystemOpsError> {
    if !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged Waydroid cgroup cpuset update".into(),
        ));
    }
    let cpulist = validate_strict_cpulist(cpus)?;
    let args = vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        WAYDROID_CPUSET_PKEXEC_SCRIPT.to_string(),
        "niridesk-waydroid-cpuset".to_string(),
        cpulist,
    ];
    crate::polkit::run_pkexec_strict_sync(
        &args,
        Duration::from_secs(60),
        "Waydroid cgroup cpuset update",
    )
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged Waydroid cgroup cpuset update".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;

    let effective_cpuset = read_waydroid_effective_cpuset();
    let container_procs = crate::fs_safe::read_string_bounded_strict(
        Path::new("/sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs"),
        256 * 1024,
        false,
    )
    .map(|raw| raw.lines().filter(|l| !l.trim().is_empty()).count())
    .unwrap_or(0);
    let lxc_config_updated = Path::new("/var/lib/waydroid/lxc/waydroid/config").is_file();

    Ok(WaydroidAffinityOutcome {
        effective_cpuset,
        container_procs,
        lxc_config_updated,
    })
}

const PRIVILEGED_PIDS_TASKSET_SCRIPT: &str = r#"
cpulist="$1"
shift
ok=0
for p in "$@"; do
    case "$p" in ''|*[!0-9]*) continue ;; esac
    [ "$p" -gt 1 ] || continue
    if taskset -apc "$cpulist" "$p" >/dev/null 2>&1; then
        ok=$((ok + 1))
    fi
done
printf '%d\n' "$ok"
"#;

/// Apply CPU affinity via Polkit (`pkexec` + `taskset -apc`) to running processes belonging to
/// another UID or holding elevated capabilities (e.g. an individual Android app inside Waydroid).
pub fn apply_privileged_pids_cpu_affinity(
    pids: &[i32],
    cpus: &[u32],
) -> Result<usize, SystemOpsError> {
    let mut uniq_pids: Vec<i32> = pids.iter().copied().filter(|&p| p > 1).collect();
    uniq_pids.sort_unstable();
    uniq_pids.dedup();
    uniq_pids.truncate(256);
    let clean_pids: Vec<String> = uniq_pids.into_iter().map(|p| p.to_string()).collect();
    if clean_pids.is_empty() {
        return Ok(0);
    }
    if !command_in_path("pkexec") || !command_in_path("taskset") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec or taskset is unavailable for privileged PID pinning".into(),
        ));
    }
    let cpulist = validate_strict_cpulist(Some(cpus))?;
    if cpulist.is_empty() {
        return Err(SystemOpsError::Validation("empty CPU list".into()));
    }

    let mut args = vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        PRIVILEGED_PIDS_TASKSET_SCRIPT.to_string(),
        "niridesk-pin-pids".to_string(),
        cpulist,
    ];
    args.extend(clean_pids);
    let output = crate::polkit::run_pkexec_strict_sync(
        &args,
        Duration::from_secs(60),
        "privileged PID pinning",
    )
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec or taskset is unavailable for privileged PID pinning".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;
    let count = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<usize>()
        .unwrap_or(0);
    Ok(count)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamingSchedulerStatus {
    pub scx_kernel_supported: bool,
    pub scx_state: String,
    pub scx_active_ops: Option<String>,
    pub scx_scheds_installed: bool,
    pub gamemoded_installed: bool,
    pub gamemoded_active: bool,
}

/// Probe Linux `sched_ext` (`scx-scheds`) and Feral `gamemoded` status without privilege escalation.
pub async fn probe_scx_and_gamemode() -> GamingSchedulerStatus {
    let scx_state_path = Path::new("/sys/kernel/sched_ext/state");
    let scx_kernel_supported = scx_state_path.exists();
    let scx_state = crate::fs_safe::read_string_bounded_strict(scx_state_path, 4 * 1024, false)
        .map(|s| sanitize_single_line_text(s.trim(), 128))
        .unwrap_or_else(|_| "unavailable".to_string());
    let scx_active_ops = crate::fs_safe::read_string_bounded_strict(
        Path::new("/sys/kernel/sched_ext/root/ops"),
        4 * 1024,
        false,
    )
    .ok()
    .map(|s| sanitize_single_line_text(s.trim(), 128))
    .filter(|s| !s.is_empty());
    let scx_scheds_installed =
        command_in_path("scx_lavd") || command_in_path("scx_bpfland") || command_in_path("scx_rusty");
    let gamemoded_installed = command_in_path("gamemoded");
    let gamemoded_active = if gamemoded_installed && command_in_path("systemctl") {
        systemctl_is_active("gamemoded.service", true).await
    } else {
        false
    };

    GamingSchedulerStatus {
        scx_kernel_supported,
        scx_state,
        scx_active_ops,
        scx_scheds_installed,
        gamemoded_installed,
        gamemoded_active,
    }
}
