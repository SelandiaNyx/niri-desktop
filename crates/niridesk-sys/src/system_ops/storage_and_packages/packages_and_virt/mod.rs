//! Facade for read-only Arch Linux `pacman` inventory, optional tool probes, safe terminal
//! install/uninstall argv builders, and container/virt & remote/security probes.
//!
//! - **What this module owns**: Thin re-export boundary over four cohesive submodules:
//!   - `optional_tools`: `OptionalToolInfo` and `detect_optional_tools`.
//!   - `pacman_db`: `InstalledPackageInfo`, `ArchPackageReport`, local `desc` parser, and DB scan.
//!   - `pacman_cmds`: package identifier validation, safe `-S --needed` / `-Rn --` terminal argv
//!     builders, and async `probe_arch_packages` orchestrator.
//!   - `virt_and_security`: `ContainerVirtReport`, `RemoteSecurityReport`, `parse_ufw_conf_enabled`,
//!     `probe_containers_and_virt`, and `probe_remote_and_security`.
//!   - `tests`: focused unit tests using pure logic and isolated temporary directories.
//! - **Safety boundaries**: Rejects flag-injection package names; never generates `-Sy <pkg>`
//!   partial upgrades or blind `-Rns` removals; keeps read-only probes non-destructive.

mod optional_tools;
mod pacman_cmds;
mod pacman_db;
#[cfg(test)]
mod tests;
mod virt_and_security;

pub use optional_tools::{OptionalToolInfo, detect_optional_tools};
pub use pacman_cmds::{
    build_terminal_install_command, build_terminal_uninstall_command, probe_arch_packages,
};
pub use pacman_db::{ArchPackageReport, InstalledPackageInfo, parse_pacman_desc_entry};
pub use virt_and_security::{
    ContainerVirtReport, RemoteSecurityReport, parse_ufw_conf_enabled, probe_containers_and_virt,
    probe_remote_and_security,
};
