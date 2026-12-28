//! Modular system control facade for `niridesk-sys`, decomposed into six fault-isolated
//! submodules under `crates/niridesk-sys/src/system_ops/`:
//! - `kdl_and_prefs`: Niri input/desktop KDL configurators, `xdg-mime` default app bindings,
//!   `appearance.json` / `language.json` persistence, and `timedated` IANA timezone switching.
//! - `notification_rules`: SwayNC-compatible bounded-backtracking notification regex rule engine.
//! - `gaming_and_affinity`: Zero-spawn `/proc` task sampler, per-app GPU routing, CPU topology
//!   & affinity (`sched_setaffinity`), Waydroid LXC cgroup pinning, `scx`/`gamemode`, and MangoHud.
//! - `storage_and_packages`: `systemd` / `journalctl`, `/proc/mounts` + UDisks2 storage control,
//!   symlink-safe cache cleaner, `pacman`/AUR read-only inventory, containers, and firewall probes.
//! - `bootstrap_tier`: 3-tier official-repo bootstrap profile metadata (`lite`/`standard`/`full`).
//! - `config_manager`: Categorized user & `/etc` config catalog, LCS unified diff, syntax checks,
//!   backup/undo manager, and staged Polkit `/etc` writer.
//! - `health_audit`: 7-layer read-only system health audit and transactional Factory Defaults reset.
//! - `keyring_audit`: 6-state GNOME Keyring unlock diagnostics and idempotent `greetd`/`passwd` PAM
//!   auto-unlock remediation via Polkit.
//!
//! This `mod.rs` owns ONLY `SystemOpsError`, shared atomic/path/KDL staging primitives, and the
//! backward-compatible `pub use` / `pub(crate) use` re-export surface so external crates need
//! zero import changes. Each submodule isolates its own failures and unit tests.

pub mod bootstrap_tier;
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
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return false;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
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
    // Delegate to `fs_safe::atomic_write_bytes_strict` with `reject_symlink_target = false`
    // intentionally ONLY for dotfile-symlink-compatible user configs (e.g., Stow/chezmoi).
    // NiriDesk-owned state, snapshots, staging, and drop-ins MUST call
    // `crate::fs_safe::atomic_write_bytes_strict(target, bytes, mode, true)` directly.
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
    if prefix.is_empty() || prefix.contains('/') || prefix.contains("..") || prefix.contains('\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid stage directory prefix",
        ));
    }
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

const MAX_KDL_TREE_DIRS: usize = 128;
const MAX_KDL_TREE_FILES: usize = 256;
const MAX_KDL_TREE_SCAN_PER_DIR: usize = 512;
const MAX_KDL_COPY_FILE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) fn copy_kdl_tree(src_root: &Path, dst_root: &Path) -> std::io::Result<()> {
    let mut visited = std::collections::HashSet::new();
    let mut files_copied = 0_usize;
    copy_kdl_tree_inner(src_root, dst_root, 0, &mut visited, &mut files_copied)
}

fn copy_kdl_tree_inner(
    src_root: &Path,
    dst_root: &Path,
    depth: usize,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    files_copied: &mut usize,
) -> std::io::Result<()> {
    if depth > 16 || !src_root.is_dir() {
        if depth == 0 {
            fs::create_dir_all(dst_root)?;
        }
        return Ok(());
    }
    if visited.len() >= MAX_KDL_TREE_DIRS || *files_copied >= MAX_KDL_TREE_FILES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "KDL staging tree exceeded directory or file count limit",
        ));
    }
    if let Ok(canon) = fs::canonicalize(src_root)
        && !visited.insert(canon)
    {
        return Ok(());
    }
    fs::create_dir_all(dst_root)?;
    for entry in fs::read_dir(src_root)?.take(MAX_KDL_TREE_SCAN_PER_DIR).flatten() {
        if *files_copied >= MAX_KDL_TREE_FILES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "KDL staging tree exceeded maximum file count",
            ));
        }
        let name = entry.file_name();
        if name == "recovery-snapshots" {
            continue;
        }
        let path = entry.path();
        let dst = dst_root.join(&name);
        // Dereference symlinks safely (supports Stow / chezmoi dotfile setups) while bounding depth, cycles, and file sizes.
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            copy_kdl_tree_inner(&path, &dst, depth + 1, visited, files_copied)?;
        } else if meta.is_file() && path.extension().and_then(|e| e.to_str()) == Some("kdl") {
            let bytes = crate::fs_safe::read_bytes_bounded_strict(
                &path,
                MAX_KDL_COPY_FILE_BYTES,
                false,
            )?;
            crate::fs_safe::atomic_write_bytes_strict(&dst, &bytes, 0o600, true)?;
            *files_copied += 1;
        }
    }
    Ok(())
}

