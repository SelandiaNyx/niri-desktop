//! Arch Linux `.pacnew`/`.pacsave` Scanner & Safe Resolver plus Linux Kernel Modules Inspector
//! and Isolated Drop-In Governance (`arch_maintenance`).
//!
//! - **Submodule layout**:
//!   - `pac_files.rs` — Bounded `/etc` `.pacnew`/`.pacsave` scanner, containment validator, and Polkit resolvers.
//!   - `kernel_modules.rs` — `/proc/modules` parser & isolated `modules-load.d`/`modprobe.d` drop-ins.
//!   - `config_backups.rs` — Containment-checked inspector/deleter for local `.bak` archives.
//!   - `tests.rs` — Temp-dir unit tests for scanning, containment, blocklist & Polkit argv builders.
//! - **Explicitly does NOT touch**: Never follows directory symlinks or writes/reads outside
//!   `/etc` (for `/etc` maintenance) or outside `$XDG_STATE_HOME/niridesk/config-backups/`
//!   (for backup pruning); rejects `..` traversal and symlink escapes; never overwrites critical
//!   authentication/credential files (`shadow`, `gshadow`, `passwd`, `group`, `sudoers`,
//!   `polkit-1`, `crypttab`) via automated `.pacnew` apply; never modifies unrelated drop-ins.
//! - **Fault-isolation & safety boundaries**: All filesystem probes degrade cleanly on missing
//!   files or `PermissionDenied`; unit tests operate purely against temporary fixture directories
//!   and never touch host `/etc` or invoke `pkexec`.

mod config_backups;
mod kernel_modules;
mod pac_files;

pub use config_backups::{
    StoredConfigBackupItem, delete_stored_config_backup, delete_stored_config_backup_in,
    list_all_config_backups, list_all_config_backups_in, read_stored_config_backup,
    read_stored_config_backup_in,
};
pub use kernel_modules::{
    CRITICAL_PROTECTED_MODULES, KernelModuleState, KernelModulesSnapshot, LoadedKernelModule,
    MODPROBE_BLACKLIST_STUDIO_PATH, MODULES_LOAD_STUDIO_PATH, PROC_MODULES_PATH,
    apply_modprobe_blacklist_via_polkit, apply_modules_load_via_polkit,
    build_modprobe_blacklist_polkit_args, build_modules_load_polkit_args,
    is_critical_protected_module, parse_modprobe_blacklist_conf, parse_modules_load_conf,
    parse_proc_modules, probe_kernel_modules, probe_kernel_modules_in,
    render_modprobe_blacklist_conf, render_modules_load_conf, validate_blacklist_module_name,
    validate_kernel_module_name,
};
pub use pac_files::{
    ETC_ROOT_PATH, PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES, PacFileEntry, PacFileKind,
    PacScanReport, apply_pacnew_via_polkit, build_apply_pacnew_polkit_args,
    build_remove_pac_polkit_args, prepare_pac_remove_in, prepare_pacnew_apply_in,
    remove_pac_file_via_polkit, scan_pac_files, scan_pac_files_in, scan_pac_files_in_with_limits,
    validate_etc_pac_path,
};

#[cfg(test)]
mod tests;
