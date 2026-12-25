//! CLI parsers for `osd` notifications, `theme-reload`, dock edge, eye care,
//! corner profile, locale, and preset normalization.
//!
//! - **Owns**: Thin facade re-exporting `osd`, `scalars`, and `theme` parsers for
//!   `niridesk-ctl::cli`.
//! - **Does NOT own**: Daemon RPC dispatch, GTK/Adw types, or `niridesk-sys` backends.
//! - **Safety & boundaries**: Pure in-memory string parsing with zero subprocesses or I/O.

mod osd;
mod scalars;
mod theme;

#[cfg(test)]
mod tests;

pub(super) use osd::parse_osd_command;
pub(super) use scalars::{parse_dock_edge_arg, parse_locale_strict};
pub(super) use theme::parse_theme_reload;
