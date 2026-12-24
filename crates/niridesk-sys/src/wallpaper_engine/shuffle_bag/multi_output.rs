//! Zero-hardcode multi-output wallpaper assignment and selection-entry constructors.
//!
//! - **What this file owns**: `selection_entry_for_item`, `sync_active_wallpaper_to_all_outputs`,
//!   and `assign_distinct_shuffle_per_output` (using `HashMap` `O(N + M)` lookup).
//! - **Explicitly does NOT own**: Shuffle deck mechanics (`deck.rs`), disk I/O (`state/`), or
//!   hardcoded connector names (`AGENTS.md` Rule 1).
//! - **Fault-isolation invariants**: Operates exclusively on caller-supplied unique output names;
//!   preserves per-output fit/alignment/zoom overrides untouched.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use super::super::scanner::{WallpaperItem, WallpaperKind};
use super::super::state::{WallpaperSelectionEntry, WallpaperStateFile};
use super::deck::{ShuffleDeck, dedup_candidates};

/// Build a canonical [`WallpaperSelectionEntry`] for a library [`WallpaperItem`].
pub fn selection_entry_for_item(item: &WallpaperItem) -> WallpaperSelectionEntry {
    WallpaperSelectionEntry {
        path: item.canonical_key.clone(),
        mode: if item.kind == WallpaperKind::Image {
            "preview".to_string()
        } else {
            "live".to_string()
        },
        fallback: item
            .effective_preview_image()
            .map(|p| p.to_string_lossy().into_owned()),
    }
}

/// Sync the active global wallpaper across every dynamically supplied Niri output by clearing any
/// per-output pinned `selection` overrides while preserving per-output fit/alignment/zoom tuning.
///
/// Returns the number of outputs whose pinned wallpaper override was cleared.
pub fn sync_active_wallpaper_to_all_outputs(
    state: &mut WallpaperStateFile,
    outputs: &[String],
) -> usize {
    let unique_outputs = dedup_candidates(outputs);
    let mut cleared = 0usize;
    for out_name in unique_outputs {
        let had_pin = state
            .output_override(&out_name)
            .and_then(|ov| ov.selection.as_ref())
            .is_some_and(|sel| !sel.path.trim().is_empty());
        if had_pin {
            state.set_output_wallpaper(&out_name, None);
            cleared += 1;
        }
    }
    cleared
}

/// Assign independent anti-repeat shuffled wallpapers to every dynamically supplied Niri output.
///
/// - Zero hardcoded connector names: strictly iterates unique non-empty names in `outputs`.
/// - When `items.len() >= outputs.len()`, every display receives a strictly distinct wallpaper.
/// - Preserves per-output fit/alignment/zoom overrides untouched.
/// - Returns `Vec<(output_name, canonical_key)>` describing every updated assignment.
pub fn assign_distinct_shuffle_per_output(
    state: &mut WallpaperStateFile,
    outputs: &[String],
    items: &[WallpaperItem],
    seed: u64,
) -> Vec<(String, String)> {
    let unique_outputs = dedup_candidates(outputs);
    if unique_outputs.is_empty() || items.is_empty() {
        return Vec::new();
    }

    // Deduplicate library items by canonical key preserving first-seen order (`O(N)` lookup map).
    let mut item_by_key: HashMap<&str, &WallpaperItem> = HashMap::with_capacity(items.len());
    let mut keys: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        let key = item.canonical_key.as_str();
        if !key.trim().is_empty()
            && let Entry::Vacant(vacant) = item_by_key.entry(key)
        {
            vacant.insert(item);
            keys.push(item.canonical_key.clone());
        }
    }
    if item_by_key.is_empty() {
        return Vec::new();
    }

    let first_avoid = state
        .effective_selection_for_output(unique_outputs.first().map(String::as_str))
        .map(|s| s.path.as_str())
        .or_else(|| state.selection.as_ref().map(|s| s.path.as_str()));

    let mut deck = ShuffleDeck::new(seed);
    let picked_keys = deck.draw_distinct_batch(&keys, unique_outputs.len(), first_avoid);

    let mut assignments = Vec::with_capacity(picked_keys.len());
    for (out_name, picked_key) in unique_outputs.into_iter().zip(picked_keys) {
        if let Some(item) = item_by_key.get(picked_key.as_str()) {
            state.set_output_wallpaper(&out_name, Some(selection_entry_for_item(item)));
            assignments.push((out_name, picked_key));
        }
    }
    assignments
}
