//! System FFI, IPC, D-Bus, hardware telemetry, persistence, and desktop backend foundation for NiriDesk:
//! - `niri`: Async Niri `26.04` `$NIRI_SOCKET` client, auto-reconnecting `EventStream`, and validated KDL config/keybind/snapshot manager.
//! - `hardware`: Linux `/proc` + `/sys` + `statvfs` + Intel Arc B580 `xe` `DRM_IOCTL_XE_DEVICE_QUERY` & `fdinfo` engine telemetry.
//! - `resource_io`: Zero-subprocess `/proc/net/dev`, `/proc/diskstats` + `/sys/block`, `/proc/<pid>/io`, bounded `/proc/<pid>/fd` categorization, and `/proc/net/{tcp,tcp6,udp,udp6}` socket inode resolver.
//! - `device_tree`: Zero-subprocess PCIe/IOMMU & USB hardware device tree (`pci.ids`/`usb.ids`), sanitized Markdown diagnostic report generator, and unified per-app launch profiles (`app_launch_profiles.json`).
//! - `audio`: PipeWire/PulseAudio (`libpulse` + event-driven `pactl subscribe` & JSON) sink/source/per-app stream mixer & quantum controller.
//! - `brightness`: `/sys/class/backlight` + on-demand `ddcutil` CLI (`VCP 0x10`) cached & coalesced brightness engine (zero `libddcutil.so.*` SONAME coupling).
//! - `dbus_services`: Pure `zbus 6.6` async clients & agents for `NetworkManager`, `BlueZ`, `PowerProfiles`/`PerfOrchestrator`, `MPRIS`, `Logind`, and `PolkitAgent`.
//! - `sni_tray`: Native `StatusNotifierWatcher` (`org.kde.*` & `org.freedesktop.*`), `StatusNotifierHost`, `SniItemClient` (`ARGB32` -> `RGBA8`/`BGRA8`), and recursive `com.canonical.dbusmenu` engine.
//! - `wallpaper_engine`: Lossless `wallpaper.json` state, Steam Workshop `431960` (`Wallpaper Engine`) + local scanner, pure-native `niridesk-stage`/`niridesk-wallpaperd` controller, fullscreen/gaming `SIGSTOP`/`SIGCONT` auto-pauser, PipeWire smart muter, and playlist scheduler.
//! - `wireless_battery`: Universal multi-source wireless device battery engine (UPower D-Bus, Linux `power_supply` sysfs, BlueZ `Battery1`, read-only Razer `hidraw`, unreported 2.4GHz USB receiver detection, and Polkit remediation helpers).
//! - `ai`: Native async AI assistant (`ai-workspace.json` migrator, SQLite WAL multi-turn session store, SSRF guard, and `curl` SSE/NDJSON token streamer with cancellation handle).
//! - `capture`: Pure-native `niridesk-capture` screenshot, annotation & hardware screen recorder controller, offline Tesseract OCR (`chi_sim+eng` / `eng`), and 24-item color swatch ring buffer.
//! - `system_ops`: Input/Desktop KDL configurator, `xdg-mime`, SwayNC-compatible `NotificationRuleEngine`, `/proc` task & GPU routing inspector, systemd/journalctl/UDisks2/pacman/container/security probes, categorized config editor with unified diff & undo, 7-Layer Health Audit, and transactional Factory Defaults.
//! - `arch_maintenance`: Bounded Arch `.pacnew`/`.pacsave` scanner & Polkit transactional resolver, zero-subprocess `/proc/modules` inspector, isolated `modules-load.d` / `modprobe.d` blacklist governance, and local `config-backups` archive reader.
//! - `arch_mirrors_bundle`: Arch `/etc/pacman.d/mirrorlist` parser & bounded `curl` RTT benchmarker, isolated `environment.d/61-niridesk-user-env.conf` session env manager, and tar-slip-proof portable `.tar.gz` migration bundle exporter/importer.
//! - `aur_onboarding`: AUR helper & toolchain probe, interactive `paru-bin`/`yay-bin` installer builder, universal regional Arch mirror presets, lossless `paru.conf`/`yay/config.json` patchers, and AUR RPC v5 deprecated/orphaned/out-of-date package audit & replacement engine.
//! - `input_devices`: Zero-subprocess `/proc/bus/input/devices` hardware inspector, `Fcitx5` live diagnostics & safe restart, and extended XDG MIME default app roles.
//! - `fcitx5_manager`: Official Arch Fcitx5 bundle installer, dynamic IM engine/theme discovery, lossless `profile`/`config`/`classicui.conf`/`pinyin.conf`/`cloudpinyin.conf` & Electron Wayland IME flag governance, reload-or-restart, and one-click ready setup.
//! - `terminal_config`: Universal multi-terminal (`Alacritty`, `Foot`, `Kitty`, `Ghostty`, `WezTerm`, `Konsole`, `GNOME Terminal`) discovery, isolated override drop-ins, shell/`starship` probing, and atomic `components.json` default-terminal switching.
//! - `desktop_appearance`: Fontconfig UI/monospace/Nerd Font enumeration, XDG icon & cursor theme discovery, lossless GTK3/GTK4 `settings.ini` management, `gsettings` portal sync, and validated `conf/input.kdl` cursor control.
//! - `apps_and_store`: Fast XDG `.desktop` scanner with SQLite frecency & fuzzy ranking, Omni-Ray calculator/unit/color evaluator, and user state loader.
//! - `pam`: Direct FFI bindings to Linux-PAM 1.7.3 (`libpam.so`).
//! - `os_convergence`: Wave E All-in-One OS control backends (Snapper file diff/restore, `systemd-coredump`, pure-`libc` multi-user/groups + `fprintd` PAM + system locale/vconsole, `fwupd` D-Bus + TB/USB trust, mic/cam privacy shield, pure-Rust IPP 2.0 CUPS client, and ACPI/USB wakeup sources).
//! - `passkey`: Pure-Rust WebAuthn / FIDO2 CTAP 2.1 platform passkey vault (`Argon2id` + `ChaCha20-Poly1305` + `ring` P-256/Ed25519) & OpenSSH `ssh-ed25519`/`sk-ssh-ed25519` agent bridge (strictly zero browser/app cookie or login-cache access).
//! - `db`: SQLite 3.54 WAL persistence (`clipboard_entries`, `notifications`, `app_frecency`, `ai_conversations`, `ai_messages`, `color_swatches`, `notification_rules`).
//! - `telemetry`: `/proc/self` RSS/FD monitoring and `zbus` 6.6 D-Bus names.

