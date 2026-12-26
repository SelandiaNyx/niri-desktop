//! Read-only `sched_ext` runtime probing, active ops parsing, and systemd unit discovery.
//!
//! # Responsibilities
//! - Parses `/sys/kernel/sched_ext/root/ops` into [`ScxSchedulerChoice`].
//! - Probes sysfs runtime state, executable `scx_*` binaries across search dirs, and
//!   `scx.service` / `scx_loader.service` unit presence and enablement without privilege.
//!
//! # Non-Responsibilities
//! - Does NOT render `/etc` config files or invoke Polkit.
//!
//! # Safety & Invariants
//! - Subprocess checks (`systemctl is-enabled`) are bounded by a 2-second timeout.
//! - Missing sysfs nodes, binaries, or `systemctl` gracefully degrade instead of failing.

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::deep_kernel::{
    SCX_ROOT_DIR, is_executable_file, read_trimmed_file, run_command_timeout,
    strip_bidi_and_control,
};
use crate::system_ops::ensure_command_available;

use super::model::{ScxRuntimeStatus, ScxSchedulerChoice};

/// Parse `/sys/kernel/sched_ext/root/ops` (e.g. `lavd_1.1.5_x86_64_unknown_linux_gnu`) into
/// the active [`ScxSchedulerChoice`].
pub fn parse_scx_active_choice(ops: &str) -> ScxSchedulerChoice {
    let lower = ops.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return ScxSchedulerChoice::DefaultEevdf;
    }
    // Upstream `scx` BPF ops names carry version/arch suffixes like `lavd_1.1.5_x86_64...`.
    if lower.starts_with("lavd") || lower.contains("scx_lavd") {
        ScxSchedulerChoice::ScxLavd
    } else if lower.starts_with("bpfland") || lower.contains("scx_bpfland") {
        ScxSchedulerChoice::ScxBpfland
    } else if lower.starts_with("rusty") || lower.contains("scx_rusty") {
        ScxSchedulerChoice::ScxRusty
    } else if lower.starts_with("flash") || lower.contains("scx_flash") {
        ScxSchedulerChoice::ScxFlash
    } else {
        ScxSchedulerChoice::DefaultEevdf
    }
}

fn scheduler_binary_exists_in(bin_dirs: &[&Path], bin_name: &str) -> bool {
    if bin_name.is_empty()
        || bin_name == "."
        || bin_name == ".."
        || bin_name.contains('/')
        || bin_name.contains('\0')
    {
        return false;
    }
    bin_dirs.iter().any(|dir| {
        !dir.as_os_str().is_empty()
            && dir.is_absolute()
            && is_executable_file(&dir.join(bin_name))
    })
}

/// Testable read-only `sched_ext` runtime probe against explicit sysfs and binary directories.
pub fn probe_scx_runtime_in(
    scx_root: &Path,
    bin_dirs: &[&Path],
    scx_service_enabled: bool,
) -> ScxRuntimeStatus {
    let kernel_supported = scx_root.exists();
    let raw_state = read_trimmed_file(&scx_root.join("state"));
    let active_ops =
        read_trimmed_file(&scx_root.join("root/ops")).map(|s| strip_bidi_and_control(&s));
    let active_choice = if raw_state.as_deref() == Some("enabled") {
        active_ops
            .as_deref()
            .map(parse_scx_active_choice)
            .unwrap_or(ScxSchedulerChoice::DefaultEevdf)
    } else {
        ScxSchedulerChoice::DefaultEevdf
    };
    let state = raw_state
        .map(|s| strip_bidi_and_control(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unavailable".to_string());

    let mut installed_schedulers = vec![ScxSchedulerChoice::DefaultEevdf];
    for choice in ScxSchedulerChoice::ALL {
        if let Some(bin) = choice.binary_name()
            && scheduler_binary_exists_in(bin_dirs, bin)
        {
            installed_schedulers.push(choice);
        }
    }

    ScxRuntimeStatus {
        kernel_supported,
        state,
        active_ops,
        active_choice,
        installed_schedulers,
        scx_service_enabled,
    }
}

pub(super) fn resolve_scx_service_unit() -> &'static str {
    let scx_exists = Path::new("/usr/lib/systemd/system/scx.service").is_file()
        || Path::new("/etc/systemd/system/scx.service").is_file();
    if scx_exists {
        return "scx.service";
    }
    let loader_exists = Path::new("/usr/lib/systemd/system/scx_loader.service").is_file()
        || Path::new("/etc/systemd/system/scx_loader.service").is_file();
    if loader_exists {
        "scx_loader.service"
    } else {
        "scx.service"
    }
}

fn check_system_unit_enabled(unit: &str) -> bool {
    if !ensure_command_available("systemctl") {
        return false;
    }
    run_command_timeout("systemctl", &["is-enabled", "--quiet", unit], Duration::from_secs(2))
        .is_ok_and(|out| out.status.success())
}

/// Probe live kernel `sched_ext` support, active scheduler, installed `scx_*` binaries, and
/// `scx.service` enablement without privilege escalation.
pub fn probe_scx_runtime() -> ScxRuntimeStatus {
    let mut owned_dirs: Vec<PathBuf> = vec![PathBuf::from("/usr/bin")];
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                continue;
            }
            if !owned_dirs.contains(&dir) {
                owned_dirs.push(dir);
            }
        }
    }
    let dir_refs: Vec<&Path> = owned_dirs.iter().map(PathBuf::as_path).collect();
    let scx_enabled = check_system_unit_enabled("scx.service")
        || check_system_unit_enabled("scx_loader.service");
    probe_scx_runtime_in(Path::new(SCX_ROOT_DIR), &dir_refs, scx_enabled)
}
