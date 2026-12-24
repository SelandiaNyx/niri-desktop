//! High-accuracy desktop application index (`DesktopAppIndex`), token-boundary search
//! scorer, Waydroid sub-app extractor, and semantic process icon resolver.
//!
//! Decomposed into cohesive submodules under `crates/niridesk-studio/src/domains/app_index/`:
//! - `scoring`: multi-token boundary-ranked search scoring (`score_search_match`).
//! - `matching`: `DesktopAppIndex` construction and running-process identity/icon resolution.
//! - `exec_parsing`: Waydroid sub-app isolation, wrapper stripping (including `gpu-run`), and
//!   CLI/shell utility guards preventing false desktop-app hijacking.
//! - `package_icons`: Arch package icon alias/theme resolution and semantic process fallbacks.
//! - `tests`: pure-Rust regression tests covering search ranking, wrapper stripping, and isolation.

mod exec_parsing;
mod matching;
mod package_icons;
mod scoring;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

pub use scoring::score_search_match;

#[derive(Debug, Clone)]
pub(super) struct IndexedAppMeta {
    pub(super) prio: u8,
    pub(super) desktop_id: String,
    pub(super) icon: Option<String>,
    pub(super) name_en: String,
    pub(super) name_zh: Option<String>,
}

/// Fast O(1) priority-ranked lookup index mapping running processes and Arch packages
/// to their installed `.desktop` application icons and localized display names.
///
/// Enforces strict isolation for container/wrapper `.desktop` entries (e.g. Waydroid Android
/// sub-apps `waydroid.<pkg>.desktop` or `portable`/`gpu-run` wrappers) so sub-apps never
/// hijack the host runtime (`waydroid`) or native host apps (`google-chrome`).
#[derive(Debug, Clone, Default)]
pub struct DesktopAppIndex {
    pub(super) by_key: HashMap<String, IndexedAppMeta>,
}
