//! Deterministic bilingual token search and ranking over [`super::EMOJI_TABLE`].
//!
//! - **What this file owns**: [`search_emojis`] and its private scoring helpers.
//! - **Explicitly does NOT own**: Catalog entries (`catalog_*.rs`), category metadata (`mod.rs`),
//!   or clipboard/UI presentation.
//! - **Ranking invariants**: Exact glyph match (`is_exact = true`, score `1000`) always strictly
//!   outranks every non-exact single- or multi-token match regardless of summed score, without
//!   clamping relative ordering among multi-token matches. Token scores follow Chinese name
//!   (`320..=440`), English name (`300..=420`), keyword tokens (`160..=280`), and category hints
//!   (`80..=140`). Multi-token queries use strict AND semantics; ties break deterministically by
//!   original table index.

use std::cmp::Ordering;

use super::{EMOJI_TABLE, EmojiEntry};

/// Search [`EMOJI_TABLE`] across bilingual names, keywords, category hints, and exact glyph.
/// Zero heap allocation for the catalog; returns at most `limit` borrowed `&'static` entries.
pub fn search_emojis(query: &str, limit: usize) -> Vec<&'static EmojiEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return EMOJI_TABLE.iter().take(limit).collect();
    }

    let trimmed_lower = trimmed.to_lowercase();
    let exact_match = EMOJI_TABLE
        .iter()
        .enumerate()
        .find(|(_, entry)| entry.glyph.to_lowercase() == trimmed_lower);

    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return EMOJI_TABLE.iter().take(limit).collect();
    }

    let mut scored: Vec<(bool, u32, usize, &'static EmojiEntry)> = Vec::new();
    if let Some((exact_idx, exact_entry)) = exact_match {
        scored.push((true, 1000, exact_idx, exact_entry));
    }
    for (idx, entry) in EMOJI_TABLE.iter().enumerate() {
        if exact_match.is_some_and(|(exact_idx, _)| exact_idx == idx) {
            continue;
        }
        let mut total = 0_u32;
        let mut matched_all = true;
        for tok in &tokens {
            let best = score_entry_token(entry, tok);
            if best == 0 {
                matched_all = false;
                break;
            }
            total = total.saturating_add(best);
        }
        if matched_all {
            scored.push((false, total, idx, entry));
        }
    }

    scored.sort_by(|a, b| cmp_ranked((a.0, a.1, a.2), (b.0, b.1, b.2)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, entry)| entry)
        .collect()
}

/// Rank `(is_exact, score, table_idx)` descending by `(is_exact, score)`, ascending by `table_idx`.
pub(super) fn cmp_ranked(a: (bool, u32, usize), b: (bool, u32, usize)) -> Ordering {
    b.0.cmp(&a.0)
        .then_with(|| b.1.cmp(&a.1))
        .then_with(|| a.2.cmp(&b.2))
}

pub(super) fn score_entry_token(entry: &EmojiEntry, tok_lower: &str) -> u32 {
    if entry.glyph.to_lowercase() == tok_lower {
        return 1000;
    }
    let zh_score = score_field(entry.name_zh, tok_lower, 320);
    let en_score = score_field(entry.name_en, tok_lower, 300);
    let kw_score = score_keywords(entry.keywords, tok_lower);
    let cat_score = score_keywords(entry.category.search_hint(), tok_lower) / 2;
    zh_score.max(en_score).max(kw_score).max(cat_score)
}

fn score_field(field: &str, tok_lower: &str, base: u32) -> u32 {
    let low = field.to_lowercase();
    if low == tok_lower {
        base + 120
    } else if low.starts_with(tok_lower) {
        base + 60
    } else if low.contains(tok_lower) {
        base
    } else {
        0
    }
}

fn score_keywords(keywords: &str, tok_lower: &str) -> u32 {
    let mut best = 0_u32;
    for kw in keywords.split_whitespace() {
        let low = kw.to_lowercase();
        let s = if low == tok_lower {
            280
        } else if low.starts_with(tok_lower) {
            220
        } else if low.contains(tok_lower) {
            160
        } else {
            0
        };
        if s > best {
            best = s;
        }
    }
    best
}
