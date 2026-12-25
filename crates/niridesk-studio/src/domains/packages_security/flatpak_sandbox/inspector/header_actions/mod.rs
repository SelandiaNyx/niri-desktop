//! Selected-app summary header and `Launch` / `Reset Overrides` / `Uninstall` actions
//! for the Flatpak sandbox inspector (`"pkg-flatpak-sandbox"`).
//!
//! ## Submodules
//! - `card`: `HeaderWidgets`, summary card assembly, badge resolution, and sensitivity rules.
//! - `action_helpers`: shared `WeakRef` toolbar button helpers, render-slot trigger,
//!   `Update All` eligibility check, and `(app_id, scope)` identity guard.
//! - `launch_and_reset`: `Launch` and `Reset Overrides` button wiring and copy formatters.
//! - `uninstall`: `Uninstall` confirmation, re-probe/index sync, recovery paths, and formatters.
//! - `tests`: pure unit tests covering copy formatting, badge mapping, and state predicates.
//!
//! - **Fault-isolation & lifecycle invariants**: Downgrades button references in async
//!   completion callbacks via `glib::WeakRef`, restores `Update All` sensitivity across all
//!   completion paths (`Ok`, `PermissionDenied`, `Err`), checks `(app_id, scope)` identity for
//!   stale selections, and clears `selected_app` / `selected_perms` on uninstall so `render_all`
//!   cleanly auto-selects the next app and triggers permission reload.

mod action_helpers;
mod card;
mod launch_and_reset;
mod uninstall;

#[cfg(test)]
mod tests;

pub(super) use card::build_app_header_card;
