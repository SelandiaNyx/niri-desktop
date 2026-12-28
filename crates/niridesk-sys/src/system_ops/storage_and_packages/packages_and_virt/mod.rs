//! Facade for read-only Arch Linux `pacman` inventory, optional tool probes, and
//! container/virt & remote/security probes.
//!
//! - **What this module owns**: Thin re-export boundary over four cohesive submodules:
//!   - `optional_tools`: `OptionalToolInfo` and `detect_optional_tools`.
//!   - `pacman_db`: `InstalledPackageInfo`, `ArchPackageReport`, local `desc` parser, and DB scan.
//!   - `pacman_cmds`: async `probe_arch_packages` orchestrator.
//!   - `virt_and_security`: `ContainerVirtReport`, `RemoteSecurityReport`, `parse_ufw_conf_enabled`,
//!     `probe_containers_and_virt`, and `probe_remote_and_security`.
//!   - `tests`: focused unit tests using pure logic and isolated temporary directories.
//! - **Safety boundaries**: All query operations are read-only. Mutations live in repo_upgrade.

mod optional_tools;
mod pacman_cmds;
mod pacman_db;
#[cfg(test)]
mod tests;
mod updates;
mod virt_and_security;

pub(crate) use updates::check_updates;
pub use updates::RepositoryUpdateStatus;

pub use optional_tools::{OptionalToolInfo, detect_optional_tools};
pub use pacman_cmds::{
    probe_arch_packages,
};
pub use pacman_db::{ArchPackageReport, InstalledPackageInfo, parse_pacman_desc_entry};
pub use virt_and_security::{
    ContainerVirtReport, RemoteSecurityReport, parse_ufw_conf_enabled, probe_containers_and_virt,
    probe_remote_and_security,
};
