//! XDG MIME default application routing (`xdg-mime`), JSON appearance/language user preferences,
//! and `systemd-timedated` IANA timezone inspection/switching.
//!
//! - **What this file owns**: Thin facade declaring submodules (`default_apps`, `appearance`,
//!   `language`, `timezone`) and re-exporting the full public API.
//! - **Managed paths & protocols**: `$XDG_STATE_HOME/niridesk/{appearance,language}.json`,
//!   `xdg-mime`, `/usr/share/zoneinfo` + `/etc/localtime`, and `org.freedesktop.timedate1`.
//! - **Explicitly does NOT own**: Niri KDL configurators (`input_kdl`, `desktop_kdl.rs`,
//!   `gestures_overview_kdl.rs`).
//! - **Safety invariants**: Preserves bounded `fs_safe` reads, atomic validated writes,
//!   desktop-ID/IANA timezone validation, command timeouts with `kill_on_drop(true)`, and
//!   interactive Polkit authentication via `zbus`.

mod appearance;
mod default_apps;
mod language;
mod timezone;

#[cfg(test)]
mod tests;

pub use appearance::AppearanceConfigFile;
pub use default_apps::{DefaultAppRole, query_default_apps, set_default_app};
pub use language::{LanguageConfigFile, LanguageDocument};
pub use timezone::{
    is_valid_iana_timezone, list_available_timezones, read_system_timezone, SystemTimezone, TimezoneError,
};
