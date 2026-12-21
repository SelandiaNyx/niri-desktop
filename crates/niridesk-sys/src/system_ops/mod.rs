//! Modular system control facade for `niridesk-sys`, decomposed into six fault-isolated
//! submodules under `crates/niridesk-sys/src/system_ops/`:
//! - `kdl_and_prefs`: Niri input/desktop KDL configurators, `xdg-mime` default app bindings,
//!   `appearance.json` / `language.json` persistence, and `timedated` IANA timezone switching.
//! - `notification_rules`: SwayNC-compatible bounded-backtracking notification regex rule engine.
//! - `gaming_and_affinity`: Zero-spawn `/proc` task sampler, per-app GPU routing, CPU topology
//!   & affinity (`sched_setaffinity`), Waydroid LXC cgroup pinning, `scx`/`gamemode`, and MangoHud.
//! - `storage_and_packages`: `systemd` / `journalctl`, `/proc/mounts` + UDisks2 storage control,
//!   symlink-safe cache cleaner, `pacman`/AUR read-only inventory, containers, and firewall probes.
//! - `config_manager`: Categorized user & `/etc` config catalog, LCS unified diff, syntax checks,
//!   backup/undo manager, and staged Polkit `/etc` writer.
//! - `health_audit`: 7-layer read-only system health audit and transactional Factory Defaults reset.
//! - `keyring_audit`: 6-state GNOME Keyring unlock diagnostics and idempotent `greetd`/`passwd` PAM
//!   auto-unlock remediation via Polkit.
//!
//! This `mod.rs` owns ONLY `SystemOpsError`, shared atomic/path/KDL staging primitives, and the
//! backward-compatible `pub use` / `pub(crate) use` re-export surface so external crates need
//! zero import changes. Each submodule isolates its own failures and unit tests.

pub mod config_manager;
pub mod gaming_and_affinity;
pub mod health_audit;
pub mod kdl_and_prefs;
pub mod keyring_audit;
pub mod notification_rules;
pub mod storage_and_packages;

use std::env;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

use crate::db::StoreError;
use crate::niri::NiriError;

