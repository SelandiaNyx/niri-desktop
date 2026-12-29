//! Passive bootloader and kernel inventory, reviewed boot entry selection,
//! and the existing independent Snapper facade. Only matching boot loader,
//! volume, menu and rollback evidence allow a persistent firmware change.
//! Never execute GRUB content or install files from user staging areas.

mod polkit_ops;
mod probe;
mod selection;
#[cfg(test)]
mod tests;

pub use niridesk_config::boot::Issue as BootEvidenceIssue;
pub use polkit_ops::{build_snapper_create_polkit_args, create_snapper_snapshot_via_polkit};
pub use probe::{
    BootKernelStatus, BootProbePaths, BootloaderKind, GrubSelection, InstalledKernelEntry,
    probe_boot_and_kernels, probe_boot_and_kernels_in,
};
pub use selection::{BootChange, BootIssue, BootMenu, read_boot_menu};
