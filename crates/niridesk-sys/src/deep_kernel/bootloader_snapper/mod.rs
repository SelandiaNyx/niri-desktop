//! Universal `x86_64` Arch bootloader (`GRUB` / `systemd-boot`), installed kernel inventory,
//! default kernel switching, and Snapper snapshot creation via Polkit.
//!
//! # Responsibilities
//! - `probe`: bounded read-only bootloader, kernel, efivarfs, and Snapper config discovery.
//! - `grub_patch`: shell-safe `/etc/default/grub` value quoting and lossless key patching.
//! - `polkit_ops`: symlink-safe Polkit mutations for GRUB default kernel, `bootctl`, and Snapper.
//!
//! # Non-Responsibilities
//! - Does NOT manage `sched_ext` (`scx_sched.rs`), CPU cpufreq (`cpu_power.rs`), or GPU PCIe
//!   (`pcie_rebar.rs`).
//!
//! # Safety & Invariants
//! - Bounded `fs_safe` reads prevent unbounded reads on special filesystems or oversized configs.
//! - `format_grub_value` escapes `\`, `"`, `$`, and `` ` `` and strips control/Bidi chars so
//!   `grub-mkconfig` sourcing `/etc/default/grub` as root can never execute injected shell syntax.
//! - `GRUB_DEFAULT_PKEXEC_SCRIPT` refuses symlinked GRUB files and stages via `mktemp`.

mod grub_patch;
mod polkit_ops;
mod probe;

#[cfg(test)]
mod tests;

pub use grub_patch::patch_grub_default_line;
pub use polkit_ops::{
    build_snapper_create_polkit_args, create_snapper_snapshot_via_polkit,
    set_default_kernel_via_polkit,
};
pub use probe::{
    BootKernelStatus, BootProbePaths, BootloaderKind, InstalledKernelEntry,
    probe_boot_and_kernels, probe_boot_and_kernels_in,
};