pub mod ai;
pub mod app_store_and_netsec;
pub mod apps_and_store;
pub mod arch_maintenance;
pub mod arch_mirrors_bundle;
pub mod audio;
pub mod audio_guard;
pub mod audio_profiles;
pub mod aur_onboarding;
pub mod autostart;
pub mod brightness;
pub mod capture;
pub mod db;
pub mod dbus_services;
pub mod deep_kernel;
pub mod desktop_appearance;
pub mod desktop_modes;
pub mod device_tree;
pub mod fcitx5_manager;
pub mod flatpak_containers;
pub mod fs_safe;
pub mod hardware;
pub mod hardware_control;
pub(crate) mod http_client;
pub mod input_devices;
pub mod kernel_tunables;
pub mod lunar_calendar;
pub mod net_advanced;
pub mod net_control;
pub mod niri;
pub mod os_convergence;
pub mod pam;
pub mod passkey;
pub mod polkit;
pub mod process_ctrl;
pub mod process_tree;
pub mod resource_io;
pub mod sni_tray;
pub mod system_identity;
pub mod system_ops;
pub mod systemd_ctrl;
pub mod telemetry;
pub mod terminal_config;
pub mod timers_smart;
pub mod wallpaper_engine;
pub mod window_rules;
pub mod wireless_battery;
pub mod workspaces_config;

