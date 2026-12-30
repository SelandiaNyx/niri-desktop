//! Instant `Ctrl+K` Command & Setting Jump Bar catalog and fuzzy ranker.
//!
//! - **Owns**: Thin facade re-exporting [`JumpAction`], [`JumpItem`], [`ScoredJumpItem`],
//!   [`build_jump_catalog`], and [`search_jump_catalog`] across:
//!   - `model_and_search`: data model, catalog builder, and token fuzzy ranker.
//!   - `catalog_core_domains`: static card specs for Home & Domains 1–5.
//!   - `catalog_system_domains`: static card specs for Domains 6–10.
//! - **Does NOT own**: UI overlay rendering (`window/ctrl_k_jump.rs`) or sub-tab card scroll
//!   routing (`DomainCoordinator::register_card_in_subtab` in `domains/mod.rs`).
//! - **Purity invariant**: All `title`, `subtitle`, and `badge` strings MUST pass
//!   `niridesk_design::validate_single_language_copy` for both `UiLocale::ZhCn` and `UiLocale::EnUs`.

mod catalog_core_domains;
mod catalog_system_domains;
mod intents;
mod model_and_search;
pub(crate) use intents::{InstalledSection, installed_section};

#[cfg(test)]
mod tests;

pub use model_and_search::{
    JumpAction, JumpItem, ScoredJumpItem, build_jump_catalog, search_jump_catalog,
};
