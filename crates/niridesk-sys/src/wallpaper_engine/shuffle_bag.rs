//! Deterministic Fisher-Yates anti-repeat shuffle deck and zero-hardcode multi-monitor
//! rotation helpers for `niridesk-sys`'s wallpaper engine.
//!
//! - **What this file owns**:
//!   - `ShuffleDeck`: A stateful Fisher-Yates shuffle bag backed by Xorshift64* (zero new crates)
//!     that visits every unique candidate in a pool exactly once before reshuffling, prevents
//!     immediate repeats across cycle boundaries (including 2-item pools), and tolerates dynamic
//!     additions/removals/duplicates mid-cycle without panicking or emitting stale entries.
//!   - `pick_next_anti_repeat`: Pure stateless selector honoring `current` and `recent_history`.
//!   - `selection_entry_for_item`: Shared `WallpaperItem -> WallpaperSelectionEntry` constructor.
//!   - `sync_active_wallpaper_to_all_outputs` & `assign_distinct_shuffle_per_output`: Dynamic
//!     per-output helpers that operate solely on whatever Niri connector names are passed in
//!     (never hardcoding `DP-*`, `HDMI-*`, or `eDP-*`, per `AGENTS.md` Rule 1).
//! - **Explicitly does NOT own**: File I/O (`state.rs`), directory scanning (`scanner.rs`),
//!   process/IPC orchestration (`controller.rs`), or GTK UI widgets (`niridesk-studio`).
//! - **Fault-isolation invariants**: Pure, panic-free, zero-allocation on empty pools; gracefully
//!   handles 0-, 1-, and 2-item pools as well as fewer wallpapers than connected monitors.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use super::scanner::{WallpaperItem, WallpaperKind};
use super::state::{WallpaperSelectionEntry, WallpaperStateFile};

/// Golden-ratio odd fallback seed used when callers supply `0` (Xorshift64* requires non-zero state).
const FALLBACK_SEED: u64 = 0x9e37_79b9_7f4a_7c15;
const XORSHIFT_MULT: u64 = 0x2545_f491_4f6c_dd1d;

/// Stateless Xorshift64* step matching `policies::PlaylistScheduler`.
fn xorshift64_star(state: &mut u64) -> u64 {
    if *state == 0 {
        *state = FALLBACK_SEED;
    }
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(XORSHIFT_MULT)
}

/// Normalize a raw candidate slice into unique, non-empty strings preserving first-seen order.
fn dedup_candidates(candidates: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(candidates.len());
    let mut unique = Vec::with_capacity(candidates.len());
    for raw in candidates {
        if !raw.trim().is_empty() && seen.insert(raw.as_str()) {
            unique.push(raw.clone());
        }
    }
    unique
}

/// Stateful Fisher-Yates anti-repeat shuffle deck.
///
/// Elements are popped from the back of `remaining` (`O(1)`) so every unique candidate is visited
/// exactly once before a reshuffle occurs. On cycle rollover, the newly shuffled back element is
/// swapped if it matches either `avoid_immediate` or `last_drawn`, guaranteeing zero back-to-back
/// repeats for any pool with `>= 2` unique candidates.
#[derive(Debug, Clone)]
pub struct ShuffleDeck {
    remaining: Vec<String>,
    last_drawn: Option<String>,
    prev_drawn: Option<String>,
    rng_state: u64,
}

impl Default for ShuffleDeck {
    fn default() -> Self {
        Self::from_system_time()
    }
}

impl ShuffleDeck {
    /// Create a deterministic shuffle deck from an explicit seed (`0` maps to `FALLBACK_SEED`).
    pub fn new(seed: u64) -> Self {
        Self {
            remaining: Vec::new(),
            last_drawn: None,
            prev_drawn: None,
            rng_state: if seed == 0 { FALLBACK_SEED } else { seed },
        }
    }

