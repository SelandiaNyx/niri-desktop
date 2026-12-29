//! Read-only Waydroid desktop classifiers and sched_ext/GameMode probes.
//! The legacy text transformer operates on caller-provided text only. Live CPU
//! scheduling is isolated in waydroid_cpu and never writes LXC or service files.

use crate::deep_kernel::{ScxRuntimeStatus, probe_scx_runtime};
use crate::system_ops::command_in_path;

/// Return `true` if `desktop_id` is the top-level Waydroid container entry (`Waydroid.desktop`).
pub fn is_waydroid_container_desktop_id(desktop_id: &str) -> bool {
    desktop_id.trim().eq_ignore_ascii_case("waydroid.desktop")
}

/// If `desktop_id` is a Waydroid-exported Android sub-app (`waydroid.<android.pkg>.desktop`),
/// return its lowercase Android package identifier (e.g. `"com.bilibili.azurlane"`).
/// Search classification only. Never use a lowercased ID for live scheduling.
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

/// Offline text transformer. Invalid input is a byte-preserving no-op, even
/// with an existing policy. Keep unrelated lines and line endings untouched.
pub fn update_waydroid_lxc_cpuset_text(existing: &str, cpulist: &str) -> String {
    if !cpulist.is_empty() && !is_valid_linux_cpulist(cpulist) {
        return existing.to_owned();
    }
    let mut output = String::new();
    for line in existing.split_inclusive('\n') {
        let directive = line
            .trim_start()
            .strip_prefix("lxc.cgroup2.cpuset.cpus")
            .and_then(|rest| rest.trim_start().strip_prefix('='));
        if directive.is_none() {
            output.push_str(line);
        } else if let Some((_, comment)) = line.split_once('#') {
            output.push('#');
            output.push_str(comment);
        }
    }
    if !cpulist.is_empty() {
        let newline = if existing.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if !output.is_empty() && !output.ends_with('\n') {
            output.push_str(newline);
        }
        output.push_str("lxc.cgroup2.cpuset.cpus = ");
        output.push_str(cpulist);
        output.push_str(newline);
    }
    output
}

/// Compatibility diagnostic, never authority to modify a live cgroup.
pub fn read_waydroid_effective_cpuset() -> Option<String> {
    let current = super::waydroid_cpu::Target::Container.inspect().ok()?;
    Some(super::cpu_gpu_affinity::format_linux_cpulist(
        &current.selected(),
    ))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GamingSchedulerStatus {
    pub scx: ScxRuntimeStatus,
    pub gamemoderun_available: Option<bool>,
}

/// Match the launcher's wrapper lookup. Presence on PATH does not imply a
/// running GameMode daemon. Never query systemd or activate a session service.
pub async fn probe_scx_and_gamemode() -> GamingSchedulerStatus {
    tokio::task::spawn_blocking(|| GamingSchedulerStatus {
        scx: probe_scx_runtime(),
        gamemoderun_available: Some(command_in_path("gamemoderun")),
    })
    .await
    .unwrap_or_default()
}