pub use ai::{
    AiCancelHandle, AiChatMessage, AiConnectionSettings, AiError, AiProfile, AiProviderPreset,
    AiSessionManager, AiStreamEvent, AiWorkspaceConfig, LegacyAiConversation, ParsedStreamChunk,
    built_in_ai_profiles, load_and_migrate_ai_workspace, parse_sse_or_ndjson_line,
    redact_ai_secrets, stream_chat_completion, validate_and_classify_endpoint,
};
pub use app_store_and_netsec::{
    CuratedAppCategory, CuratedAppEntry, FirewallBackendKind, FirewallPortRule,
    FirewallRulesSnapshot, GREETD_CONFIG_PATH, GREETER_BG_TARGET_PATH, ListeningPortInfo,
    PROTECTED_CORE_PACKAGES, PackageOpOutcome, RepoSearchResult, UserAccountInfo,
    apply_firewall_port_rule_via_polkit, build_apply_firewall_port_rule_args,
    build_chsh_args_with_shells, build_delete_firewalld_port_rule_args, build_delete_ufw_rule_args,
    build_greeter_wallpaper_install_args, build_polkit_install_packages_args,
    build_polkit_snapper_pre_upgrade_args, build_polkit_system_upgrade_args,
    build_polkit_uninstall_packages_args, curated_app_store_catalog,
    delete_firewalld_port_rule_via_polkit, delete_ufw_rule_via_polkit,
    install_official_packages_via_polkit, is_protected_core_package, parse_etc_passwd_for_uid,
    parse_etc_shells, parse_firewalld_list_ports, parse_pacman_ss_output, parse_ss_tulpn_output,
    parse_ufw_status_numbered, parse_ufw_user_rules, probe_curated_app_store,
    probe_curated_app_store_in, probe_firewall_rules, probe_installed_package_names_in,
    probe_listening_ports, probe_user_account_info, run_safe_system_upgrade_via_polkit,
    search_arch_packages, set_user_login_shell_via_polkit, sync_wallpaper_to_greeter_via_polkit,
    uninstall_packages_via_polkit, validate_arch_package_name, validate_arch_search_query,
    validate_greeter_wallpaper_source, validate_posix_username,
};
pub use apps_and_store::{
    AppsStoreError, ColorSwatchInfo, DesktopAppEntry, GpuLaunchMode, OmniEvalResult,
    ScoredDesktopApp, UserDesktopState, eval_omni_expression, launch_desktop_app,
    launch_desktop_app_with_affinity, launch_desktop_app_with_profile,
    load_and_migrate_legacy_state, load_user_desktop_state, rank_desktop_apps, scan_desktop_apps,
};
pub use arch_maintenance::{
    CRITICAL_PROTECTED_MODULES, ETC_ROOT_PATH, KernelModuleState, KernelModulesSnapshot,
    LoadedKernelModule, MODPROBE_BLACKLIST_STUDIO_PATH, MODULES_LOAD_STUDIO_PATH,
    PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES, PROC_MODULES_PATH, PacFileEntry, PacFileKind,
    PacScanReport, StoredConfigBackupItem, apply_modprobe_blacklist_via_polkit,
    apply_modules_load_via_polkit, apply_pacnew_via_polkit, build_apply_pacnew_polkit_args,
    build_modprobe_blacklist_polkit_args, build_modules_load_polkit_args,
    build_remove_pac_polkit_args, delete_stored_config_backup, delete_stored_config_backup_in,
    is_critical_protected_module, list_all_config_backups, list_all_config_backups_in,
    parse_modprobe_blacklist_conf, parse_modules_load_conf, parse_proc_modules,
    prepare_pac_remove_in, prepare_pacnew_apply_in, probe_kernel_modules, probe_kernel_modules_in,
    read_stored_config_backup, read_stored_config_backup_in, remove_pac_file_via_polkit,
    render_modprobe_blacklist_conf, render_modules_load_conf, scan_pac_files, scan_pac_files_in,
    scan_pac_files_in_with_limits, validate_blacklist_module_name, validate_etc_pac_path,
    validate_kernel_module_name,
};
pub use arch_mirrors_bundle::{
    ArchMirrorEntry, ArchMirrorlistDocument, BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME,
    MirrorProbeOutcome, MirrorProbeStatus, PACMAN_MIRRORLIST_PATH, PORTABLE_BUNDLE_ALLOWLIST,
    PortableBundleExportOutcome, PortableBundleFileMeta, PortableBundleImportOutcome,
    PortableBundleManifest, PortableBundlePreview, PortableBundlePreviewEntry, PortableBundleRoots,
    PortableFileCategory, USER_ENV_DROPIN_REL_PATH, UserEnvEntry, UserEnvPreset,
    benchmark_mirrors, build_mirror_probe_urls, build_mirrorlist_polkit_args,
    curated_user_env_presets, default_bundle_export_path, default_user_env_dropin_path,
    default_xdg_config_dir, export_portable_bundle, export_portable_bundle_from,
    import_portable_bundle_transactional, import_portable_bundle_transactional_in,
    is_portable_bundle_allowlisted, load_user_env_vars, load_user_env_vars_at, parse_mirrorlist,
    parse_user_env_conf, prepare_mirrorlist_save_in, preview_portable_bundle,
    preview_portable_bundle_in, probe_mirror_latency, probe_pacman_mirrorlist,
    probe_pacman_mirrorlist_at, render_mirrorlist, render_user_env_conf, save_mirrorlist_via_polkit,
    save_user_env_vars, save_user_env_vars_at, sort_mirrors_fastest_first, validate_env_value,
    validate_mirror_url, validate_posix_env_key, validate_tar_entry_specs,
};
pub use audio::{
    AudioController, AudioError, AudioSnapshot, PipeWireClockSettings, SinkInfo, SinkInputInfo,
    SourceInfo, pulse_library_version,
};
pub use audio_guard::{
    AudioGuardApplyOutcome, AudioGuardStatus, PIPEWIRE_PULSE_WINE_GUARD_REL,
    UsbAudioSinkGuardInfo, WIREPLUMBER_USB_GUARD_REL, apply_audio_xrun_guard,
    compute_usb_headroom_for_rate, default_pipewire_pulse_wine_guard_path,
    default_wireplumber_usb_guard_path, parse_pw_dump_high_rate_usb_sinks,
    parse_pw_top_xrun_errors, probe_audio_xrun_guard_status,
    render_pipewire_pulse_wine_guard_conf, render_wireplumber_usb_guard_conf,
    write_audio_xrun_guard_files_in,
};
pub use audio_profiles::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, BluetoothCodecKind,
    EasyEffectsStatus, EchoCancelApplyOutcome, EchoCancelOptions, EchoCancelStatus,
    PIPEWIRE_ECHO_CANCEL_REL, NIRIDESK_ECHO_CANCEL_SINK_NAME, NIRIDESK_ECHO_CANCEL_SOURCE_NAME,
    apply_echo_cancel_guard, build_set_card_profile_args, default_echo_cancel_conf_path,
    detect_easyeffects_status, detect_easyeffects_status_in, detect_pipewire_echo_cancel_modules,
    detect_pipewire_echo_cancel_modules_in, parse_echo_cancel_conf, parse_pactl_cards_json,
    probe_audio_cards, probe_audio_cards_status, probe_echo_cancel_status,
    probe_echo_cancel_status_in, render_echo_cancel_conf, set_card_profile, validate_card_name,
    validate_profile_name, write_echo_cancel_conf_in,
};
pub use aur_onboarding::{
    AurEnvironmentStatus, AurHelperChoice, AurHelperPrefs, AurProbePaths, AurRpcPackageInfo,
    AurUrlPreset, DeprecatedPackagesAuditReport, FlaggedPackageAuditItem,
    ForeignPackageHealthStatus, InstalledForeignPkg, MirrorPresetUrl, MirrorRegionPreset,
    MirrorRegionPresetSpec, PackageReplacementCandidate, audit_foreign_packages_and_replacements,
    aur_package_web_url, build_aur_helper_install_command, build_terminal_migrate_package_command,
    classify_foreign_package, curated_aur_url_presets, curated_mirror_region_presets,
    merge_mirror_preset_into_doc, normalize_package_stem, parse_aur_rpc_v5_results,
    parse_pacman_conf_enabled_repos, parse_pacman_qm_output, parse_paru_conf,
    parse_yay_config_json, patch_paru_conf, patch_yay_config_json, probe_aur_environment,
    probe_aur_environment_in, rank_replacement_candidates, save_paru_conf, save_paru_conf_in,
    save_yay_config_json, save_yay_config_json_in, url_encode_path_segment, validate_aur_url,
};
pub use autostart::{
    ALLOWED_CONTAINER_RUNTIME_UNITS, AutostartEntry, HostFirewallBackend,
    build_host_firewall_toggle_command, build_terminal_cache_clean_command,
    build_terminal_orphan_cleanup_command, control_container_runtime_via_polkit,
    default_system_autostart_dir, default_user_autostart_dir, detect_installed_host_firewall,
    probe_podman_socket_active, scan_autostart_entries, scan_autostart_entries_for_locale,
    scan_autostart_entries_for_locale_in, scan_autostart_entries_in, set_app_autostart,
    set_app_autostart_in, toggle_host_firewall_via_polkit, validate_desktop_id,
};
pub use brightness::{
    BrightnessBackend, BrightnessController, BrightnessError, ddcutil_cli_available,
    detect_brightness_backend,
};
pub use capture::{
    CaptureError, OcrOutcome, PickedColorSwatch, RecordCodec, RecordFps, RecordTarget,
    RegionScreenshotOutcome, ScreenRecorderConfig, ScreenRecorderController, ScreenRecorderStatus,
    ScreenRecordingResult, ScreenshotTarget, NiriDeskCaptureDimensions, NiriDeskCaptureGeometry,
    NiriDeskCaptureJson, build_native_recorder_args, build_niridesk_capture_edit_args,
    build_niridesk_capture_ocr_args, build_niridesk_capture_region_args, capture_region_ocr,
    capture_region_screenshot, default_color_swatches_json_path, default_recordings_dir,
    default_screenshots_dir, is_niridesk_capture_available, list_installed_tesseract_langs,
    list_picked_color_swatches, load_swatches_json, open_image_in_satty, open_in_satty,
    parse_niridesk_capture_json, parse_tesseract_list_langs, pick_screen_color_and_store,
    record_picked_color_swatch, resolve_ocr_language_spec, resolve_niridesk_capture_binary,
    run_png_bytes_ocr, run_screen_ocr, trigger_niri_screenshot,
};
pub use db::{
    AiConversationRow, AiMessageRow, AppFrecency, CalendarReminderRow, ClipboardRow,
    ClipboardSummary, ColorSwatchRow, MAX_CLIPBOARD_ENTRIES, MAX_COLOR_SWATCHES,
    MAX_NOTIFICATION_ENTRIES, NewNotification, NotificationRow, StateStore, StoreError,
    default_state_db_path, sha256_bytes, sha256_hex, sniff_image_dimensions, state_root_dir,
};
pub use dbus_services::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, BluetoothSnapshot, BluezClient, DbusServiceError,
    InhibitGuard, LogindManager, MprisController, MprisPlaybackStatus, MprisTrackInfo,
    NetworkManagerClient, NetworkStatus, POLKIT_AGENT_OBJECT_PATH, PerfOrchestrator,
    PerfPolicyConfig, PerfTransitionOutcome, PolkitAgentEvent, PolkitAgentRegistration,
    PolkitAuthPrompt, PolkitHelperOutcome, PowerProfilesClient, WifiAccessPoint, WifiSecurity,
    authenticate_polkit_cookie, is_excluded_mpris_bus_name, matches_gaming_window,
};
pub use deep_kernel::{
    BootKernelStatus, BootProbePaths, BootloaderKind, CpuSiliconStatus, GpuHardwareDepthInfo,
    InstalledKernelEntry, ScxRuntimeStatus, ScxSchedulerChoice, build_cpu_epp_polkit_args,
    build_cpu_epp_polkit_args_for_status, build_cpu_governor_polkit_args,
    build_cpu_turbo_polkit_args_for, build_scx_switch_polkit_args,
    build_snapper_create_polkit_args, create_snapper_snapshot_via_polkit, parse_pci_resource_rebar,
    parse_scx_active_choice, patch_grub_default_line, probe_boot_and_kernels,
    probe_boot_and_kernels_in, probe_cpu_silicon, probe_cpu_silicon_in, probe_gpu_hardware_depth,
    probe_gpu_hardware_depth_from, probe_scx_runtime, probe_scx_runtime_in, render_etc_default_scx,
    scan_vaapi_drivers_in, scan_vulkan_icds_in, set_cpu_epp_via_polkit,
    set_cpu_governor_via_polkit, set_cpu_turbo_via_polkit, set_default_kernel_via_polkit,
    switch_scx_scheduler_via_polkit, validate_cpu_policy_token, wait_for_scx_transition_in,
};
pub use desktop_appearance::{
    CursorThemeInfo, DesktopAppearanceApplyOutcome, DesktopAppearanceSnapshot, FontCatalogSnapshot,
    GtkAppearanceSettings, IconThemeInfo, apply_cursor_theme_and_size, apply_icon_theme,
    apply_mono_font, apply_ui_font, default_gtk_settings_paths, default_icon_search_dirs,
    discover_icon_and_cursor_themes, format_gtk_font_name, parse_fc_list_fonts,
    parse_gtk_settings_ini, patch_gtk_settings_ini, patch_input_kdl_cursor,
    probe_desktop_appearance_snapshot, probe_font_catalog, read_gtk_settings_ini_at,
    scan_icon_and_cursor_themes_in, split_gtk_font_name, validate_cursor_size,
    validate_font_family_name, validate_font_size_pt, validate_theme_id, visible_icon_themes,
    write_gtk_settings_ini_at,
};
pub use device_tree::{
    APP_LAUNCH_PROFILES_FILENAME, AppLaunchProfile, DiagnosticGpuSummary,
    DiagnosticReportSnapshot, PCI_IDS_PATH, PCI_SYSFS_ROOT, PcieDeviceInfo, USB_IDS_PATH,
    USB_SYSFS_ROOT, UsbDeviceNode, generate_sanitized_diagnostic_report, load_app_launch_profiles,
    probe_pcie_devices, probe_pcie_devices_in, probe_usb_tree, probe_usb_tree_in,
    render_sanitized_diagnostic_report, sanitize_diagnostic_text, set_app_launch_profile,
    validate_app_launch_profile, validate_env_var_name, validate_env_var_value,
};
pub use fcitx5_manager::{
    ELECTRON_IME_BEGIN_MARKER, ELECTRON_IME_END_MARKER, ElectronWaylandImeStatus,
    FCITX5_SYSTEM_IM_DIR, FCITX5_SYSTEM_THEMES_DIR, Fcitx5AvailableIm, Fcitx5BundlePreset,
    Fcitx5CoreConfig, Fcitx5FullState, Fcitx5HotkeyPreset, Fcitx5InstalledPackages,
    Fcitx5PinyinConfig, Fcitx5ReadyPresetOutcome, Fcitx5ShareInputState, Fcitx5UiConfig,
    PACMAN_LOCAL_DB_ROOT, apply_fcitx5_ready_preset, apply_fcitx5_ready_preset_in,
    install_fcitx5_bundle_via_polkit, parse_fcitx5_core_config, parse_fcitx5_pinyin_config,
    parse_fcitx5_ui_config, patch_electron_wayland_ime_flags_text,
    probe_electron_wayland_ime_flags_in, probe_fcitx5_full_state, probe_fcitx5_full_state_in,
    probe_fcitx5_installed_packages, probe_fcitx5_installed_packages_in,
    reload_or_restart_fcitx5, render_fcitx5_core_config, render_fcitx5_pinyin_configs,
    render_fcitx5_profile_ims, render_fcitx5_ui_config, save_fcitx5_core_config,
    save_fcitx5_core_config_in, save_fcitx5_pinyin_config, save_fcitx5_pinyin_config_in,
    save_fcitx5_profile_ims, save_fcitx5_profile_ims_in, save_fcitx5_ui_config,
    save_fcitx5_ui_config_in, scan_available_fcitx5_ims, scan_available_fcitx5_ims_in,
    scan_available_fcitx5_themes, scan_available_fcitx5_themes_in, set_electron_wayland_ime_flags,
    set_electron_wayland_ime_flags_in,
};
pub use flatpak_containers::{
    ContainerAction, ContainerRuntime, ContainerState, DetachedLaunchSpec, FlatpakAppInfo,
    FlatpakAppsReport, FlatpakPermission, FlatpakPermissions, FlatpakScope, LiveContainerInfo,
    LiveContainersReport, WaydroidAppInfo, WaydroidAppsReport, WaydroidSessionStatus,
    build_flatpak_launch_spec, build_flatpak_override_args, build_waydroid_launch_spec,
    control_container, default_waydroid_icons_dir, launch_flatpak_app, launch_waydroid_app,
    parse_docker_ps_json_lines, parse_flatpak_list_output, parse_flatpak_permissions,
    parse_podman_ps_json, parse_waydroid_app_list_output, parse_waydroid_status_output,
    probe_flatpak_apps, probe_flatpak_permissions, probe_live_containers, probe_waydroid_apps,
    probe_waydroid_session_status, read_container_logs, reset_flatpak_overrides,
    sanitize_container_logs, sanitize_terminal_text, set_flatpak_permission,
    uninstall_flatpak_app, update_all_flatpaks, validate_android_package_name,
    validate_container_id_or_name, validate_flatpak_app_id,
};
pub use hardware::{
    CpuTelemetry, DRM_IOCTL_XE_DEVICE_QUERY, DiskTelemetry, GpuDeviceInfo, GpuEngineUtilization,
    GpuKind, GpuTelemetry, HardwareError, HardwareMonitor, MemoryTelemetry, NetworkTelemetry,
    SystemTelemetrySnapshot, ThermalSensor, classify_gpu_kind, discover_gpus,
    format_dri_prime_pci_tag, is_discrete_gpu, parse_pci_bdf, query_xe_vram_ioctl,
    sample_disk_statvfs, sample_memory,
};
pub use hardware_control::{
    ALLOWED_MAINTENANCE_UNITS, BATTERY_THRESHOLD_TMPFILES_PATH, HwmonSensorReading,
    LOGIND_POWER_DROPIN_PATH, PowerHardwareStatus, PowerKeyAction, PowerProbePaths,
    SensorCategory, USB_NO_AUTOSUSPEND_RULES_PATH, UsbPeripheralInfo, ZRAM_GENERATOR_CONF_PATH,
    ZRAM_GENERATOR_DROPIN_PATH, apply_logind_power_policy_via_polkit, apply_zram_config_via_polkit,
    build_battery_threshold_polkit_args, build_logind_power_polkit_args,
    build_maintenance_unit_polkit_args, build_usb_autosuspend_polkit_args, build_zram_polkit_args,
    classify_hwmon_chip, install_rgb_udev_rule, parse_usb_no_autosuspend_rules,
    probe_all_hwmon_sensors,
    probe_all_hwmon_sensors_in, probe_power_hardware_status, probe_power_hardware_status_in,
    probe_usb_peripherals, probe_usb_peripherals_in, render_battery_threshold_tmpfiles_conf,
    render_logind_power_dropin, render_usb_no_autosuspend_rules, render_zram_generator_conf,
    set_battery_charge_threshold_via_polkit, set_usb_no_autosuspend_via_polkit,
    toggle_system_maintenance_unit_via_polkit, validate_battery_name, validate_usb_hex_id,
};
pub use input_devices::{
    ExtendedMimeRole, Fcitx5Diagnostics, Fcitx5GroupInfo, Fcitx5InputMethodItem,
    Fcitx5ProfileSummary, InputBusType, InputDeviceCategory, InputDeviceInfo,
    build_xdg_mime_set_args, categories_match_extended_role, collect_extended_role_candidate_ids,
    default_fcitx5_profile_path, desktop_entry_supports_extended_role, open_fcitx5_config,
    parse_desktop_mime_types, parse_fcitx5_profile, parse_proc_bus_input_devices,
    probe_fcitx5_diagnostics, probe_fcitx5_diagnostics_in, probe_fcitx5_pid_in,
    probe_input_devices, probe_input_devices_from, query_extended_default_apps,
    resolve_fcitx5_configtool_binary, restart_fcitx5, set_extended_default_app,
    validate_desktop_entry_id,
};
pub use lunar_calendar::{LunarDate, gregorian_to_lunar, solar_term_for_date};
pub use os_convergence::oobe::{
    EXISTING_USER_MARKERS, OOBE_SCHEMA_VERSION, OOBE_STATE_FILENAME, OobeEligibility, OobeState,
    detect_oobe_eligibility, detect_oobe_eligibility_in, load_oobe_state, mark_oobe_completed,
    mark_oobe_completed_in, mark_oobe_skipped, mark_oobe_skipped_in, oobe_state_path,
    save_oobe_state, should_auto_present_oobe,
};
pub use os_convergence::rail_layout::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, EvaluatedRailCapsule, FormattedRailClock,
    MAX_CAPSULE_INTERVAL_SECS, MAX_CAPSULE_PROBE_BYTES, MAX_DECLARATIVE_CAPSULES,
    MIN_CAPSULE_INTERVAL_SECS, RailClockFormat, RailControlSlot, RailLayoutConfig,
    default_rail_layout_path, evaluate_declarative_capsule, evaluate_declarative_capsule_in,
    evaluate_enabled_capsules, format_rail_clock, is_valid_capsule_id, is_valid_systemd_unit,
    is_valid_thermal_zone_query, restore_rail_layout_baseline,
};
pub use kernel_tunables::{
    KernelTunablesSnapshot, PACMAN_CONF_PATH, SYSCTL_STUDIO_PATH, THP_TMPFILES_PATH,
    apply_pacman_options_via_polkit, apply_thp_mode_via_polkit, apply_vm_tunables_via_polkit,
    build_pacman_polkit_args, build_sysctl_polkit_args, build_thp_polkit_args,
    parse_pacman_conf_options, parse_thp_active_token, patch_pacman_conf_options,
    probe_kernel_tunables, probe_kernel_tunables_at, render_sysctl_studio_conf,
    render_thp_tmpfiles_conf, validate_pacman_parallel_downloads, validate_thp_mode,
    validate_vm_tunables,
};
pub use net_advanced::{
    CustomHostEntry, ETC_HOSTS_PATH, HOSTS_BEGIN_MARKER, HOSTS_END_MARKER, HostsEntriesSnapshot,
    NmSavedConnection, PROXY_DROPIN_REL_PATH, SystemProxyConfig, WireGuardInterfaceInfo,
    WireGuardPeerInfo, apply_etc_hosts_entries_via_polkit, apply_system_proxy_config,
    apply_system_proxy_config_at, build_hosts_polkit_args, build_nmcli_autoconnect_args,
    build_nmcli_connection_toggle_args, build_nmcli_delete_args, count_external_hosts_entries,
    default_proxy_dropin_path, delete_nm_saved_connection, merge_wireguard_probes,
    parse_hostnames_input, parse_nmcli_connections, parse_proxy_environment_d_conf,
    parse_niridesk_hosts_block, parse_wg_show_dump, patch_etc_hosts_block,
    probe_etc_hosts_entries, probe_etc_hosts_entries_at, probe_nm_saved_connections,
    probe_system_proxy_config, probe_system_proxy_config_at, probe_wireguard_interfaces,
    probe_wireguard_sysfs_in, render_proxy_environment_d_conf, set_nm_connection_active,
    set_nm_connection_autoconnect, validate_custom_host_entry, validate_hosts_hostname,
    validate_hosts_ip, validate_nm_profile_name, validate_nm_uuid, validate_no_proxy_list,
    validate_proxy_url, validate_system_proxy_config,
};
pub use net_control::{
    ALLOWED_REMOTE_SERVICE_UNITS, DnsPreset, NetworkInterfaceSummary, RemoteServiceKind,
    apply_nm_connection_dns, build_nmcli_dns_modify_args, build_remote_service_polkit_args,
    control_remote_service_via_polkit, detect_matching_dns_preset, is_remote_service_installed,
    parse_nmcli_device_show, parse_resolv_conf_nameservers, primary_active_nm_connection,
    probe_network_interfaces, restart_xdg_portal_user, select_display_interfaces,
};
pub use niri::{
    ConfigSnapshotMeta, DisplayOutputConfig, EdidFallbackReason, LayoutSwitchTarget, NiriAction,
    NiriCast, NiriCastKind, NiriCastTarget, NiriClient, NiriError, NiriEvent, NiriKeyboardLayouts,
    NiriKeybind, NiriLayerSurface, NiriLiveState, NiriLogicalOutput, NiriOutput, NiriOutputAction,
    NiriOutputMode, NiriOverviewState, NiriSnapshotManager, NiriTimestamp, NiriWindow,
    NiriWindowLayout, NiriWorkspace, OutputIdentityMode, OutputSelectorResolution,
    WorkspaceColumnPips, WorkspaceReference, atomic_write_kdl_validated, default_niri_config_path,
    is_placeholder_edid_serial, parse_niri_event, parse_niri_keybinds,
    render_display_settings_kdl, resolve_niri_socket, search_keybinds, validate_niri_config,
};
pub use pam::{
    PAM_SERVICE_CANDIDATES, PamError, authenticate_current_user, authenticate_current_user_async,
    current_username, resolve_pam_service, strerror as pam_strerror, verify_user_password,
    verify_user_password_async,
};
pub use process_ctrl::{
    ProcStatusFields, ProcessDetailInfo, build_pkexec_renice_args, inspect_process_detail,
    parse_proc_cgroup_path, parse_proc_stat_nice, parse_proc_status_fields, set_process_nice,
    suspend_or_resume_process, verify_user_controllable_pid,
};
pub use process_tree::{
    CgroupGroupUnit, GroupOpSummary, MAX_PROCESS_TREE_DEPTH, ProcessAppIdentity, ProcessGroup,
    ProcessGroupSort, ProcessTreeNode, SubprocessRole, apply_cpu_affinity_to_group,
    build_process_groups, classify_subprocess_role, extract_cgroup_grouping_unit,
    suspend_or_resume_process_group, terminate_user_process_group,
};
pub use resource_io::{
    DiskIoRate, FdCategory, MAX_PROCESS_FD_INSPECT, NetInterfaceIoRate, NetInterfaceKind,
    OpenFdBreakdown, OpenFdEntry, PhysicalDiskMeta, ProcNetSocketEntry, ProcessFdAccess,
    ProcessIoAccess, ProcessIoCounters, ProcessResourceInspection, RawDiskStatCounters,
    RawNetDevCounters, ResourceIoSampler, ResourceIoSnapshot, SocketProtocol, SocketState,
    categorize_fd_target, classify_net_interface_in, compute_resource_io_snapshot,
    decode_proc_net_endpoint, discover_physical_whole_disks_in, inspect_process_resources,
    inspect_process_resources_in, load_proc_net_socket_table_in, parse_proc_diskstats,
    parse_proc_net_dev, parse_proc_net_sockets_into, parse_proc_pid_io,
};
pub use sni_tray::{
    DBUSMENU_INTERFACE, DBUSMENU_LAYOUT_PROPERTIES, DbusMenuClient,
    SNI_DEFAULT_ITEM_OBJECT_PATH, SNI_ITEM_FDO_INTERFACE, SNI_ITEM_KDE_INTERFACE,
    SNI_WATCHER_FDO_BUS_NAME, SNI_WATCHER_KDE_BUS_NAME, SNI_WATCHER_OBJECT_PATH, SniError,
    SniIconPixmap, SniItemCategory, SniItemClient, SniItemSnapshot, SniItemStatus,
    SniScrollOrientation, SniServiceAddress, SniToolTip, SniWatcherEvent,
    StatusNotifierWatcherHandle, TrayMenuNode, TrayMenuToggleType,
    argb32_be_to_cairo_bgra8_premultiplied, argb32_be_to_rgba8_straight,
    parse_dbusmenu_layout_owned, parse_dbusmenu_layout_variant, parse_dbusmenu_structure,
    parse_sni_service_registration, select_best_sni_pixmap, split_registered_sni_id,
    strip_dbusmenu_mnemonic,
};
pub use system_identity::{
    CUSTOM_BINDS_BEGIN_MARKER, CUSTOM_BINDS_END_MARKER, CustomKeybindEntry, SystemIdentityInfo,
    build_set_hostname_invocation, build_set_ntp_invocation, load_custom_keybinds,
    parse_custom_keybinds_from_local_kdl, parse_locale_conf, parse_os_release_pretty_name,
    parse_timedatectl_show_ntp, probe_system_identity, save_custom_keybinds_validated,
    set_ntp_sync, set_system_hostname, split_command_args, upsert_custom_keybinds_in_local_kdl,
    validate_custom_keybind_chord, validate_rfc1123_hostname,
};
pub use system_ops::{
    AppearanceConfigFile, ArchPackageReport, AuditSeverity, BOOTSTRAP_PROFILE_FILENAME,
    BootstrapProfileRecord, BootstrapProfileTier, ConfigBackupMeta, ConfigCatalogEntry,
    ConfigCategory, ConfigFilesManager, ConfigSyntaxKind, ContainerVirtReport, CpuCoreClass,
    CpuTopologyInfo, DefaultAppRole, DesktopSettingsKdl, FactoryResetOutcome,
    GamingSchedulerStatus, GREETD_GREETER_PAM_TEMPLATE, GesturesSettingsKdl, HealthAuditItem,
    InputSettingsKdl,
    InstalledPackageInfo, JournalLogEntry, JournalLogFilter, KeyringAuditReport,
    KeyringPamApplyOutcome, KeyringPamStatus, KeyringUnlockState, LanguageConfigFile,
    LogicalCpuInfo, MangoHudPosition, MangoHudPreset, MangoHudStatus, NotificationEvalInput,
    NotificationRule, NotificationRuleAction, NotificationRuleDecision, NotificationRuleEngine,
    OptionalToolInfo, OverviewSettingsKdl, PAM_GNOME_KEYRING_MODULE_PATH, ProcessEntry, ProcessSampler,
    RawCpuTopologySample, RemoteSecurityReport, RemovableDriveInfo, SafeCacheTarget,
    StorageOverview, SystemHealthAuditReport, SystemOpsError, SystemdServiceInfo,
    SystemdUnitAction, UserCacheInspection, WaydroidAffinityOutcome, apply_cpu_affinity_to_pid,
    apply_cpu_affinity_to_pids, apply_mangohud_preset, apply_mangohud_preset_at,
    apply_privileged_pids_cpu_affinity, apply_waydroid_container_cpu_affinity, build_libc_cpu_set,
    build_terminal_install_command, build_terminal_uninstall_command,
    classify_cpu_topology_entries, classify_keyring_state, clean_specific_cache_dir,
    clean_user_cache, configure_greetd_keyring_pam_via_polkit, control_systemd_user_unit,
    default_login_keyring_file_path, default_mangohud_config_path, detect_cpu_topology,
    detect_optional_tools, format_linux_cpulist, generate_unified_diff,
    inspect_keyring_pam_status_in, inspect_user_caches, is_valid_iana_timezone,
    is_waydroid_container_desktop_id, list_available_timezones, list_systemd_services,
    load_bootstrap_profile, load_cpu_affinity_prefs, load_gpu_app_routing_prefs, pam_text_has_keyring_rule,
    parse_journalctl_json_lines, parse_linux_cpulist, parse_mangohud_config,
    parse_pacman_desc_entry, parse_ufw_conf_enabled, probe_arch_packages,
    probe_containers_and_virt, probe_keyring_audit, probe_mangohud_status,
    probe_mangohud_status_at, probe_remote_and_security, probe_scx_and_gamemode,
    probe_storage_overview, query_default_apps, query_journalctl_logs, read_system_timezone,
    read_waydroid_effective_cpuset, render_greetd_pam_with_keyring, render_mangohud_config,
    render_passwd_pam_with_keyring, restore_factory_defaults_transactional,
    run_seven_layer_health_audit, sanitize_journal_message, set_cpu_affinity_pref, set_default_app,
    set_gpu_app_routing_pref, set_system_timezone, systemctl_is_active, terminate_user_process,
    udisks2_mount_removable, udisks2_unmount_removable, update_waydroid_lxc_cpuset_text,
    validate_notification_regex, waydroid_subapp_android_package,
};
pub use systemd_ctrl::*;
pub use telemetry::{ProcessHealth, dbus_names, parse_well_known_bus_name};
pub use terminal_config::{
    ALACRITTY_OVERRIDES_IMPORT_STR, ALACRITTY_OVERRIDES_REL, ALACRITTY_THEME_IMPORT_STR,
    FOOT_OVERRIDES_REL, GHOSTTY_OVERRIDES_REL, InstalledTerminalInfo, KITTY_OVERRIDES_REL,
    TerminalApplyOutcome, TerminalCursorBlink, TerminalCursorShape, TerminalDecorations,
    TerminalKind, TerminalStudioPrefs, TerminalStudioState, apply_terminal_studio_prefs,
    apply_terminal_studio_prefs_in, launch_test_terminal, load_terminal_studio_prefs,
    load_terminal_studio_prefs_in, patch_alacritty_toml_imports, patch_foot_ini_include,
    patch_ghostty_config_include, patch_kitty_conf_include, probe_terminal_studio_state,
    probe_terminal_studio_state_in, render_alacritty_overrides_toml, render_foot_overrides_ini,
    render_ghostty_overrides_conf, render_kitty_overrides_conf, reset_terminal_overrides,
    reset_terminal_overrides_in, set_default_terminal_emulator, set_default_terminal_emulator_in,
};
pub use timers_smart::{
    BlockDeviceHealthInfo, BlockHealthReport, DriveMediaKind, FstabEntry, LsblkDiskMeta,
    PROTECTED_CRITICAL_SYSTEM_TIMERS, SmartCtlParsed, SmartHealthStatus, SystemdTimerInfo,
    TimerScope, build_toggle_timer_invocation, build_trigger_timer_now_invocation,
    format_duration_usec, format_unix_usec_utc, is_physical_block_device_name,
    is_protected_critical_system_timer, is_valid_timer_or_service_unit, is_valid_timer_unit,
    list_systemd_timers, parse_fstab_with_live_mounts, parse_lsblk_disks_json, parse_smartctl_json,
    parse_timers_json, parse_timers_text, probe_block_devices_health, probe_block_devices_sysfs_in,
    probe_fstab_mounts, probe_fstab_mounts_from, toggle_timer_enabled, trigger_timer_now,
};
pub use wallpaper_engine::{
    AspectCategory, MAX_STAGE_TRAY_ICON_PX, PlaylistInterval, PlaylistOrder, PlaylistTrigger,
    STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID, ScenePropertyDef, ScenePropertyKind,
    ScenePropertyOption, StageClient, StageDisplayPrefs, StageEvent, StageRailAction, StageRailApp,
    StageRailState, StageRailTrayItem, StageRailWorkspace, StageRequest, StageResponse, StageRole,
    StageSubscriber, StageWallpaperFitMode, WallpaperAudioConfig, WallpaperBackendController,
    WallpaperBackendsInstalled, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperError,
    WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperLibraryFilter,
    WallpaperLibrarySnapshot, WallpaperOutputOverride, WallpaperPauseState,
    WallpaperPlaylistConfig, WallpaperPlaylistEntry, WallpaperRatingFilter, WallpaperRenderAction,
    WallpaperResolution, WallpaperSelectionEntry, WallpaperSource, WallpaperStateFile,
    WallpaperToolchain, WallpaperdClient, WallpaperdEvent, WallpaperdFitMode, WallpaperdLayer,
    WallpaperdLoadRequest, WallpaperdSetFitModeRequest, WallpaperdSubscriber,
    compute_output_occlusion, compute_wallpaper_draw_rect, decode_rgba_base64,
    deduplicate_local_wallpapers_dir, default_local_wallpapers_dir, default_stage_socket_path,
    describe_standalone_media_file, discover_steam_libraries, encode_rgba_base64,
    filter_wallpaper_items, find_local_wallpaper_duplicates, import_file_to_local_wallpapers_dir,
    is_stage_supported_image, is_wallpaper_sink_input, parse_scene_properties,
    parse_vdf_library_paths, parse_workshop_project_dir, resolve_effective_fit_mode,
    resolve_suite_binary, scan_wallpaper_library, scan_wallpaper_roots_isolated,
    should_auto_mute_wallpaper,
};
pub use window_rules::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER,
    CUSTOM_WINDOW_RULES_FILE_HEADER, CUSTOM_WINDOW_RULES_REL_PATH, CustomWindowRule,
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, TestNotificationDeliveryMethod,
    TestNotificationOutcome, build_notify_send_args, clear_notification_history_from,
    escape_kdl_string, load_custom_window_rules, load_recent_notification_history,
    load_recent_notification_history_from, parse_custom_window_rules_from_kdl,
    render_custom_window_rules_block, save_custom_window_rules_validated,
    send_test_desktop_notification, upsert_custom_window_rules_in_kdl,
    validate_custom_window_rule, validate_window_rule_regex,
};
pub use wireless_battery::{
    BLUEZ_MAIN_CONF_PATH, PERIPHERAL_UDEV_RULES_PATH, RAZER_HIDRAW_BUF_LEN, RAZER_REPORT_LEN,
    RAZER_TX_ID_CANDIDATES, RAZER_VID, RazerHidrawCandidate, UnreportedWirelessPeripheral,
    WirelessBatteryDevice, WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState,
    WirelessDeviceKind, build_bluez_experimental_polkit_args, build_peripheral_udev_polkit_args,
    build_razer_readonly_report, collect_bluez_battery_devices, deduplicate_battery_devices,
    extract_embedded_mac, has_razer_90b_feature_report, infer_bluez_device_kind,
    infer_device_kind_from_text, install_peripheral_udev_rules_via_polkit,
    map_upower_charging_state, map_upower_device_kind, normalize_device_name, normalize_mac_key,
    parse_sysfs_capacity_level, parse_sysfs_charging_status, probe_bluez_battery_devices,
    probe_bluez_experimental, probe_bluez_experimental_in, probe_peripheral_udev_rule_installed,
    probe_peripheral_udev_rule_installed_in, probe_razer_hidraw_devices,
    probe_razer_hidraw_devices_in, probe_sysfs_peripheral_batteries,
    probe_sysfs_peripheral_batteries_in, probe_upower_peripheral_batteries,
    probe_wireless_battery_snapshot, razer_raw_battery_to_percent, razer_report_crc8,
    render_bluez_main_conf_experimental, render_universal_peripheral_udev_rules,
    scan_razer_hidraw_candidates_in, scan_unreported_wireless_usb,
    scan_unreported_wireless_usb_in, set_bluez_experimental_via_polkit, sort_battery_devices,
    upower_properties_to_device,
};
pub use workspaces_config::{
    MAX_NAMED_WORKSPACES, MAX_WORKSPACE_NAME_CHARS, NAMED_WORKSPACES_BEGIN_MARKER,
    NAMED_WORKSPACES_END_MARKER, NAMED_WORKSPACES_FILE_HEADER, NAMED_WORKSPACES_REL_PATH,
    NamedWorkspaceSpec, load_named_workspaces, parse_named_workspaces_from_kdl,
    render_named_workspaces_block, save_named_workspaces_validated,
    upsert_named_workspaces_in_kdl, validate_named_workspaces, validate_workspaces_kdl_text,
};
