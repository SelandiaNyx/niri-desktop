//! System administration crate-root re-exports for `niridesk-sys`.
//!
//! Responsibilities:
//! - Re-exports Arch maintenance, mirror/bundle migration, AUR onboarding, curated package/netsec
//!   governance, autostart, Flatpak/container/Waydroid control, systemd unit/boot/Snapper control,
//!   system identity, input devices, Fcitx5 management, and `system_ops` APIs at the crate root
//!   via `pub use exports_system::*;`.
//!
//! Non-responsibilities & boundaries:
//! - Does not declare modules (all `pub mod` declarations live in `lib.rs`).
//! - Does not alter visibility, add wrappers, or execute runtime logic.
//! - Must stay in exact parity with the underlying module public APIs; no name collisions with
//!   `exports_core` or `exports_desktop`.

pub use crate::app_store_and_netsec::{
    CacheCleanupPlan, CuratedAppCategory, CuratedAppEntry, DesktopPackage, FirewallBackendKind,
    FirewallPortRule, FirewallRulesSnapshot, GREETD_CONFIG_PATH, GREETER_BG_TARGET_PATH,
    InstallPlan, InstallTarget, ListeningPortInfo, LoginShellError, LoginShellOverview,
    LoginShellReview, LoginShellUpdate, PROTECTED_CORE_PACKAGES, PackageError, PackageOpOutcome,
    RemovalPlan, RemovalScope, RemovalTarget, RepoSearchResult, SystemUpgradePlan, UpgradeFailure,
    UserAccountInfo, apply_firewall_port_rule_via_polkit, build_apply_firewall_port_rule_args,
    build_chsh_args_with_shells, build_delete_firewalld_port_rule_args, build_delete_ufw_rule_args,
    build_greeter_wallpaper_install_args, build_polkit_install_packages_args,
    build_polkit_snapper_pre_upgrade_args, build_polkit_system_upgrade_args,
    build_polkit_uninstall_packages_args, curated_app_store_catalog,
    delete_firewalld_port_rule_via_polkit, delete_ufw_rule_via_polkit,
    install_official_packages_via_polkit, is_protected_core_package, parse_etc_passwd_for_uid,
    parse_etc_shells, parse_firewalld_list_ports, parse_pacman_ss_output, parse_ss_tulpn_output,
    parse_ufw_status_numbered, parse_ufw_user_rules, preview_cache_cleanup,
    preview_package_install, preview_package_removal, preview_replacement_removal,
    preview_repository_install, preview_system_upgrade, probe_curated_app_store,
    probe_curated_app_store_in, probe_desktop_package, probe_firewall_rules,
    probe_installed_package_names_in, probe_listening_ports, probe_login_shell,
    probe_user_account_info, run_safe_system_upgrade_via_polkit, search_arch_packages,
    set_user_login_shell_via_polkit, sync_wallpaper_to_greeter_via_polkit,
    uninstall_packages_via_polkit, validate_arch_package_name, validate_arch_search_query,
    validate_greeter_wallpaper_source, validate_posix_username,
};
pub use crate::arch_maintenance::{
    CRITICAL_PROTECTED_MODULES, ETC_ROOT_PATH, KernelModuleState, KernelModulesSnapshot,
    LoadedKernelModule, MODPROBE_BLACKLIST_STUDIO_PATH, MODULES_LOAD_STUDIO_PATH, ModuleError,
    ModulePolicy, ModuleReview, PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES, PROC_MODULES_PATH,
    PacFileAccess, PacFileEntry, PacFileKind, PacFileReview, PacReviewError, PacScanReport,
    PacUndo, StoredConfigBackupItem, delete_stored_config_backup, delete_stored_config_backup_in,
    is_critical_protected_module, list_all_config_backups, list_all_config_backups_in,
    parse_proc_modules, probe_kernel_modules, read_stored_config_backup,
    read_stored_config_backup_in, scan_pac_files, scan_pac_files_in, scan_pac_files_in_with_limits,
    validate_blacklist_module_name, validate_etc_pac_path, validate_kernel_module_name,
};
pub use crate::arch_mirrors_bundle::{
    ArchMirrorEntry, ArchMirrorlistDocument, BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME,
    MIRROR_PAGE_SIZE, MirrorChange, MirrorIssue, MirrorProbeStatus, MirrorWorkspace,
    PACMAN_MIRRORLIST_PATH, PORTABLE_BUNDLE_ALLOWLIST, PortableBundleExportOutcome,
    PortableBundleFileMeta, PortableBundleImportOutcome, PortableBundleManifest,
    PortableBundlePreview, PortableBundlePreviewEntry, PortableBundleRoots, PortableFileCategory,
    USER_ENV_DROPIN_REL_PATH, UserEnvEntry, UserEnvPreset, curated_user_env_presets,
    default_bundle_export_path, default_user_env_dropin_path, default_xdg_config_dir,
    export_portable_bundle, export_portable_bundle_from, import_portable_bundle_transactional,
    import_portable_bundle_transactional_in, is_portable_bundle_allowlisted, load_user_env_vars,
    load_user_env_vars_at, parse_user_env_conf, preview_portable_bundle,
    preview_portable_bundle_in, probe_pacman_mirrorlist, render_user_env_conf, save_user_env_vars,
    save_user_env_vars_at, validate_env_value, validate_posix_env_key, validate_tar_entry_specs,
};
pub use crate::aur_onboarding::{
    AurEnvironmentStatus, AurHelperChoice, AurHelperPrefs, AurProbePaths, AurRpcPackageInfo,
    AurUrlPreset, CommunityBuild, DeprecatedPackagesAuditReport, FlaggedPackageAuditItem,
    FlaggedPackageContext, ForeignInventory, ForeignPackageHealthStatus, ForeignSelection,
    HelperRecipe, InstalledForeignPkg, MirrorPresetUrl, MirrorRegionPreset, MirrorRegionPresetSpec,
    PackageReplacementCandidate, audit_foreign_packages_and_replacements, aur_package_web_url,
    build_aur_package_command, classify_foreign_package, curated_aur_url_presets,
    curated_mirror_region_presets, normalize_package_stem, parse_aur_rpc_v5_results,
    parse_pacman_conf_enabled_repos, parse_pacman_qm_output, parse_paru_conf,
    parse_yay_config_json, patch_paru_conf, patch_yay_config_json, probe_aur_environment,
    probe_aur_environment_in, probe_foreign_inventory, rank_replacement_candidates,
    rank_replacement_candidates_with_context, review_aur_helper, save_paru_conf, save_paru_conf_in,
    save_yay_config_json, save_yay_config_json_in, url_encode_path_segment, validate_aur_url,
};
pub use crate::autostart::{
    ALLOWED_CONTAINER_RUNTIME_UNITS, AutostartEntry, AutostartRestriction, HostFirewallBackend,
    build_host_firewall_toggle_command, control_container_runtime_via_polkit,
    default_system_autostart_dir, default_user_autostart_dir, detect_installed_host_firewall,
    probe_podman_socket_active, scan_autostart_entries, scan_autostart_entries_for_locale,
    scan_autostart_entries_for_locale_in, scan_autostart_entries_in, set_app_autostart,
    set_app_autostart_in, toggle_host_firewall_via_polkit, undo_app_autostart,
    undo_app_autostart_in, validate_desktop_id,
};
pub use crate::fcitx5_manager::{
    ELECTRON_IME_BEGIN_MARKER, ELECTRON_IME_END_MARKER, ElectronWaylandImeStatus,
    FCITX5_SYSTEM_IM_DIR, FCITX5_SYSTEM_THEMES_DIR, Fcitx5AvailableIm, Fcitx5BundlePreset,
    Fcitx5CoreConfig, Fcitx5FullState, Fcitx5HotkeyPreset, Fcitx5InstalledPackages,
    Fcitx5PinyinConfig, Fcitx5ReadyPresetOutcome, Fcitx5ShareInputState, Fcitx5UiConfig,
    PACMAN_LOCAL_DB_ROOT, apply_fcitx5_ready_preset, apply_fcitx5_ready_preset_in,
    parse_fcitx5_core_config, parse_fcitx5_pinyin_config, parse_fcitx5_ui_config,
    patch_electron_wayland_ime_flags_text, probe_electron_wayland_ime_flags_in,
    probe_fcitx5_full_state, probe_fcitx5_full_state_in, probe_fcitx5_installed_packages,
    probe_fcitx5_installed_packages_in, reload_or_restart_fcitx5, render_fcitx5_core_config,
    render_fcitx5_pinyin_configs, render_fcitx5_profile_ims, render_fcitx5_ui_config,
    save_fcitx5_core_config, save_fcitx5_core_config_in, save_fcitx5_pinyin_config,
    save_fcitx5_pinyin_config_in, save_fcitx5_profile_ims, save_fcitx5_profile_ims_in,
    save_fcitx5_ui_config, save_fcitx5_ui_config_in, scan_available_fcitx5_ims,
    scan_available_fcitx5_ims_in, scan_available_fcitx5_themes, scan_available_fcitx5_themes_in,
    set_electron_wayland_ime_flags, set_electron_wayland_ime_flags_in,
};
pub use crate::flatpak_containers::{
    ContainerAction, ContainerRuntime, ContainerState, DetachedLaunchSpec, FlatpakAction,
    FlatpakAppInfo, FlatpakAppsReport, FlatpakError, FlatpakOutcome, FlatpakPermission,
    FlatpakPermissions, FlatpakReview, FlatpakScope, LiveContainerInfo, LiveContainersReport,
    WaydroidAppInfo, WaydroidAppsReport, WaydroidLaunch, WaydroidLaunchError, WaydroidMode,
    WaydroidSessionStatus, apply_flatpak_action, build_flatpak_launch_spec,
    build_flatpak_override_args, build_waydroid_launch_spec, control_container,
    default_waydroid_icons_dir, launch_waydroid_app, parse_docker_ps_json_lines,
    parse_flatpak_list_output, parse_flatpak_permissions, parse_podman_ps_json,
    parse_waydroid_app_list_output, parse_waydroid_status_output, probe_flatpak_apps,
    probe_flatpak_permissions, probe_live_containers, probe_waydroid_apps,
    probe_waydroid_session_status, read_container_logs, sanitize_container_logs,
    sanitize_terminal_text, update_all_flatpaks, validate_android_package_name,
    validate_container_id_or_name, validate_flatpak_app_id,
};
pub use crate::input_devices::{
    ExtendedMimeRole, Fcitx5Diagnostics, Fcitx5GroupInfo, Fcitx5InputMethodItem,
    Fcitx5ProfileSummary, InputBusType, InputDeviceCategory, InputDeviceInfo,
    build_xdg_mime_set_args, categories_match_extended_role, collect_extended_role_candidate_ids,
    default_fcitx5_profile_path, desktop_entry_supports_extended_role, open_fcitx5_config,
    parse_desktop_mime_types, parse_fcitx5_profile, parse_proc_bus_input_devices,
    probe_fcitx5_diagnostics, probe_fcitx5_diagnostics_in, probe_fcitx5_pid_in,
    probe_input_devices, probe_input_devices_from, query_extended_default_apps,
    resolve_fcitx5_configtool_binary, set_extended_default_app, validate_desktop_entry_id,
};
pub use crate::system_identity::{
    TimeSyncChange, TimeSyncField, TimeSyncIssue, TimeSyncOutcome, TimeSyncStatus, read_time_sync_status,
    HostnameChange, HostnameIssue, HostnameState, read_hostname_state,
    CUSTOM_BINDS_BEGIN_MARKER, CUSTOM_BINDS_END_MARKER, CustomKeybindEntry, SystemIdentityInfo,
    build_set_hostname_invocation, build_set_ntp_invocation, load_custom_keybinds,
    parse_custom_keybinds_from_local_kdl, parse_locale_conf, parse_os_release_pretty_name,
    parse_timedatectl_show_ntp, probe_system_identity,
    save_custom_keybinds_validated, split_command_args,
    upsert_custom_keybinds_in_local_kdl, validate_custom_keybind_chord, validate_rfc1123_hostname,
};
pub use crate::system_ops::{
    AppearanceConfigFile, ArchPackageReport, AuditSeverity, BOOTSTRAP_PROFILE_FILENAME,
    BootstrapProfileRecord, BootstrapProfileTier, ConfigBackupMeta, ConfigCatalogEntry,
    ConfigCategory, ConfigDocument, ConfigFilesManager, ConfigSyntaxKind, ContainerVirtReport,
    CpuCoreClass, CpuTopologyInfo, DefaultAppRole, DesktopSettingsKdl, FactoryResetOutcome,
    GamingSchedulerStatus, GesturesSettingsKdl, HealthAuditItem, InputSettingsKdl,
    InstalledPackageInfo, JournalLogEntry, JournalLogFilter, KeyringAuditReport, KeyringPamStatus,
    KeyringUnlockState, LanguageConfigFile, LanguageDocument, LogicalCpuInfo, MangoHudPosition,
    MangoHudPreset, MangoHudStatus, NotificationEvalInput, NotificationRule,
    NotificationRuleAction, NotificationRuleDecision, NotificationRuleEngine, OptionalToolInfo,
    OverviewSettingsKdl, PamRuleState, ProcessEntry, ProcessSampler, RawCpuTopologySample,
    RemoteSecurityReport, RemovableDriveInfo, RepositoryUpdateStatus, SafeCacheTarget,
    StorageOverview, SystemHealthAuditReport, SystemOpsError, SystemTimezone, SystemdServiceInfo,
    SystemdUnitAction, TimezoneError, UserCacheInspection, apply_cpu_affinity_to_pid,
    apply_cpu_affinity_to_pids, apply_mangohud_preset, apply_mangohud_preset_at,
    build_libc_cpu_set, classify_cpu_topology_entries, classify_keyring_state,
    clean_specific_cache_dir, clean_user_cache, control_systemd_user_unit,
    default_login_keyring_file_path, default_mangohud_config_path, detect_cpu_topology,
    detect_optional_tools, format_linux_cpulist, generate_unified_diff, inspect_user_caches,
    is_valid_iana_timezone, is_waydroid_container_desktop_id, list_available_timezones,
    list_systemd_services, load_bootstrap_profile, load_cpu_affinity_prefs,
    load_gpu_app_routing_prefs, parse_journalctl_json_lines, parse_linux_cpulist,
    parse_mangohud_config, parse_pacman_desc_entry, parse_ufw_conf_enabled, probe_arch_packages,
    probe_containers_and_virt, probe_keyring_audit, probe_mangohud_status,
    probe_mangohud_status_at, probe_remote_and_security, probe_scx_and_gamemode,
    probe_storage_overview, query_default_apps, query_journalctl_logs, read_system_timezone,
    read_waydroid_effective_cpuset, render_mangohud_config, restore_factory_defaults_transactional,
    run_seven_layer_health_audit, sanitize_journal_message, set_cpu_affinity_pref, set_default_app,
    set_gpu_app_routing_pref, systemctl_is_active, terminate_user_process, udisks2_mount_removable,
    udisks2_unmount_removable, update_waydroid_lxc_cpuset_text, validate_notification_regex,
    waydroid_cpu, waydroid_subapp_android_package,
};
pub use crate::systemd_ctrl::*;
