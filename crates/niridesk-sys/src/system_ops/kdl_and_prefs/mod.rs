//! Niri input/desktop KDL configurators (`InputSettingsKdl`, `DesktopSettingsKdl`),
//! XDG default application routing (`xdg-mime`), JSON appearance/language user preferences,
//! and `systemd-timedated` IANA timezone inspection/switching.
//!
//! - **What this file owns**: Thin facade declaring submodules and re-exporting the full public API.
//! - **Managed paths & protocols**: Niri KDL fragments (`conf/input.kdl`,
//!   `conf/desktop-settings.kdl`), `$XDG_STATE_HOME/niridesk/{appearance,language}.json`,
//!   `xdg-mime`, `/usr/share/zoneinfo` + `/etc/localtime`, and `org.freedesktop.timedate1`.
//! - **Explicitly does NOT touch**: Monitor output geometry (`conf/display-settings.kdl`),
//!   GPU render guards (`conf/render-guard.kdl`), custom keybinds (`conf/custom-binds.kdl`),
//!   or arbitrary `/etc` configuration files.

mod desktop_kdl;
mod gestures_overview_kdl;
mod input_kdl;
mod kdl_helpers;
pub mod leaf;
mod prefs_and_tz;
pub(crate) mod reviewed;

#[cfg(test)]
mod tests;

pub use desktop_kdl::DesktopSettingsKdl;
pub use gestures_overview_kdl::{GesturesSettingsKdl, OverviewSettingsKdl};
pub use input_kdl::InputSettingsKdl;
pub use prefs_and_tz::{
    AppearanceConfigFile, DefaultAppRole, LanguageConfigFile, LanguageDocument, is_valid_iana_timezone,
    list_available_timezones, query_default_apps, read_system_timezone, set_default_app,
    SystemTimezone, TimezoneError,
};
