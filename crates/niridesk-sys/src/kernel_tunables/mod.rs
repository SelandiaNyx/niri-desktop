//! Universal x86_64 Arch Linux kernel & package-manager tunables with bounded read-only
//! sysfs/procfs probing, pure-Rust lossless config patchers, backup-first persistence, and
//! symlink-guarded Polkit elevation.
//!
//! - **Submodules**:
//!   - `mod.rs`: Public constants, `KernelTunablesSnapshot`, and 100%-compatible re-exports.
//!   - `probe.rs`: Bounded sysfs/procfs/pacman probes and strict THP token validation.
//!   - `render_and_patch.rs`: Validators, tmpfiles/sysctl renderers, lossless `pacman.conf` patcher.
//!   - `polkit_apply.rs`: Symlink-guarded `umask 077` Polkit scripts and async apply helpers.
//!   - `tests.rs`: All 3 original tests plus 2 new hardening tests.
//! - **Safety**: Zero `unsafe`; all Polkit targets reject symlinks and create `0600` temp backups.

mod polkit_apply;
mod probe;
mod render_and_patch;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use self::polkit_apply::{
    apply_pacman_options_via_polkit, apply_thp_mode_via_polkit, apply_vm_tunables_via_polkit,
    build_pacman_polkit_args, build_sysctl_polkit_args, build_thp_polkit_args,
};
pub use self::probe::{
    parse_pacman_conf_options, parse_thp_active_token, probe_kernel_tunables,
    probe_kernel_tunables_at,
};
pub use self::render_and_patch::{
    patch_pacman_conf_options, render_sysctl_studio_conf, render_thp_tmpfiles_conf,
    validate_pacman_parallel_downloads, validate_thp_mode, validate_vm_tunables,
};

pub const THP_TMPFILES_PATH: &str = "/etc/tmpfiles.d/99-niridesk-thp-madvise.conf";
pub const SYSCTL_STUDIO_PATH: &str = "/etc/sysctl.d/99-niridesk-studio.conf";
pub const PACMAN_CONF_PATH: &str = "/etc/pacman.conf";

pub(super) const THP_SYSFS_DIR: &str = "/sys/kernel/mm/transparent_hugepage";
pub(super) const PROC_SYS_VM_DIR: &str = "/proc/sys/vm";

/// Snapshot of live kernel memory / THP settings and `/etc/pacman.conf` options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelTunablesSnapshot {
    pub thp_enabled: String,
    pub thp_defrag: String,
    pub vm_swappiness: Option<u32>,
    pub vm_max_map_count: Option<u64>,
    pub vm_vfs_cache_pressure: Option<u32>,
    pub pacman_parallel_downloads: Option<u32>,
    pub pacman_color_enabled: bool,
}

impl Default for KernelTunablesSnapshot {
    fn default() -> Self {
        Self {
            thp_enabled: "unavailable".to_string(),
            thp_defrag: "unavailable".to_string(),
            vm_swappiness: None,
            vm_max_map_count: None,
            vm_vfs_cache_pressure: None,
            pacman_parallel_downloads: None,
            pacman_color_enabled: false,
        }
    }
}