#[derive(Debug, Error)]
pub enum SystemOpsError {
    #[error("system I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Niri configuration error: {0}")]
    Niri(#[from] NiriError),

    #[error("SQLite store error: {0}")]
    Store(#[from] StoreError),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("D-Bus error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("permission or safety guard rejected operation: {0}")]
    PermissionDenied(String),

    #[error("command failed: {0}")]
    CommandFailed(String),
}

pub(crate) fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

pub(crate) fn ensure_command_available(bin: &str) -> bool {
    command_in_path(bin)
}

pub(crate) fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(crate) fn default_true_val() -> bool {
    true
}

pub(crate) fn atomic_write_file(
    target: &Path,
    bytes: &[u8],
    mode: u32,
) -> std::io::Result<()> {
    // Delegate to `fs_safe::atomic_write_bytes_strict` for `O_NOFOLLOW`, `create_new(true)`,
    // explicit `fchmod`, file+dir `sync_all()`, and no symlink overwrite on managed files.
    crate::fs_safe::atomic_write_bytes_strict(target, bytes, mode, false)
}

pub(crate) struct TempStageDir(pub(crate) PathBuf);

impl Drop for TempStageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn create_unique_stage_dir(prefix: &str) -> std::io::Result<TempStageDir> {
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    // Stage inside a UID-private `0o700` runtime/temp directory rather than directly under shared `/tmp`.
    let base = crate::fs_safe::private_runtime_or_temp_dir("stages")?;
    let pid = std::process::id();
    let ts_ms = current_unix_ms();
    for _ in 0..32 {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = base.join(format!("{prefix}-{pid}-{ts_ms}-{seq}"));
        match fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(TempStageDir(candidate)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted unique stage dir attempts",
    ))
}

pub(crate) fn copy_kdl_tree(src_root: &Path, dst_root: &Path) -> std::io::Result<()> {
    if !src_root.is_dir() {
        fs::create_dir_all(dst_root)?;
        return Ok(());
    }
    fs::create_dir_all(dst_root)?;
    for entry in fs::read_dir(src_root)?.flatten() {
        let path = entry.path();
        let dst = dst_root.join(entry.file_name());
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            copy_kdl_tree(&path, &dst)?;
        } else if ft.is_file() && path.extension().and_then(|e| e.to_str()) == Some("kdl") {
            fs::copy(&path, &dst)?;
        }
    }
    Ok(())
}

pub(crate) fn is_safe_systemd_unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 128
        && !unit.starts_with('-')
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

pub(crate) use config_manager::{
    create_config_backup_bytes, run_pkexec_args, validate_ini_or_conf_text, validate_jsonc_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};

pub use config_manager::{
    ConfigBackupMeta, ConfigCatalogEntry, ConfigCategory, ConfigFilesManager, ConfigSyntaxKind,
    generate_unified_diff,
};
pub use gaming_and_affinity::{
    CpuCoreClass, CpuTopologyInfo, GamingSchedulerStatus, LogicalCpuInfo, MangoHudPosition,
    MangoHudPreset, MangoHudStatus, ProcessEntry, ProcessSampler, RawCpuTopologySample,
    WaydroidAffinityOutcome, apply_cpu_affinity_to_pid, apply_cpu_affinity_to_pids,
    apply_mangohud_preset, apply_mangohud_preset_at, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, build_libc_cpu_set, classify_cpu_topology_entries,
    default_mangohud_config_path, detect_cpu_topology, format_linux_cpulist,
    is_waydroid_container_desktop_id, load_cpu_affinity_prefs, load_gpu_app_routing_prefs,
    parse_linux_cpulist, parse_mangohud_config, probe_mangohud_status, probe_mangohud_status_at,
    probe_scx_and_gamemode, read_waydroid_effective_cpuset, render_mangohud_config,
    set_cpu_affinity_pref, set_gpu_app_routing_pref, terminate_user_process,
    update_waydroid_lxc_cpuset_text, waydroid_subapp_android_package,
};
pub use health_audit::{
    AuditSeverity, FactoryResetOutcome, HealthAuditItem, SystemHealthAuditReport,
    restore_factory_defaults_transactional, run_seven_layer_health_audit,
};
pub use kdl_and_prefs::{
    AppearanceConfigFile, DefaultAppRole, DesktopSettingsKdl, InputSettingsKdl,
    LanguageConfigFile, is_valid_iana_timezone, list_available_timezones, query_default_apps,
    read_system_timezone, set_default_app, set_system_timezone,
};
pub use keyring_audit::{
    GREETD_GREETER_PAM_TEMPLATE, KeyringAuditReport, KeyringPamApplyOutcome, KeyringPamStatus,
    KeyringUnlockState, PAM_GNOME_KEYRING_MODULE_PATH, classify_keyring_state,
    configure_greetd_keyring_pam_via_polkit, default_login_keyring_file_path,
    inspect_keyring_pam_status_in, pam_text_has_keyring_rule, probe_keyring_audit,
    render_greetd_pam_with_keyring, render_passwd_pam_with_keyring,
};
pub use notification_rules::{
    NotificationEvalInput, NotificationRule, NotificationRuleAction, NotificationRuleDecision,
    NotificationRuleEngine, validate_notification_regex,
};
pub use storage_and_packages::{
    ArchPackageReport, ContainerVirtReport, InstalledPackageInfo, JournalLogEntry,
    JournalLogFilter, OptionalToolInfo, RemoteSecurityReport, RemovableDriveInfo, SafeCacheTarget,
    StorageOverview, SystemdServiceInfo, SystemdUnitAction, UserCacheInspection,
    build_terminal_install_command, build_terminal_uninstall_command, clean_specific_cache_dir,
    clean_user_cache, control_systemd_user_unit, detect_optional_tools, inspect_user_caches,
    list_systemd_services, parse_journalctl_json_lines, parse_pacman_desc_entry,
    parse_ufw_conf_enabled, probe_arch_packages, probe_containers_and_virt,
    probe_remote_and_security, probe_storage_overview, query_journalctl_logs,
    sanitize_journal_message, systemctl_is_active,
    udisks2_mount_removable, udisks2_unmount_removable, unescape_proc_mounts_field,
};
