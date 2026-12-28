//! Sub-tab 2 (`"repo"`) — Deprecated / Orphaned / Out-of-Date Foreign Package Migration
//! Assistant (`"pkg-deprecated-migration"`).
//!
//! - **Submodules**:
//!   - [`helpers`]: `MigrationFilter`, status counting/filtering, badge/chip/toast formatters.
//!   - [`card`]: Card `"pkg-deprecated-migration"` scaffold, filter pills, async scan, and hook wiring.
//!   - [`row_widget`]: 3-zone side-by-side comparison row builder with candidate dropdown & migration CTA.
//! - **Safety & fault isolation**: All audits run off-thread via `coord.spawn_scoped`; offline or
//!   unreachable AUR RPC degrades cleanly; core OS packages are guarded by
//!   `is_protected_core_package`; never runs `-Rns` or `pacman -Sy <pkg>`.

mod card;
mod consent;
mod helpers;
mod row_widget;

#[cfg(test)]
mod tests;

pub(super) use self::card::build_deprecated_migration_card;
