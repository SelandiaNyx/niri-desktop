//! XDG Autostart tab and installed Arch packages browser tab for
//! `packages_security::installed_autostart`.
//!
//! - **Owns**:
//!   - `mod.rs`: Thin module facade re-exporting tab population entry points.
//!   - `helpers.rs`: Pure display-text Bidi/control sanitization, filtering/sorting, tooltips,
//!     badge specs, and toast formatters (zero GTK dependency).
//!   - `autostart_tab.rs`: XDG Autostart tab rows and off-thread toggle persistence.
//!   - `pacman_tab.rs`: Installed Arch packages browser rows and safe terminal uninstall action.
//!   - `tests.rs`: Pure unit tests for sanitization, filtering, sorting, and formatting helpers.
//! - **Does NOT own**: Card shell, tab bar, or `register_card_in_subtab` (`browser_card.rs`),
//!   desktop application list (`desktop_apps_tab.rs`), or per-app popovers (`app_popover/`).
//! - **Safety & lifecycle**: Untrusted `.desktop`/package metadata and error strings pass through
//!   `helpers::sanitize_display_text` before display while raw identifiers go to backend calls;
//!   async autostart callbacks capture `glib::WeakRef` handles; mutating controls respect
//!   `rt.read_only_mode` and `is_protected_core_package`.

mod autostart_tab;
mod helpers;
pub(super) use helpers::autostart_toggle_toast;
mod pacman_tab;
#[cfg(test)]
mod tests;

pub(super) use self::autostart_tab::populate_autostart_tab;
pub(super) use self::pacman_tab::populate_arch_packages_tab;
