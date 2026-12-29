//! Live GTK4 `CssProvider` cache, atomic theme/settings hot-swap engine, solar Day/Night
//! polarity scheduler, and two-phase deferred display CSS cascade + glibc allocator housekeeping.
//!
//! Submodules:
//! - [`types`]: [`ThemeUpdateParams`], [`CssCacheKey`], `MAX_DYNAMIC_CSS_CACHE_ENTRIES`, and
//!   disk font-override sync helpers.
//! - [`solar_scheduler`]: [`DayNightSchedulerState`], local clock evaluation, and 60s timer host.
//! - [`housekeeping`]: LRU CSS provider compilation, display swap, and two-phase `Priority::LOW`
//!   deferred housekeeping + coalesced allocator trim integration.
//! - [`apply_live`]: `ShellCoordinator::{apply_theme_live, apply_theme_and_settings_live}`.
//! - [`preferences`]: serialized background preference edits and reload barriers.
//!
//! Does NOT own: Surface unmap state machines (`surfaces_lifecycle`) or RPC decoding (`ipc_dispatch`).
//! Concurrency & safety invariant: Cache eviction never drops either the active or incoming key;
//! ephemeral sessions never write host `~/.config/niridesk/` files.

mod apply_live;
mod housekeeping;
pub(in crate::daemon) mod preferences;
mod solar_scheduler;
mod types;

#[cfg(test)]
mod tests;

pub(in crate::daemon) use housekeeping::schedule_deferred_theme_housekeeping;
pub(in crate::daemon) use solar_scheduler::{cancel_day_night_scheduler, review_schedule};
pub(crate) use solar_scheduler::install_day_night_scheduler;
pub(in crate::daemon) use types::MAX_DYNAMIC_CSS_CACHE_ENTRIES;
pub use types::{CssCacheKey, ThemeUpdateParams};