    /// Create a shuffle deck seeded from the current wall-clock timestamp (always non-zero).
    pub fn from_system_time() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(FALLBACK_SEED, |d| d.as_nanos() as u64)
            | 1;
        Self::new(seed)
    }

    /// Create a deterministic shuffle deck pre-seeded with the previously displayed key so even
    /// the very first draw after a restart avoids repeating it.
    pub fn with_last_drawn(seed: u64, last_drawn: Option<String>) -> Self {
        let mut deck = Self::new(seed);
        deck.last_drawn = last_drawn.filter(|s| !s.trim().is_empty());
        deck
    }

    /// Number of undrawn candidates left in the current cycle.
    pub fn remaining_count(&self) -> usize {
        self.remaining.len()
    }

    /// Most recently drawn candidate key, if any.
    pub fn last_drawn(&self) -> Option<&str> {
        self.last_drawn.as_deref()
    }

    /// Clear remaining cycle state while preserving `last_drawn` so the next draw still avoids an
    /// immediate repeat.
    pub fn reset_cycle(&mut self) {
        self.remaining.clear();
    }

    /// Synchronize the deck against the live `candidates` slice and draw the next anti-repeat item.
    ///
    /// - Returns `None` for an empty pool.
    /// - Returns the sole element for a 1-item pool.
    /// - For pools with `>= 2` unique items, guarantees the returned key differs from
    ///   `avoid_immediate.or(self.last_drawn)` and visits every unique item once before reshuffling.
    pub fn sync_and_draw(
        &mut self,
        candidates: &[String],
        avoid_immediate: Option<&str>,
    ) -> Option<String> {
        let unique = dedup_candidates(candidates);
        if unique.is_empty() {
            self.remaining.clear();
            return None;
        }
        if unique.len() == 1 {
            let only = unique[0].clone();
            self.remaining.clear();
            self.prev_drawn = self.last_drawn.take();
            self.last_drawn = Some(only.clone());
            return Some(only);
        }

        let live_set: HashSet<&str> = unique.iter().map(String::as_str).collect();
        self.remaining
            .retain(|key| live_set.contains(key.as_str()));

        // Determine the single key we must not emit back-to-back on this draw.
        let blocked = avoid_immediate
            .filter(|s| !s.trim().is_empty())
            .or(self.last_drawn.as_deref())
            .map(ToOwned::to_owned);

        // Refill when the cycle is exhausted OR when the only card remaining is the blocked key
        // (possible when the pool shrank or the caller switched `avoid_immediate` mid-cycle).
        let needs_refill = self.remaining.is_empty()
            || (self.remaining.len() == 1
                && blocked.as_deref() == self.remaining.last().map(String::as_str));

        if needs_refill {
            self.refill_and_shuffle(unique, blocked.as_deref());
        } else {
            let back_key = self.remaining.last().map(String::as_str);
            let hits_blocked = blocked
                .as_deref()
                .is_some_and(|b| back_key == Some(b));
            let hits_prev = unique.len() >= 3
                && self.remaining.len() >= 2
                && self.prev_drawn.as_deref().is_some_and(|p| back_key == Some(p));
            if hits_blocked || hits_prev {
                self.avoid_back_match(blocked.as_deref().unwrap_or(""));
            }
        }

        let picked = self.remaining.pop()?;
        if self.last_drawn.as_deref() != Some(picked.as_str()) {
            self.prev_drawn = self.last_drawn.take();
        }
        self.last_drawn = Some(picked.clone());
        Some(picked)
    }

    /// Draw up to `count` items from `candidates`.
    ///
    /// When `candidates` has at least `count` unique items, every item in the returned batch is
    /// strictly distinct. When fewer unique items exist than `count` (e.g. 2 wallpapers across
    /// 3 displays), the deck cycles cleanly while avoiding consecutive duplicates whenever possible.
    pub fn draw_distinct_batch(
        &mut self,
        candidates: &[String],
        count: usize,
        avoid_first: Option<&str>,
    ) -> Vec<String> {
        let unique = dedup_candidates(candidates);
        if count == 0 || unique.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count);
        for idx in 0..count {
            let avoid = if idx == 0 {
                avoid_first
            } else {
                out.last().map(String::as_str)
            };
            if let Some(pick) = self.sync_and_draw(&unique, avoid) {
                out.push(pick);
            }
        }
        out
    }

    fn refill_and_shuffle(&mut self, mut unique: Vec<String>, blocked: Option<&str>) {
        // Unbiased Fisher-Yates shuffle over `unique`.
        for i in (1..unique.len()).rev() {
            let j = (xorshift64_star(&mut self.rng_state) as usize) % (i + 1);
            unique.swap(i, j);
        }
        self.remaining = unique;
        let back_bad = blocked
            .is_some_and(|b| self.remaining.last().map(String::as_str) == Some(b))
            || (self.remaining.len() >= 3
                && self.prev_drawn.as_deref().is_some_and(|p| {
                    self.remaining.last().map(String::as_str) == Some(p)
                }));
        if back_bad {
            self.avoid_back_match(blocked.unwrap_or(""));
        }
    }

    /// Swap the back element (next to be popped) with a random earlier element that differs from
    /// `blocked` (and, when `remaining.len() >= 3`, also differs from `self.prev_drawn` to prevent
    /// `A -> B -> A` echoes across cycle boundaries). Because items are unique, at least one valid
    /// earlier index is guaranteed to exist.
    fn avoid_back_match(&mut self, blocked: &str) {
        let len = self.remaining.len();
        if len < 2 {
            return;
        }
        let last = len - 1;
        let avoid_prev = self.prev_drawn.as_deref();
        let mut candidates: Vec<usize> = (0..last)
            .filter(|&i| {
                let k = self.remaining[i].as_str();
                k != blocked && Some(k) != avoid_prev
            })
            .collect();
        if candidates.is_empty() {
            candidates = (0..last)
                .filter(|&i| self.remaining[i] != blocked)
                .collect();
        }
        if let Some(&swap_idx) = candidates
            .get((xorshift64_star(&mut self.rng_state) as usize) % candidates.len().max(1))
        {
            self.remaining.swap(last, swap_idx);
        }
    }
}

