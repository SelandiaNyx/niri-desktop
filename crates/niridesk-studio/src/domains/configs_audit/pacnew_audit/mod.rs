//! Domain 10 Sub-Tab 3 (`"audit"`) — 7-Layer System Health Audit (`"system-audit"`) &
//! Arch `.pacnew`/`.pacsave` Scanner, Unified Diff Preview & Polkit Safe Resolver (`"pacnew-resolver"`).
//!
//! - **Submodules**:
//!   - [`helpers`]: Audit row deep-link resolution, severity/status badges, and single-language sanitizer.
//!   - [`health_card`]: Card `"system-audit"` 7-layer read-only diagnostic panel.
//!   - [`pacnew_card`]: Card `"pacnew-resolver"` `/etc` scanner, collapsible diff inspector, and refresh loop.
//!   - [`pacnew_rows`]: Per-entry row builder with diff preview and Polkit backup-first actions.
//! - **Safety boundaries**: Never invokes `pkexec` during initial render or `read_only_mode`,
//!   never overwrites critical authentication files, and never accesses paths outside `/etc`.

mod health_card;
mod helpers;
mod pacnew_card;
mod pacnew_rows;

#[cfg(test)]
mod tests;

pub(super) use self::health_card::build_health_audit_card;
#[cfg(test)]
pub(super) use self::helpers::{
    audit_row_jump_target, format_pac_count_badge, format_pac_kind_badge, format_pac_status_badge,
    sanitize_audit_text, severity_badge_copy,
};
pub(super) use self::pacnew_card::build_pacnew_resolver_card;
