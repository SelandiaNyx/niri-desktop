//! Stateful playlist selector & timer coordinator isolated from process/IPC state.
//!
//! - **What this file owns**: `PlaylistScheduler` (`O(N + P)` curated lookup, anti-repeat
//!   `media_path -> canonical_key` resolution, and zero-seed Xorshift64* guard).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use super::super::scanner::WallpaperItem;
use super::super::shuffle_bag::ShuffleDeck;
use super::super::state::WallpaperStateFile;
use super::filter::{
    PlaylistInterval, PlaylistOrder, PlaylistTrigger, WallpaperLibraryFilter,
    filter_wallpaper_items,
};

const FALLBACK_RNG_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// Pure stateful playlist selector & timer coordinator isolated from process/IPC state.
pub(crate) struct PlaylistScheduler {
    pub(crate) cursor: usize,
    pub(crate) last_step_ms: u64,
    pub(crate) rng_state: u64,
    pub(crate) recent_history: VecDeque<String>,
    pub(crate) shuffle_deck: ShuffleDeck,
}

impl PlaylistScheduler {
    pub(crate) fn new() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(FALLBACK_RNG_SEED, |d| d.as_nanos() as u64)
            | 1;
        Self {
            cursor: 0,
            last_step_ms: 0,
            rng_state: seed,
            recent_history: VecDeque::with_capacity(8),
            shuffle_deck: ShuffleDeck::new(seed ^ 0xA5A5_5A5A_C3C3_3C3C),
        }
    }

    pub(crate) fn note_step(&mut self, now_ms: u64) {
        self.last_step_ms = now_ms;
    }

    /// Select the next wallpaper according to `PlaylistOrder` (`Sequential` or `Shuffle`) and `filter`.
    pub(crate) fn select_next_wallpaper<'a>(
        &mut self,
        state: &WallpaperStateFile,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        let filtered = filter_wallpaper_items(library, filter, &state.rating_filter);
        let candidates = if state.playlist.items.is_empty() {
            filtered
        } else {
            // Index filtered items once by canonical key and media path (`O(N + P)` lookup).
            let mut by_key: HashMap<&str, &'a WallpaperItem> =
                HashMap::with_capacity(filtered.len());
            let mut by_media: HashMap<std::borrow::Cow<'a, str>, &'a WallpaperItem> =
                HashMap::with_capacity(filtered.len());
            for &item in &filtered {
                by_key.entry(item.canonical_key.as_str()).or_insert(item);
                by_media
                    .entry(item.media_path.to_string_lossy())
                    .or_insert(item);
            }

            let mut curated = Vec::with_capacity(state.playlist.items.len());
            let mut seen_keys = HashSet::with_capacity(state.playlist.items.len());
            for entry in &state.playlist.items {
                let found = by_key
                    .get(entry.path.as_str())
                    .copied()
                    .or_else(|| by_media.get(entry.path.as_str()).copied());
                if let Some(item) = found
                    && seen_keys.insert(item.canonical_key.as_str())
                {
                    curated.push(item);
                }
            }
            if curated.is_empty() {
                filtered
            } else {
                curated
            }
        };
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() == 1 {
            self.cursor = 0;
            return Some(candidates[0]);
        }

        let current_path = state
            .selection
            .as_ref()
            .map(|s| s.path.as_str())
            .unwrap_or("");
        let cur_pos = candidates.iter().position(|c| {
            c.canonical_key == current_path || c.media_path.to_string_lossy() == current_path
        });

        let order = PlaylistOrder::from_legacy(&state.playlist.order);
        let next_idx = match order {
            PlaylistOrder::Sequential => {
                if let Some(pos) = cur_pos {
                    (pos + 1) % candidates.len()
                } else {
                    let idx = self.cursor % candidates.len();
                    self.cursor = (idx + 1) % candidates.len();
                    idx
                }
            }
            PlaylistOrder::Shuffle => {
                if state.playlist.anti_repeat {
                    let candidate_keys: Vec<String> = candidates
                        .iter()
                        .map(|c| c.canonical_key.clone())
                        .collect();
                    let cur_key = cur_pos
                        .map(|pos| candidates[pos].canonical_key.as_str())
                        .or_else(|| (!current_path.is_empty()).then_some(current_path));
                    if let Some(picked) = self.shuffle_deck.sync_and_draw(&candidate_keys, cur_key)
                        && let Some(pos) =
                            candidates.iter().position(|c| c.canonical_key == picked)
                    {
                        pos
                    } else {
                        0
                    }
                } else {
                    let mut pool: Vec<usize> = (0..candidates.len())
                        .filter(|&i| Some(i) != cur_pos)
                        .collect();
                    if pool.is_empty() {
                        pool = (0..candidates.len()).collect();
                    }
                    let slot = (self.next_u64() as usize) % pool.len();
                    pool[slot]
                }
            }
        };

        self.cursor = next_idx;
        let chosen = candidates[next_idx];
        let max_hist = (candidates.len() / 2).clamp(1, 8);
        if self.recent_history.back().map(String::as_str) != Some(chosen.canonical_key.as_str()) {
            self.recent_history.push_back(chosen.canonical_key.clone());
        }
        while self.recent_history.len() > max_hist {
            self.recent_history.pop_front();
        }
        Some(chosen)
    }

    pub(crate) fn poll_playlist_due<'a>(
        &mut self,
        state: &WallpaperStateFile,
        effectively_paused: bool,
        playing_video_renderer: bool,
        now_ms: u64,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        if !state.playlist.enabled || effectively_paused {
            return None;
        }
        if state.playlist.trigger_mode() == PlaylistTrigger::Finished && playing_video_renderer {
            return None;
        }
        let interval = PlaylistInterval::from_minutes(state.playlist.minutes);
        if self.last_step_ms == 0 {
            self.last_step_ms = now_ms;
            return None;
        }
        if now_ms.saturating_sub(self.last_step_ms) < interval.duration_ms() {
            return None;
        }
        self.last_step_ms = now_ms;
        self.select_next_wallpaper(state, library, filter)
    }

    fn next_u64(&mut self) -> u64 {
        // Xorshift64* PRNG requires non-zero state; guard against zero-state lockup.
        if self.rng_state == 0 {
            self.rng_state = FALLBACK_RNG_SEED;
        }
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}
