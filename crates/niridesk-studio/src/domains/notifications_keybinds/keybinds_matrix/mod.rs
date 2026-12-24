//! Domain 9 Sub-Tab 2 (`"keybinds"`) — Custom Keybinds Manager with Live Built-In Conflict
//! Hint & Searchable `<kbd>` Global Shortcut Matrix (`"keybinds-table"`).
//!
//! - **Submodule layout**:
//!   - `helpers.rs` — Chord normalization, built-in conflict detection, upsert/delete & badges.
//!   - `matrix_render.rs` — Searchable `<kbd>` shortcut list & category filter pill builders.
//!   - `custom_rows.rs` — Saved custom keybinds list rendering & validated delete flow.
//!   - `card.rs` — Card assembly, form wiring, async load/save, destroy cleanup & `Ctrl+K` hook.
//!   - `tests.rs` — Unit tests for conflict detection, deduplication & single-language copy.
//! - **Explicitly does NOT touch**: Core `conf/binds/*.kdl` files, notification rules, or window
//!   rules (`notif_rules.rs`, `window_rules_ui.rs`).
//! - **Fault-isolation & safety boundaries**: Custom keybind writes stage and validate the entire
//!   `config.kdl` tree via `niri validate -c` before atomic commit; user-entered chords/commands
//!   carry `.nd-user-content` so strict single-language audits never reject real CLI commands.

mod card;
mod custom_rows;
mod helpers;
mod matrix_render;

pub(super) use card::build_keybinds_matrix_card;

#[cfg(test)]
mod tests;
