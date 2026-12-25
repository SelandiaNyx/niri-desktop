//! Domain 1 Sub-tab 4 — User Account, Login Shell (`chsh`) & Greeter Wallpaper Card
//! (`"appearance-user-account"`).
//!
//! - **Owns**: Thin `build_user_account_card` facade and shared `UserAccountState` coordinating:
//!   - `layout` — card header, identity/groups inset, login shell dropdown, greeter sync controls.
//!   - `apply` — `glib::WeakRef`-backed `UserAccountInfo` UI projection.
//!   - `wiring` — `glib::WeakRef`-backed async probe refresh and Polkit `chsh` confirmation flow.
//!   - `sanitize` — pure, whitespace-first bounded Bidi/control sanitization and `tr()` formatters.
//!     Delegates greeter image resolution and sync button wiring to `super::greeter_wallpaper`.
//! - **Does NOT own**: OS identity / hostname / dual timezones (`timezone_card.rs`,
//!   `timezone_controls/`).
//! - **Fault-isolation & safety boundaries**: Destructive `chsh` calls use `confirm_destructive`
//!   and skip cleanly in `runtime.read_only_mode`; missing `greetd` disables sync buttons calmly;
//!   all widget-capturing closures hold `glib::WeakRef` handles to avoid reference cycles and
//!   post-destroy updates; untrusted account/shell/error strings are sanitized before display.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::UiLocale;

use super::greeter_wallpaper::wire_greeter_wallpaper_sync;
use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};

mod apply;
mod layout;
mod sanitize;
#[cfg(test)]
mod tests;
mod wiring;

/// Shared mutable account snapshot backing login shell validation and Polkit requests.
///
/// Stores the raw username and `/etc/shells` paths for faithful `chsh` execution while all
/// rendered GTK strings pass through `sanitize`.
pub(super) struct UserAccountState {
    pub(super) account_username: RefCell<String>,
    pub(super) available_shell_paths: RefCell<Vec<String>>,
    pub(super) loc: UiLocale,
    pub(super) read_only_mode: bool,
}

impl UserAccountState {
    fn new(loc: UiLocale, read_only_mode: bool) -> Self {
        Self {
            account_username: RefCell::new(String::new()),
            available_shell_paths: RefCell::new(Vec::new()),
            loc,
            read_only_mode,
        }
    }
}

/// Build Card `"appearance-user-account"` for user account info, login shell `chsh`, and
/// `greetd` login screen wallpaper sync.
pub(in crate::domains::appearance) fn build_user_account_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let widgets = layout::build_card_layout(runtime, loc);
    let state = Rc::new(UserAccountState::new(loc, runtime.read_only_mode));

    let apply_account_info = apply::build_apply_account_info(&state, &widgets);
    wiring::spawn_initial_refresh(runtime, coord, &apply_account_info);
    wiring::wire_shell_apply_action(
        runtime,
        coord,
        &state,
        &widgets.shell_dropdown,
        &widgets.apply_shell_btn,
        &widgets.status_lbl,
        &apply_account_info,
    );

    wire_greeter_wallpaper_sync(
        runtime,
        initial,
        coord,
        &widgets.sync_wp_btn,
        &widgets.pick_wp_btn,
        &widgets.status_lbl,
        &apply_account_info,
        loc,
    );

    widgets.card
}
