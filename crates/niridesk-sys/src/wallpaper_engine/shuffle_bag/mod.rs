//! Deterministic Fisher-Yates anti-repeat shuffle deck and zero-hardcode multi-monitor
//! rotation helpers for `niridesk-sys`'s wallpaper engine.
//!
//! - **What this facade owns**: Thin re-exports uniting `deck` (`ShuffleDeck`,
//!   `pick_next_anti_repeat`) and `multi_output` (`selection_entry_for_item`,
//!   `sync_active_wallpaper_to_all_outputs`, `assign_distinct_shuffle_per_output`).
//! - **Explicitly does NOT own**: File I/O (`state/`), directory scanning (`scanner/`),
//!   process/IPC orchestration (`controller/`), or GTK UI widgets (`niridesk-studio`).
//! - **Fault-isolation invariants**: Pure, panic-free, zero-allocation on empty pools; gracefully
//!   handles 0-, 1-, and 2-item pools as well as fewer wallpapers than connected monitors, with
//!   strict uniqueness guarantees for mid-cycle multi-output batches.

mod deck;
mod multi_output;

#[cfg(test)]
mod tests;

pub use deck::{ShuffleDeck, pick_next_anti_repeat};
pub use multi_output::{
    assign_distinct_shuffle_per_output, selection_entry_for_item,
    sync_active_wallpaper_to_all_outputs,
};