/// Pure stateless anti-repeat picker suitable for one-shot callers (e.g. Studio "Next Now" button
/// backed by persisted `playlist.recent_history`).
///
/// Prefers candidates absent from both `current` and the trailing `unique.len() - 1` entries of
/// `recent_history` so every wallpaper is seen once before repeating; falls back gracefully to any
/// item `!= current` when history already covers the whole pool.
pub fn pick_next_anti_repeat(
    candidates: &[String],
    current: Option<&str>,
    recent_history: &[String],
    seed: u64,
) -> Option<String> {
    let unique = dedup_candidates(candidates);
    if unique.is_empty() {
        return None;
    }
    if unique.len() == 1 {
        return Some(unique[0].clone());
    }

    let cur = current.map(str::trim).filter(|s| !s.is_empty());
    let mut rng = if seed == 0 { FALLBACK_SEED } else { seed };

    // Keep at most `unique.len() - 1` most-recent unique items so at least one fresh card remains
    // until a full pass finishes.
    let window = unique.len() - 1;
    let mut recent_set: HashSet<&str> = HashSet::with_capacity(window);
    for entry in recent_history.iter().rev() {
        if recent_set.len() >= window {
            break;
        }
        if unique.iter().any(|u| u == entry) {
            recent_set.insert(entry.as_str());
        }
    }

    let fresh: Vec<&String> = unique
        .iter()
        .filter(|key| Some(key.as_str()) != cur && !recent_set.contains(key.as_str()))
        .collect();
    if !fresh.is_empty() {
        let slot = (xorshift64_star(&mut rng) as usize) % fresh.len();
        return Some(fresh[slot].clone());
    }

    let non_current: Vec<&String> = unique
        .iter()
        .filter(|key| Some(key.as_str()) != cur)
        .collect();
    if !non_current.is_empty() {
        let slot = (xorshift64_star(&mut rng) as usize) % non_current.len();
        return Some(non_current[slot].clone());
    }

    let slot = (xorshift64_star(&mut rng) as usize) % unique.len();
    Some(unique[slot].clone())
}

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

    // Deduplicate library items by canonical key preserving order.
    let mut seen_keys = HashSet::with_capacity(items.len());
    let mut unique_items: Vec<&WallpaperItem> = Vec::with_capacity(items.len());
    let mut keys: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        if !item.canonical_key.trim().is_empty() && seen_keys.insert(item.canonical_key.as_str()) {
            unique_items.push(item);
            keys.push(item.canonical_key.clone());
        }
    }
    if unique_items.is_empty() {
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
        if let Some(item) = unique_items.iter().find(|i| i.canonical_key == picked_key) {
            state.set_output_wallpaper(&out_name, Some(selection_entry_for_item(item)));
            assignments.push((out_name, picked_key));
        }
    }
    assignments
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::policies::{PlaylistScheduler, WallpaperLibraryFilter};
    use super::super::scanner::{AspectCategory, WallpaperResolution, WallpaperSource};
    use super::super::state::{WallpaperFitMode, WallpaperPlaylistConfig, WallpaperPlaylistEntry};
    use super::*;

    fn mk_keys(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("/wp/item-{i}.png")).collect()
    }

    fn mk_item(idx: usize, kind: WallpaperKind) -> WallpaperItem {
        let ext = match kind {
            WallpaperKind::Image => "png",
            WallpaperKind::Video => "mp4",
            WallpaperKind::Scene | WallpaperKind::Web => "pkg",
        };
        let path = PathBuf::from(format!("/wp/lib-{idx}.{ext}"));
        WallpaperItem {
            id: format!("id-{idx}"),
            workshop_id: None,
            title: format!("Wallpaper {idx}"),
            kind,
            source: WallpaperSource::Local,
            canonical_key: path.to_string_lossy().into_owned(),
            project_dir: None,
            media_path: path.clone(),
            preview_path: Some(PathBuf::from(format!("/wp/preview-{idx}.png"))),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".to_string(),
            favorite: false,
            file_size_bytes: 1024,
            modified_unix_secs: 0,
        }
    }

    #[test]
    fn empty_pool_returns_none_gracefully() {
        let mut deck = ShuffleDeck::new(42);
        assert_eq!(deck.sync_and_draw(&[], None), None);
        assert_eq!(deck.remaining_count(), 0);
        assert_eq!(deck.last_drawn(), None);
        assert_eq!(pick_next_anti_repeat(&[], None, &[], 42), None);
    }

    #[test]
    fn single_item_pool_always_returns_sole_entry() {
        let pool = mk_keys(1);
        let mut deck = ShuffleDeck::new(7);
        for _ in 0..10 {
            let pick = deck.sync_and_draw(&pool, Some(&pool[0]));
            assert_eq!(pick.as_deref(), Some(pool[0].as_str()));
        }
        assert_eq!(
            pick_next_anti_repeat(&pool, Some(&pool[0]), &pool, 7).as_deref(),
            Some(pool[0].as_str())
        );
    }

    #[test]
    fn two_item_pool_has_zero_consecutive_repeats_over_100_picks() {
        let pool = mk_keys(2);
        let mut deck = ShuffleDeck::new(0xABCD_1234_5678_9EF1);
        let mut prev: Option<String> = None;
        for step in 0..100 {
            let pick = deck
                .sync_and_draw(&pool, prev.as_deref())
                .expect("2-item pool must always produce a pick");
            if let Some(ref p) = prev {
                assert_ne!(&pick, p, "consecutive repeat on 2-item pool at step {step}");
            }
            prev = Some(pick);
        }
    }

    #[test]
    fn seven_item_pool_has_zero_consecutive_repeats_over_100_picks() {
        let pool = mk_keys(7);
        let mut deck = ShuffleDeck::new(0xDEAD_BEEF_CAFE_0001);
        let mut prev: Option<String> = None;
        for step in 0..100 {
            let pick = deck.sync_and_draw(&pool, prev.as_deref()).unwrap();
            if let Some(ref p) = prev {
                assert_ne!(&pick, p, "consecutive repeat at step {step}");
            }
            prev = Some(pick);
        }
    }

    #[test]
    fn full_cycle_coverage_before_reshuffle_across_10_cycles() {
        let pool = mk_keys(6);
        let mut deck = ShuffleDeck::new(0x1337_C0DE_9999_0001);
        let mut last_overall: Option<String> = None;

        for cycle in 0..10 {
            let mut seen = HashSet::with_capacity(pool.len());
            for pos in 0..pool.len() {
                let pick = deck.sync_and_draw(&pool, None).unwrap();
                if let Some(ref prev) = last_overall {
                    assert_ne!(
                        &pick, prev,
                        "boundary repeat at cycle {cycle}, pos {pos}"
                    );
                }
                assert!(
                    seen.insert(pick.clone()),
                    "duplicate {pick} within cycle {cycle} before full coverage"
                );
                last_overall = Some(pick);
            }
            assert_eq!(seen.len(), pool.len());
            assert_eq!(deck.remaining_count(), 0);
        }
    }

    #[test]
    fn pool_mutation_mid_cycle_drops_removed_and_avoids_repeat() {
        let pool_a = mk_keys(4);
        let mut deck = ShuffleDeck::new(999);
        let first = deck.sync_and_draw(&pool_a, None).unwrap();

        // Replace with a shrunk 2-item pool containing the just-drawn key plus one new key.
        let new_key = "/wp/fresh.png".to_string();
        let pool_b = vec![first.clone(), new_key.clone()];
        let second = deck.sync_and_draw(&pool_b, Some(&first)).unwrap();
        assert_eq!(second, new_key, "must never emit stale or repeated key");

        // Now expand again; removed entries must never appear.
        let valid_set: HashSet<&str> = pool_b.iter().map(String::as_str).collect();
        for _ in 0..10 {
            let pick = deck.sync_and_draw(&pool_b, None).unwrap();
            assert!(valid_set.contains(pick.as_str()));
        }
    }

    #[test]
    fn duplicate_candidates_are_deduplicated_before_cycle_accounting() {
        let dup_pool = vec![
            "/wp/a.png".to_string(),
            "/wp/a.png".to_string(),
            "/wp/b.png".to_string(),
            "   ".to_string(),
            "/wp/b.png".to_string(),
            "/wp/c.png".to_string(),
        ];
        let mut deck = ShuffleDeck::new(2026);
        let mut seen = HashSet::new();
        for _ in 0..3 {
            assert!(seen.insert(deck.sync_and_draw(&dup_pool, None).unwrap()));
        }
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn stateless_pick_next_anti_repeat_is_deterministic_and_respects_history() {
        let pool = mk_keys(4);
        let history = vec![pool[0].clone(), pool[1].clone(), pool[2].clone()];
        let pick_a = pick_next_anti_repeat(&pool, Some(&pool[2]), &history, 555);
        let pick_b = pick_next_anti_repeat(&pool, Some(&pool[2]), &history, 555);
        assert_eq!(pick_a, pick_b);
        assert_eq!(pick_a.as_deref(), Some(pool[3].as_str()));

        // Even when history contains all 4 items, it must still avoid `current`.
        let full_history = pool.clone();
        let next = pick_next_anti_repeat(&pool, Some(&pool[3]), &full_history, 777).unwrap();
        assert_ne!(next, pool[3]);
    }

    #[test]
    fn sync_active_wallpaper_clears_pins_but_preserves_fit_overrides() {
        let mut state = WallpaperStateFile {
            selection: Some(WallpaperSelectionEntry {
                path: "/wp/global.png".into(),
                mode: "preview".into(),
                fallback: None,
            }),
            ..Default::default()
        };
        state.set_output_wallpaper(
            "eDP-1",
            Some(WallpaperSelectionEntry {
                path: "/wp/pin1.png".into(),
                mode: "preview".into(),
                fallback: None,
            }),
        );
        state.set_output_fit_mode("eDP-1", Some(WallpaperFitMode::Contain));
        state.set_output_wallpaper(
            "DP-2",
            Some(WallpaperSelectionEntry {
                path: "/wp/pin2.mp4".into(),
                mode: "live".into(),
                fallback: None,
            }),
        );

        let outputs = vec![
            "eDP-1".to_string(),
            "DP-2".to_string(),
            "eDP-1".to_string(),
            "".to_string(),
        ];
        let cleared = sync_active_wallpaper_to_all_outputs(&mut state, &outputs);
        assert_eq!(cleared, 2);
        assert_eq!(
            state
                .effective_selection_for_output(Some("eDP-1"))
                .map(|s| s.path.as_str()),
            Some("/wp/global.png")
        );
        // Fit mode override on eDP-1 stays intact!
        assert_eq!(
            state
                .output_override("eDP-1")
                .and_then(|o| o.parsed_fit_mode()),
            Some(WallpaperFitMode::Contain)
        );
        // Empty entry for DP-2 is pruned cleanly.
        assert!(state.output_override("DP-2").is_none());
    }

    #[test]
    fn assign_distinct_shuffle_per_output_assigns_unique_wallpapers_and_handles_small_pools() {
        let items = vec![
            mk_item(0, WallpaperKind::Image),
            mk_item(1, WallpaperKind::Video),
            mk_item(2, WallpaperKind::Image),
            mk_item(3, WallpaperKind::Video),
        ];
        let outputs = vec![
            "HDMI-A-1".to_string(),
            "DP-1".to_string(),
            "eDP-1".to_string(),
        ];
        let mut state = WallpaperStateFile::default();
        let assigned = assign_distinct_shuffle_per_output(&mut state, &outputs, &items, 12345);
        assert_eq!(assigned.len(), 3);

        let unique_picks: HashSet<&str> = assigned.iter().map(|(_, k)| k.as_str()).collect();
        assert_eq!(
            unique_picks.len(),
            3,
            "all 3 displays must receive strictly distinct wallpapers"
        );
        for (out, key) in &assigned {
            assert_eq!(
                state
                    .output_override(out)
                    .and_then(|o| o.selection.as_ref())
                    .map(|s| s.path.as_str()),
                Some(key.as_str())
            );
        }

        // Small pool (2 items for 3 outputs) still succeeds without panicking or duplicates back-to-back.
        let small = vec![
            mk_item(0, WallpaperKind::Image),
            mk_item(1, WallpaperKind::Video),
        ];
        let wrapped = assign_distinct_shuffle_per_output(&mut state, &outputs, &small, 67890);
        assert_eq!(wrapped.len(), 3);
        assert_ne!(wrapped[0].1, wrapped[1].1);
        assert_ne!(wrapped[1].1, wrapped[2].1);

        // Empty outputs or empty items cleanly return empty.
        assert!(assign_distinct_shuffle_per_output(&mut state, &[], &items, 1).is_empty());
        assert!(assign_distinct_shuffle_per_output(&mut state, &outputs, &[], 1).is_empty());
    }

    #[test]
    fn wallpaper_json_playlist_serde_is_backward_compatible() {
        let legacy = r#"{"enabled":true,"trigger":"timer","minutes":15,"order":"random","items":[{"path":"/wp/a.png","mode":"preview"}]}"#;
        let parsed: WallpaperPlaylistConfig = serde_json::from_str(legacy).unwrap();
        assert!(parsed.anti_repeat, "legacy config defaults to anti_repeat=true");
        assert!(parsed.recent_history.is_empty());

        // When recent_history is empty, skip_serializing_if keeps JSON compact.
        let serialized_compact = serde_json::to_string(&parsed).unwrap();
        assert!(!serialized_compact.contains("recent_history"));

        // Populated history round-trips and respects bounding/deduplication.
        let mut with_hist = parsed;
        with_hist.push_recent_history("/wp/a.png", 3);
        with_hist.push_recent_history("/wp/a.png", 3); // consecutive dup ignored
        with_hist.push_recent_history("/wp/b.png", 3);
        with_hist.push_recent_history("/wp/c.png", 3);
        with_hist.push_recent_history("/wp/d.png", 3);
        assert_eq!(
            with_hist.recent_history,
            vec!["/wp/b.png", "/wp/c.png", "/wp/d.png"]
        );

        let rt: WallpaperPlaylistConfig =
            serde_json::from_str(&serde_json::to_string(&with_hist).unwrap()).unwrap();
        assert_eq!(rt.recent_history, with_hist.recent_history);
        assert!(rt.anti_repeat);
    }

    #[test]
    fn scheduler_uses_shuffle_deck_for_full_cycle_anti_repeat() {
        let items: Vec<WallpaperItem> = (0..5).map(|i| mk_item(i, WallpaperKind::Image)).collect();
        let mut state = WallpaperStateFile::default();
        state.playlist.enabled = true;
        state.playlist.order = "shuffle".to_string();
        state.playlist.anti_repeat = true;
        state.playlist.items = items
            .iter()
            .map(|it| WallpaperPlaylistEntry {
                path: it.canonical_key.clone(),
                mode: "preview".into(),
            })
            .collect();

        let mut sched = PlaylistScheduler::new();
        sched.shuffle_deck = ShuffleDeck::new(0x5EED_0000_0000_0001);
        let filter = WallpaperLibraryFilter::default();

        let mut prev: Option<String> = None;
        for cycle in 0..4 {
            let mut seen = HashSet::new();
            for _ in 0..items.len() {
                let next = sched.select_next_wallpaper(&state, &items, &filter).unwrap();
                if let Some(ref p) = prev {
                    assert_ne!(&next.canonical_key, p, "repeat in cycle {cycle}");
                }
                assert!(
                    seen.insert(next.canonical_key.clone()),
                    "item repeated before full cycle finished in cycle {cycle}"
                );
                state.selection = Some(selection_entry_for_item(next));
                prev = Some(next.canonical_key.clone());
            }
            assert_eq!(seen.len(), items.len());
        }
    }
}
