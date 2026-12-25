//! Instant OS-level desktop actions (`OS_ACTIONS`) executable directly from Omni-Ray.
//!
//! # Submodules
//! - [`types`]: `OsActionKind` enum, `OsActionEntry` schema, and `const fn` localized accessors.
//! - [`dispatch`]: Mapping each action entry to its concrete `UiEvent`.
//! - [`badge`]: Pure single-language live state badge resolution (`tr()`-backed).
//! - [`catalog`]: Complete compile-time `OS_ACTIONS` slice (27 instant actions).
//! - `tests`: Count/ID parity, dispatch coverage, and strict single-language copy purity tests.
//!
//! # Boundaries & Fallbacks
//! - Thin re-export facade only; holds no mutable state and performs no direct I/O.
//! - Desktop-mode live badges in [`badge`] skip disk reads whenever `ShellModel::ephemeral` is set.
//! - Zero `unsafe`, zero `.unwrap()`/`.expect()` in production submodules.

mod badge;
mod catalog;
mod dispatch;
mod types;

#[cfg(test)]
mod tests;

pub(crate) use catalog::OS_ACTIONS;
pub(crate) use types::OsActionEntry;

#[cfg(test)]
pub(crate) use badge::desktop_mode_live_badge_for_active;
#[cfg(test)]
pub(crate) use types::OsActionKind;
