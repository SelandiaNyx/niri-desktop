//! Stateful Fisher-Yates anti-repeat shuffle deck and stateless anti-repeat selector.
//!
//! - **What this file owns**: `xorshift64_star`, `dedup_candidates`, `ShuffleDeck` (with strict
//!   mid-cycle batch uniqueness), and `pick_next_anti_repeat` (`O(N + H)` history lookup).
//! - **Explicitly does NOT own**: Per-output selection mapping (`multi_output.rs`) or disk I/O.
//! - **Fault-isolation invariants**: Pure and panic-free across 0-, 1-, and 2-item pools, empty
//!   or duplicate candidate lists, and mid-cycle pool mutations.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::text_sanitize::is_bidi_or_invisible_format;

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

/// Validate and trim a candidate key, rejecting empty/whitespace-only keys as well as any key
/// containing C0/DEL/C1 control characters or the canonical 17 Bidi/invisible format characters.
fn normalize_candidate_key(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return None;
    }
    Some(trimmed)
}

/// Normalize a raw candidate slice into unique, trimmed, control-/Bidi-free non-empty strings
/// preserving first-seen order.
pub(super) fn dedup_candidates(candidates: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(candidates.len());
    let mut unique = Vec::with_capacity(candidates.len());
    for raw in candidates {
        if let Some(clean) = normalize_candidate_key(raw)
            && seen.insert(clean)
        {
            unique.push(clean.to_string());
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
        deck.last_drawn = last_drawn
            .as_deref()
            .and_then(normalize_candidate_key)
            .map(ToOwned::to_owned);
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
        self.remaining.retain(|key| live_set.contains(key.as_str()));

        // Determine the single key we must not emit back-to-back on this draw.
        let blocked = avoid_immediate
            .and_then(normalize_candidate_key)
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
            let hits_blocked = blocked.as_deref().is_some_and(|b| back_key == Some(b));
            let hits_prev = unique.len() >= 3
                && self.remaining.len() >= 2
                && self
                    .prev_drawn
                    .as_deref()
                    .is_some_and(|p| back_key == Some(p));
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
    /// strictly distinct — even when the underlying deck rolls over mid-batch — by filtering out
    /// keys already picked in the current batch. When fewer unique items exist than `count`
    /// (e.g. 2 wallpapers across 3 displays), the deck cycles cleanly while avoiding consecutive
    /// duplicates whenever possible.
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
        let enforce_strict_distinct = unique.len() >= count;
        let mut picked_in_batch: HashSet<String> = HashSet::with_capacity(count);
        let mut out = Vec::with_capacity(count);
        for idx in 0..count {
            let avoid = if idx == 0 {
                avoid_first
            } else {
                out.last().map(String::as_str)
            };
            let pick = if enforce_strict_distinct && !picked_in_batch.is_empty() {
                let eligible: Vec<String> = unique
                    .iter()
                    .filter(|k| !picked_in_batch.contains(k.as_str()))
                    .cloned()
                    .collect();
                self.sync_and_draw(&eligible, avoid)
            } else {
                self.sync_and_draw(&unique, avoid)
            };
            if let Some(key) = pick {
                if enforce_strict_distinct {
                    picked_in_batch.insert(key.clone());
                }
                out.push(key);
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
                && self
                    .prev_drawn
                    .as_deref()
                    .is_some_and(|p| self.remaining.last().map(String::as_str) == Some(p)));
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

    let cur = current.and_then(normalize_candidate_key);
    let mut rng = if seed == 0 { FALLBACK_SEED } else { seed };
    let unique_set: HashSet<&str> = unique.iter().map(String::as_str).collect();

    // Keep at most `unique.len() - 1` most-recent unique items so at least one fresh card remains
    // until a full pass finishes.
    let window = unique.len() - 1;
    let mut recent_set: HashSet<&str> = HashSet::with_capacity(window);
    for entry in recent_history.iter().rev() {
        if recent_set.len() >= window {
            break;
        }
        if let Some(key) = normalize_candidate_key(entry)
            && unique_set.contains(key)
        {
            recent_set.insert(key);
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
