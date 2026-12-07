//! System FFI, IPC, D-Bus, hardware telemetry, and persistence foundation for Selandia Nyx:
//! - `niri`: Async Niri `26.04` `$NIRI_SOCKET` client, auto-reconnecting `EventStream`, and validated KDL config/keybind/snapshot manager.
//! - `hardware`: Zero-spawn Linux `/proc` + `/sys` + `statvfs` + Intel Arc B580 `xe` `DRM_IOCTL_XE_DEVICE_QUERY` & `fdinfo` engine telemetry.
//! - `audio`: PipeWire/PulseAudio (`libpulse` + zero-polling `pactl subscribe` & JSON) sink/source/per-app stream mixer & quantum controller.
//! - `brightness`: `/sys/class/backlight` + direct `libddcutil.so.5` (`VCP 0x10`) `<1ms` cached & coalesced brightness engine.
//! - `dbus_services`: Pure `zbus 6.6` async clients & agents for `NetworkManager`, `BlueZ`, `PowerProfiles`/`PerfOrchestrator`, `MPRIS`, `Logind`, and `PolkitAgent`.
//! - `apps_and_store`: Fast XDG `.desktop` scanner with SQLite frecency & bilingual fuzzy ranking, pure-Rust Omni-Ray calculator/unit/color evaluator, and safe user state migrator.
//! - `pam`: Direct safe/raw FFI bindings to Linux-PAM 1.7.3 (`libpam.so`).
//! - `db`: SQLite 3.54 WAL persistence (`clipboard_entries` with SHA-256 dedup & max-500 ring prune, `notifications`, `app_frecency`).
//! - `telemetry`: Zero-subprocess `/proc/self` RSS/FD monitoring and `zbus` 6.6 D-Bus names.

pub mod apps_and_store;
pub mod audio;
pub mod brightness;
pub mod db;
pub mod dbus_services;
pub mod hardware;
pub mod niri;
pub mod pam;
pub mod telemetry;

pub use apps_and_store::{
    AppsStoreError, ColorSwatchInfo, DesktopAppEntry, GpuLaunchMode, OmniEvalResult,
    ScoredDesktopApp, UserDesktopState, eval_omni_expression, launch_desktop_app,
    load_and_migrate_legacy_state, load_user_desktop_state, rank_desktop_apps, scan_desktop_apps,
};
pub use audio::{
    AudioController, AudioError, AudioSnapshot, PipeWireClockSettings, SinkInfo, SinkInputInfo,
    SourceInfo, pulse_library_version,
};
pub use brightness::{
    BrightnessBackend, BrightnessController, BrightnessError, ddcutil_library_version,
    detect_brightness_backend,
};
pub use db::{
    AppFrecency, ClipboardRow, MAX_CLIPBOARD_ENTRIES, NewNotification, NotificationRow, StateStore,
    StoreError, default_state_db_path, sha256_bytes, sha256_hex, sniff_image_dimensions,
    state_root_dir,
};
pub use dbus_services::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, BluetoothSnapshot, BluezClient, DbusServiceError,
    InhibitGuard, LogindManager, MprisController, MprisPlaybackStatus, MprisTrackInfo,
    NetworkManagerClient, NetworkStatus, POLKIT_AGENT_OBJECT_PATH, PerfOrchestrator,
    PerfPolicyConfig, PerfTransitionOutcome, PolkitAgentEvent, PolkitAgentRegistration,
    PolkitAuthPrompt, PolkitHelperOutcome, PowerProfilesClient, WifiAccessPoint, WifiSecurity,
    authenticate_polkit_cookie, matches_gaming_window,
};
pub use hardware::{
    CpuTelemetry, DRM_IOCTL_XE_DEVICE_QUERY, DiskTelemetry, GpuDeviceInfo, GpuEngineUtilization,
    GpuTelemetry, HardwareError, HardwareMonitor, MemoryTelemetry, SystemTelemetrySnapshot,
    ThermalSensor, discover_gpus, query_xe_vram_ioctl, sample_disk_statvfs, sample_memory,
};
pub use niri::{
    ConfigSnapshotMeta, DisplayOutputConfig, LayoutSwitchTarget, NiriAction, NiriClient, NiriError,
    NiriEvent, NiriKeyboardLayouts, NiriKeybind, NiriLayerSurface, NiriLiveState,
    NiriLogicalOutput, NiriOutput, NiriOutputAction, NiriOutputMode, NiriOverviewState,
    NiriSnapshotManager, NiriTimestamp, NiriWindow, NiriWindowLayout, NiriWorkspace,
    WorkspaceColumnPips, WorkspaceReference, atomic_write_kdl_validated, default_niri_config_path,
    parse_niri_event, parse_niri_keybinds, render_display_settings_kdl, resolve_niri_socket,
    search_keybinds, validate_niri_config,
};
pub use pam::{
    PAM_SERVICE_CANDIDATES, PamError, authenticate_current_user, authenticate_current_user_async,
    current_username, resolve_pam_service, strerror as pam_strerror, verify_user_password,
    verify_user_password_async,
};
pub use telemetry::{ProcessHealth, dbus_names, parse_well_known_bus_name};
