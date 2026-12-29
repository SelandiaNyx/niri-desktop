//! Domain 1 Sub-tab 4 — User Account, Login Shell (`chsh`) & Greeter Wallpaper Card
//! (`"appearance-user-account"`).
//!
//! - **Owns**: Thin `build_user_account_card` facade coordinating:
//!   - `layout` — card header, identity/groups inset, login shell dropdown, greeter sync controls.
//!   - `apply` — `glib::WeakRef`-backed `UserAccountInfo` UI projection.
//!   - `wiring` — current-user snapshots, refresh, authorization and verified undo.
//!   - `controls` — read-only dropdown projection and confirmation dialog.
//!   - `sanitize` — pure, whitespace-first bounded Bidi/control sanitization and `tr()` formatters.
//!     Delegates greeter image resolution and sync button wiring to `super::greeter_wallpaper`.
//! - **Does NOT own**: OS identity / hostname / dual timezones (`timezone_card.rs`,
//!   `timezone_controls/`).
//! - **Fault-isolation & safety boundaries**: Every login shell action requires confirmation
//!   and checks `runtime.read_only_mode`. Greeter updates cannot reset that review.
//!   all widget-capturing closures hold `glib::WeakRef` handles to avoid reference cycles and
//!   post-destroy updates; untrusted account/shell/error strings are sanitized before display.

use niridesk_ipc::UiLocale;

use super::greeter_wallpaper::wire_greeter_wallpaper_sync;
use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};

mod apply;
mod controls;
mod layout;
mod sanitize;
#[cfg(test)]
mod tests;
mod wiring;

/// Build Card `"appearance-user-account"` for user account info, login shell `chsh`, and
/// `greetd` login screen wallpaper sync.
pub(in crate::domains::appearance) fn build_user_account_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let widgets = layout::build_card_layout(runtime.read_only_mode, loc);
    let greeter = apply::greeter(runtime.read_only_mode, loc, &widgets);
    wiring::connect(runtime, coord, &widgets, loc, &greeter);

    wire_greeter_wallpaper_sync(
        runtime,
        initial,
        coord,
        &widgets.sync_wp_btn,
        &widgets.pick_wp_btn,
        &widgets.status_lbl,
        &greeter,
        loc,
    );

    widgets.card
}
