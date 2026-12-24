//! Sub-tab 2 (`"repo"`) — AUR Helper Onboarding & Behavior Configurator (`"pkg-aur-onboarding"`).
//!
//! - **Owns**:
//!   - Thin facade exporting `build_aur_onboarding_card`:
//!     - `helpers`: pure copy formatters, `TargetHelper`, HTTPS URL validation, toolchain chips.
//!     - `install_tiles`: interactive terminal onboarding tiles for `paru-bin` / `yay-bin`.
//!     - `prefs_section`: target selector, behavior switches, custom HTTPS `AurUrl`, save action.
//!     - `card`: top-level card layout, async probe trigger, and `refresh_aur_onboarding_ui` hook.
//!     - `tests`: single-language copy purity and HTTPS URL validation unit tests.
//! - **Does NOT own**: Live Arch repo search / system upgrade / mirrorlist (`repo_upgrade/`),
//!   deprecated foreign package migration (`deprecated_migration/`), or `/etc/pacman.conf`.
//! - **Safety & fault isolation**: All probes (`probe_aur_environment`) and config writes run off
//!   the GTK main thread via `coord.spawn_scoped` + `tokio::task::spawn_blocking`; custom AUR URLs
//!   strictly require `https://` via `validate_aur_url`; mutating controls respect `read_only_mode`;
//!   helper installs always confirm first and invoke `pacman -Syu --needed` (never `-Sy <pkg>`).

mod card;
mod helpers;
mod install_tiles;
mod prefs_section;
#[cfg(test)]
mod tests;

pub(super) use self::card::build_aur_onboarding_card;
