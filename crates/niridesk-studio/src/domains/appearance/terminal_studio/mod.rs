//! Domain 1 Sub-Tab 5 (`"terminal"`) — Dedicated Terminal & Shell Studio
//! (`"appearance-terminal"`).
//!
//! - **What this module owns**: Thin re-export facade joining:
//!   1. `preview_and_helpers`: constants, bundle types, CSS/font/badge helpers, and the live
//!      miniature terminal preview widget (`build_terminal_preview`).
//!   2. `controls_grid`: 2-column `.nd-list` control grid (`build_terminal_controls_grid`).
//!   3. `snapshot_and_tiles`: probe snapshot applier & 5-terminal switcher tile builder.
//!   4. `card`: `build_terminal_studio_card` orchestration, live sync, Apply & Reset handlers.
//! - **Explicitly does NOT touch**: Never writes `/etc`, never executes `pkexec`, never edits
//!   `style/` or `search_jump/`, and never blocks the GTK main thread.
//! - **Fault-isolation & safety boundaries**: Display-scoped preview `CssProvider` is removed on
//!   `destroy`; dynamic device/font/path strings carry `.nd-user-content`.

mod card;
mod controls_grid;
mod preview_and_helpers;
mod snapshot_and_tiles;
#[cfg(test)]
mod tests;

pub(super) use card::build_terminal_studio_card;