/// Resolve an installed terminal emulator and its canonical exec-wrapper prefix.
/// Honors `$TERMINAL` first, then probes all 6 Studio-supported terminals.
pub(crate) fn resolve_installed_terminal_exec_argv() -> Result<Vec<String>, SystemOpsError> {
    let map_flags = |bin: &str| -> &'static [&'static str] {
        match bin {
            "kitty" | "foot" => &["--"],
            "wezterm" => &["start", "--"],
            _ => &["-e"],
        }
    };
    if let Ok(env_term) = std::env::var("TERMINAL") {
        let bin = env_term.trim();
        if !bin.is_empty() && !bin.starts_with('-') && command_in_path(bin) {
            let base = Path::new(bin)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(bin);
            let mut argv = vec![bin.to_string()];
            argv.extend(map_flags(base).iter().map(|s| (*s).to_string()));
            return Ok(argv);
        }
    }
    for bin in ["alacritty", "kitty", "foot", "ghostty", "wezterm", "konsole"] {
        if command_in_path(bin) {
            let mut argv = vec![bin.to_string()];
            argv.extend(map_flags(bin).iter().map(|s| (*s).to_string()));
            return Ok(argv);
        }
    }
    Err(SystemOpsError::CommandFailed(
        "no supported terminal emulator installed (checked $TERMINAL, alacritty, kitty, foot, ghostty, wezterm, konsole)".into(),
    ))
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
    SPEC_ID_MODPROBE_BLACKLIST, SPEC_ID_MODULES_LOAD, SPEC_ID_ZRAM, create_config_backup_bytes,
    run_pkexec_args, validate_ini_or_conf_text, validate_jsonc_text, validate_staged_polkit_file,
    write_staged_polkit_file,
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
pub use bootstrap_tier::{
    BOOTSTRAP_PROFILE_FILENAME, BootstrapProfileRecord, BootstrapProfileTier,
    load_bootstrap_profile,
};
pub use health_audit::{
    AuditSeverity, FactoryResetOutcome, HealthAuditItem, SystemHealthAuditReport,
    restore_factory_defaults_transactional, run_seven_layer_health_audit,
};
pub use kdl_and_prefs::{
    AppearanceConfigFile, DefaultAppRole, DesktopSettingsKdl, GesturesSettingsKdl,
    InputSettingsKdl, LanguageConfigFile, OverviewSettingsKdl, is_valid_iana_timezone,
    list_available_timezones, query_default_apps, read_system_timezone, set_default_app,
    set_system_timezone,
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
pub(crate) use storage_and_packages::check_updates;
pub use storage_and_packages::{
    ArchPackageReport, RepositoryUpdateStatus, ContainerVirtReport, InstalledPackageInfo, JournalLogEntry,
    JournalLogFilter, OptionalToolInfo, RemoteSecurityReport, RemovableDriveInfo, SafeCacheTarget,
    StorageOverview, SystemdServiceInfo, SystemdUnitAction, UserCacheInspection,
    clean_specific_cache_dir,
    clean_user_cache, control_systemd_user_unit, detect_optional_tools, inspect_user_caches,
    list_systemd_services, parse_journalctl_json_lines, parse_pacman_desc_entry,
    parse_ufw_conf_enabled, probe_arch_packages, probe_containers_and_virt,
    probe_remote_and_security, probe_storage_overview, query_journalctl_logs,
    sanitize_journal_message, systemctl_is_active,
    udisks2_mount_removable, udisks2_unmount_removable, unescape_proc_mounts_field,
};
