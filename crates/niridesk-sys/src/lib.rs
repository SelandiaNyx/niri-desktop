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
//! - `arch_mirrors_bundle`: Arch `/etc/pacman.d/mirrorlist` reviewed edits and opt-in HTTPS response checks, isolated `environment.d/61-niridesk-user-env.conf` session env manager, and tar-slip-proof portable `.tar.gz` migration bundle exporter/importer.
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
//!
//! Crate-root re-exports are split across private sibling facades (`exports_core`,
//! `exports_system`, `exports_desktop`) and re-exported verbatim so the public API is unchanged.

pub mod ai;
pub mod app_preferences;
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
pub(crate) mod cmd_env;
pub mod db;
pub mod dbus_services;
pub mod deep_kernel;
pub mod desktop_appearance;
mod desktop_launch;
pub mod desktop_modes;
pub mod device_tree;
pub mod fcitx5_manager;
pub mod flatpak_containers;
// Keep the established public API. Lower-level binaries share this implementation
// directly without bringing in PAM, the package manager or a Tokio runtime.
pub use niridesk_fs as fs_safe;
pub mod hardware;
pub mod hardware_control;
pub(crate) mod http_client;
pub mod input_devices;
mod json_document;
pub mod kernel_tunables;
pub mod lunar_calendar;
mod preference_document;
pub use preference_document::{
    AppearanceDocument, DayNightDocument, DayNightMode, DayNightSettings, NightLightDocument,
    PowerTimer, PowerTimersDocument, RailLayoutDocument, RailPlacement, RailPlacementDocument,
    SnapshotFrequency, SnapshotSchedule, SnapshotScheduleDocument,
};
mod managed_file;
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
pub mod text_sanitize;
pub mod theme_publication;
pub mod timers_smart;
pub mod wallpaper_engine;
pub mod window_rules;
pub mod wireless_battery;
pub mod workspaces_config;

mod exports_core;
mod exports_desktop;
mod exports_system;

pub use exports_core::*;
pub use exports_desktop::*;
pub use exports_system::*;
