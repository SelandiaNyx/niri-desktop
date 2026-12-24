//! Home Submodule — 7-Layer Health Strip (`"home-autofix"`), Arch `.pacnew`/`.pacsave`
//! Attention Banner, and Wireless Battery Readiness Fixes.
//!
//! - **Owns**: Thin re-exports of pure audit classifiers & deep links (`classify_and_links`),
//!   health banner rendering & Polkit fix execution (`health_render`), and the combined strip
//!   builder (`autofix_strips`).
//! - **Does NOT own**: Card 1 hardware stat tiles (`hero_overview.rs`), Card 2/3 quick controls or
//!   deep subsystem status tiles (`quick_tiles/`), or direct `/etc` file writes.
//! - **Fault-isolation & safety boundaries**: Every probe runs off the UI thread with explicit
//!   timeouts inside `coord.spawn_scoped`; every mutation enforces `runtime.read_only_mode` and
//!   confirmation dialogs before invoking Polkit; missing tools or empty scans hide cleanly.

mod autofix_strips;
mod classify_and_links;
mod health_render;

#[cfg(test)]
mod tests;

pub(super) use autofix_strips::attach_autofix_strips;
pub use classify_and_links::{
    HomeFix, PacnewAttentionSummary, WirelessHomeFix, classify_audit_fix,
    deep_link_destination_label, deep_link_for_audit_item, deep_link_for_layer, fix_copy,
    format_pacnew_attention_copy, resolve_health_jump_targets, summarize_pacnew_report,
    wireless_fix_copy,
};
pub(super) use health_render::{HealthTileSyncFn, WirelessChipSyncFn, wrap_hero_health_badge};
