//! Zero-dependency native shell completion generators (`bash`, `fish`, `zsh`) for `niridesk-ctl`.
//!
//! ## Submodules
//! - [`specs`]: `CompletionShell`, spec structs, flag definitions, and static value tables.
//! - [`commands`]: Canonical `COMMANDS` table and value/flag expansion helpers.
//! - [`generators`]: Bash, Fish, and Zsh script emitters.
//!
//! ## Safety & Localization Invariants
//! - Pure string generation with zero filesystem writes, zero subprocesses, and zero new crates.
//! - Derived directly from `niridesk-ipc` enum `::ALL` tables so new variants propagate automatically.

mod commands;
mod generators;
mod specs;

#[cfg(test)]
mod tests;

pub use self::generators::generate_completion;
pub use self::specs::CompletionShell;
