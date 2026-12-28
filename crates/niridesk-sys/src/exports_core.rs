//! Core crate-root re-exports for `niridesk-sys`.
//!
//! Responsibilities:
//! - Re-exports foundational hardware telemetry, kernel/deep-kernel tuning, storage/SMART,
//!   process control, audio/brightness, networking, PAM authentication, SQLite persistence,
//!   wireless battery, and self-telemetry APIs at the crate root via `pub use exports_core::*;`.
//!
//! Non-responsibilities & boundaries:
//! - Does not declare modules (all `pub mod` declarations live in `lib.rs`).
//! - Does not alter visibility, add wrappers, or execute runtime logic.
//! - Must stay in exact parity with the underlying module public APIs; no name collisions with
//!   `exports_system` or `exports_desktop`.

pub use crate::audio::{
    AudioController, AudioError, AudioSnapshot, PipeWireClockSettings, SinkInfo, SinkInputInfo,
    SourceInfo, pulse_library_version,
};
pub use crate::audio_guard::{
    AudioGuardApplyOutcome, AudioGuardStatus, PIPEWIRE_PULSE_WINE_GUARD_REL,
    UsbAudioSinkGuardInfo, WIREPLUMBER_USB_GUARD_REL, apply_audio_xrun_guard,
    compute_usb_headroom_for_rate, default_pipewire_pulse_wine_guard_path,
    default_wireplumber_usb_guard_path, parse_pw_dump_high_rate_usb_sinks,
    parse_pw_top_xrun_errors, probe_audio_xrun_guard_status,
    render_pipewire_pulse_wine_guard_conf, render_wireplumber_usb_guard_conf,
    write_audio_xrun_guard_files_in,
};
pub use crate::audio_profiles::{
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
pub use crate::brightness::{
    BrightnessBackend, BrightnessController, BrightnessError, ddcutil_cli_available,
    detect_brightness_backend,
};
pub use crate::db::{
    AiConversationRow, AiMessageRow, AppFrecency, CalendarReminderRow, ClipboardRow,
    ClipboardSummary, ColorSwatchRow, MAX_CLIPBOARD_ENTRIES, MAX_COLOR_SWATCHES,
    MAX_NOTIFICATION_ENTRIES, NewNotification, NotificationRow, StateStore, StoreError,
    default_state_db_path, sha256_bytes, sha256_hex, sniff_image_dimensions, state_root_dir,
};
pub use crate::deep_kernel::{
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
pub use crate::device_tree::{
    APP_LAUNCH_PROFILES_FILENAME, AppLaunchProfile, DiagnosticGpuSummary,
    DiagnosticReportSnapshot, PCI_IDS_PATH, PCI_SYSFS_ROOT, PcieDeviceInfo, USB_IDS_PATH,
    USB_SYSFS_ROOT, UsbDeviceNode, generate_sanitized_diagnostic_report, load_app_launch_profiles,
    probe_pcie_devices, probe_pcie_devices_in, probe_usb_tree, probe_usb_tree_in,
    render_sanitized_diagnostic_report, sanitize_diagnostic_text, set_app_launch_profile,
    validate_app_launch_profile, validate_env_var_name, validate_env_var_value,
};
pub use crate::hardware::{
    CpuTelemetry, DRM_IOCTL_XE_DEVICE_QUERY, DiskTelemetry, GpuDeviceInfo, GpuEngineUtilization,
    GpuKind, GpuTelemetry, HardwareError, HardwareMonitor, MemoryTelemetry, NetworkTelemetry,
    SystemTelemetrySnapshot, ThermalSensor, classify_gpu_kind, discover_gpus,
    format_dri_prime_pci_tag, is_discrete_gpu, parse_pci_bdf, query_xe_vram_ioctl,
    sample_disk_statvfs, sample_memory,
};
pub use crate::hardware_control::{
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
pub use crate::kernel_tunables::{
    KernelTunablesSnapshot, PACMAN_CONF_PATH, SYSCTL_STUDIO_PATH, THP_TMPFILES_PATH,
    apply_pacman_options_via_polkit, apply_thp_mode_via_polkit, apply_vm_tunables_via_polkit,
    build_pacman_polkit_args, build_sysctl_polkit_args, build_thp_polkit_args,
    parse_pacman_conf_options, parse_thp_active_token, patch_pacman_conf_options,
    probe_kernel_tunables, probe_kernel_tunables_at, render_sysctl_studio_conf,
    render_thp_tmpfiles_conf, validate_pacman_parallel_downloads, validate_thp_mode,
    validate_vm_tunables,
};
pub use crate::net_advanced::{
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
pub use crate::net_control::{
    ALLOWED_REMOTE_SERVICE_UNITS, DnsPreset, NetworkInterfaceSummary, RemoteServiceKind,
    apply_nm_connection_dns, build_nmcli_dns_modify_args, build_remote_service_polkit_args,
    control_remote_service_via_polkit, detect_matching_dns_preset, is_remote_service_installed,
    parse_nmcli_device_show, parse_resolv_conf_nameservers, primary_active_nm_connection,
    probe_network_interfaces, restart_xdg_portal_user, select_display_interfaces,
};
pub use crate::pam::{
    PAM_SERVICE_CANDIDATES, PamError, authenticate_current_user, authenticate_current_user_async,
    current_username, resolve_pam_service, strerror as pam_strerror, verify_user_password,
    verify_user_password_async,
};
pub use crate::process_ctrl::{
    ProcStatusFields, ProcessDetailInfo, PriorityError, ProcessTarget, TargetError, UserSignal, set_target_priority, inspect_process_detail,
    parse_proc_cgroup_path, parse_proc_stat_nice, parse_proc_status_fields, set_process_nice,
    suspend_or_resume_process, verify_user_controllable_pid,
};
pub use crate::process_tree::{
    CgroupGroupUnit, GroupOpSummary, MAX_PROCESS_TREE_DEPTH, ProcessAppIdentity, ProcessGroup,
    ProcessGroupSort, ProcessTreeNode, SubprocessRole, apply_cpu_affinity_to_group,
    build_process_groups, classify_subprocess_role, extract_cgroup_grouping_unit,
    signal_process_group, set_group_affinity, suspend_or_resume_process_group, terminate_user_process_group,
};
pub use crate::resource_io::{
    DiskIoRate, FdCategory, MAX_PROCESS_FD_INSPECT, NetInterfaceIoRate, NetInterfaceKind,
    OpenFdBreakdown, OpenFdEntry, PhysicalDiskMeta, ProcNetSocketEntry, ProcessFdAccess,
    ProcessIoAccess, ProcessIoCounters, ProcessResourceInspection, RawDiskStatCounters,
    RawNetDevCounters, ResourceIoSampler, ResourceIoSnapshot, SocketProtocol, SocketState,
    categorize_fd_target, classify_net_interface_in, compute_resource_io_snapshot,
    decode_proc_net_endpoint, discover_physical_whole_disks_in, inspect_process_resources,
    inspect_process_resources_in, load_proc_net_socket_table_in, parse_proc_diskstats,
    parse_proc_net_dev, parse_proc_net_sockets_into, parse_proc_pid_io,
};
pub use crate::telemetry::{ProcessHealth, dbus_names, parse_well_known_bus_name};
pub use crate::timers_smart::{
    BlockDeviceHealthInfo, BlockHealthReport, DriveMediaKind, FstabEntry, LsblkDiskMeta,
    PROTECTED_CRITICAL_SYSTEM_TIMERS, SmartCtlParsed, SmartHealthStatus, SystemdTimerInfo,
    TimerScope, build_toggle_timer_invocation, build_trigger_timer_now_invocation,
    format_duration_usec, format_unix_usec_utc, is_physical_block_device_name,
    is_protected_critical_system_timer, is_valid_timer_or_service_unit, is_valid_timer_unit,
    list_systemd_timers, parse_fstab_with_live_mounts, parse_lsblk_disks_json, parse_smartctl_json,
    parse_timers_json, parse_timers_text, probe_block_devices_health, probe_block_devices_sysfs_in,
    probe_fstab_mounts, probe_fstab_mounts_from, toggle_timer_enabled, trigger_timer_now,
};
pub use crate::wireless_battery::{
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
