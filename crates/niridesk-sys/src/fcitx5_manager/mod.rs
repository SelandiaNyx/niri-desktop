//! Universal `x86_64` Arch Linux Fcitx5 Lifecycle, Bundle Installer & Granular Configuration Engine
//! (`fcitx5_manager`).
//!
//! - **Submodule layout**:
//!   - `discovery`: Arch `[extra]` bundle presets, pacman package probe, dynamic IM engine & theme discovery.
//!   - `models`: Structured Fcitx5 configuration types (`Fcitx5CoreConfig`, `Fcitx5UiConfig`, `Fcitx5PinyinConfig`,
//!     `ElectronWaylandImeStatus`, `Fcitx5FullState`, `Fcitx5ReadyPresetOutcome`).
//!   - `ini_primitives`: Validation, boolean/font codecs, lossless INI patchers, and backed-up atomic write helper.
//!   - `config_codec`: Lossless parsers & renderers for `config`, `classicui.conf`, `pinyin.conf`, `cloudpinyin.conf`, and `profile`.
//!   - `ops`: Disk save operations, Electron/Chromium Wayland IME block management, full state probe, safe reload, and ready preset.
//! - **Explicitly does NOT touch**: Never modifies `/etc` directly, never executes `pacman -Sy`
//!   or `pacman -Rns`, never destroys unknown INI sections/keys or user-defined Electron flags
//!   outside the marked block, never removes existing keyboard fallback leaving the user locked
//!   out of ASCII input, and never mutates live `$HOME` inside unit tests.

mod batch;
mod config_codec;
mod discovery;
mod ini_primitives;
mod models;
mod ops;
mod profile;

#[cfg(test)]
mod tests;

use std::time::Duration;

/// Default Arch Linux pacman local database directory.
pub const PACMAN_LOCAL_DB_ROOT: &str = "/var/lib/pacman/local";
/// Default system-wide Fcitx5 input method definition directory.
pub const FCITX5_SYSTEM_IM_DIR: &str = "/usr/share/fcitx5/inputmethod";
/// Default system-wide Fcitx5 theme directory.
pub const FCITX5_SYSTEM_THEMES_DIR: &str = "/usr/share/fcitx5/themes";
/// Isolated start marker for NiriDesk-managed Electron/Chromium Wayland IME flags.
pub const ELECTRON_IME_BEGIN_MARKER: &str = "# BEGIN NIRIDESK WAYLAND IME";
/// Isolated end marker for NiriDesk-managed Electron/Chromium Wayland IME flags.
pub const ELECTRON_IME_END_MARKER: &str = "# END NIRIDESK WAYLAND IME";

pub(super) const MAX_CONFIG_FILE_BYTES: usize = 256 * 1024;
pub(super) const FCITX5_REMOTE_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const PROC_ROOT_PATH: &str = "/proc";

pub(super) const ELECTRON_FLAGS_FILENAMES: &[&str] = &[
    "electron-flags.conf",
    "chromium-flags.conf",
    "chrome-flags.conf",
];

pub(super) const ELECTRON_WAYLAND_IME_FLAGS: &[&str] =
    &["--enable-wayland-ime", "--wayland-text-input-version=3"];

pub(super) const FCITX5_TRACKED_PACKAGES: &[&str] = &[
    "fcitx5",
    "fcitx5-gtk",
    "fcitx5-qt",
    "fcitx5-configtool",
    "fcitx5-chinese-addons",
    "fcitx5-pinyin-zhwiki",
    "fcitx5-rime",
    "rime-luna-pinyin",
    "fcitx5-mozc",
    "fcitx5-hangul",
];

pub use batch::notify_fcitx5_theme_updated;
pub use batch::{
    Fcitx5Activity, Fcitx5Edit, Fcitx5File, Fcitx5History, Fcitx5Operation, Fcitx5Problem,
    Fcitx5ProfileAction, Fcitx5Reload, Fcitx5Review, Fcitx5Snapshot,
};
pub use config_codec::{
    parse_fcitx5_core_config, parse_fcitx5_pinyin_config, parse_fcitx5_ui_config,
    render_fcitx5_core_config, render_fcitx5_pinyin_configs, render_fcitx5_ui_config,
};
pub use discovery::{
    Fcitx5AvailableIm, Fcitx5BundlePreset, Fcitx5InstalledPackages,
    probe_fcitx5_installed_packages, probe_fcitx5_installed_packages_in, scan_available_fcitx5_ims,
    scan_available_fcitx5_ims_in, scan_available_fcitx5_themes, scan_available_fcitx5_themes_in,
};
pub use models::{
    ElectronWaylandImeStatus, Fcitx5CoreConfig, Fcitx5FullState, Fcitx5HotkeyPreset,
    Fcitx5PinyinConfig, Fcitx5ReadyPresetOutcome, Fcitx5ShareInputState, Fcitx5UiConfig,
};
pub use ops::{
    apply_fcitx5_ready_preset, apply_fcitx5_ready_preset_in, patch_electron_wayland_ime_flags_text,
    probe_electron_wayland_ime_flags_in, probe_fcitx5_full_state, probe_fcitx5_full_state_in,
    reload_or_restart_fcitx5, save_fcitx5_core_config, save_fcitx5_core_config_in,
    save_fcitx5_pinyin_config, save_fcitx5_pinyin_config_in, save_fcitx5_profile_ims,
    save_fcitx5_profile_ims_in, save_fcitx5_ui_config, save_fcitx5_ui_config_in,
    set_electron_wayland_ime_flags, set_electron_wayland_ime_flags_in,
};
pub use profile::render_fcitx5_profile_ims;

/// Fcitx's vector reader requests the exact decimal strings "0", "1", …
/// until the first absent key. Parsing "00" or "+0" as the first entry
/// can direct a change to a different group than the one shown in Studio.
pub(crate) fn list_index(key: &str) -> Option<u32> {
    let number = key.parse::<u32>().ok()?;
    (number.to_string() == key).then_some(number)
}
