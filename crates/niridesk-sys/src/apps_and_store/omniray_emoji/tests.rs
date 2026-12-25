//! Unit tests for the split `omniray_emoji` catalog and deterministic ranking invariants.
//!
//! - **What this file owns**: Regression checks for flattened catalog order/counts, glyph
//!   uniqueness, score hierarchy, multi-token AND semantics, case-insensitivity, and `limit`
//!   edge cases.
//! - **Explicitly does NOT own**: Integration tests against Omni-Ray UI or clipboard helpers.

use std::collections::HashSet;

use super::search::score_entry_token;
use super::{EMOJI_TABLE, EmojiCategory, search_emojis};

#[test]
fn omniray_emoji_flattened_catalog_preserves_counts_order_and_uniqueness() {
    let expected_blocks = [
        (EmojiCategory::Smileys, 84),
        (EmojiCategory::Hands, 44),
        (EmojiCategory::Hearts, 26),
        (EmojiCategory::Nature, 48),
        (EmojiCategory::Objects, 52),
        (EmojiCategory::Arrows, 30),
        (EmojiCategory::Symbols, 34),
        (EmojiCategory::MathUi, 36),
        (EmojiCategory::Kaomoji, 28),
    ];

    let expected_total: usize = expected_blocks.iter().map(|(_, n)| n).sum();
    assert_eq!(EMOJI_TABLE.len(), expected_total);

    let mut offset = 0;
    for (category, count) in expected_blocks {
        let slice = &EMOJI_TABLE[offset..offset + count];
        assert!(
            slice.iter().all(|entry| entry.category == category),
            "expected contiguous block of {count} entries for {category:?} at offset {offset}"
        );
        offset += count;
    }

    let mut seen = HashSet::with_capacity(EMOJI_TABLE.len());
    for entry in EMOJI_TABLE {
        assert!(
            seen.insert(entry.glyph),
            "duplicate glyph detected in EMOJI_TABLE: {}",
            entry.glyph
        );
    }

    assert_eq!(EMOJI_TABLE.first().map(|e| e.glyph), Some("😀"));
    assert_eq!(EMOJI_TABLE.last().map(|e| e.glyph), Some("(ﾉ´ヮ`)ﾉ*: ･ﾟ✧"));
}

#[test]
fn omniray_emoji_search_ranking_hierarchy_and_case_insensitivity() {
    let fire = EMOJI_TABLE.iter().find(|e| e.glyph == "🔥").copied();
    let fire = match fire {
        Some(entry) => entry,
        None => panic!("expected fire entry in EMOJI_TABLE"),
    };

    assert_eq!(score_entry_token(&fire, "🔥"), 1000);
    assert_eq!(score_entry_token(&fire, "火焰"), 440);
    assert_eq!(score_entry_token(&fire, "fire"), 420);
    assert_eq!(score_entry_token(&fire, "火"), 380);
    assert_eq!(score_entry_token(&fire, "fir"), 360);
    assert_eq!(score_entry_token(&fire, "焰"), 320);
    assert_eq!(score_entry_token(&fire, "ir"), 300);
    assert_eq!(score_entry_token(&fire, "hot"), 280);
    assert_eq!(score_entry_token(&fire, "stre"), 220);
    assert_eq!(score_entry_token(&fire, "treak"), 160);
    assert_eq!(score_entry_token(&fire, "nature"), 140);
    assert_eq!(score_entry_token(&fire, "zzzz_no_match"), 0);

    // Case-insensitive query returns the exact same top match.
    let upper = search_emojis("FIRE", 5);
    assert_eq!(upper.first().map(|e| e.glyph), Some("🔥"));
}

#[test]
fn omniray_emoji_search_multi_token_and_limits_are_deterministic() {
    // Whitespace-only query acts like empty query and keeps original catalog order.
    let blank = search_emojis("   \t  ", 4);
    assert_eq!(
        blank.iter().map(|e| e.glyph).collect::<Vec<_>>(),
        vec!["😀", "😃", "😄", "😁"]
    );

    // Limit larger than table returns the full table without panicking.
    assert_eq!(search_emojis("", EMOJI_TABLE.len() + 50).len(), EMOJI_TABLE.len());
    assert!(search_emojis("fire", 0).is_empty());

    // Strict AND semantics across tokens: one unmatched token drops everything.
    assert!(search_emojis("fire definitely_missing_token_xyz", 20).is_empty());

    // Tie-breaking preserves original EMOJI_TABLE order for identical scores.
    let tied = search_emojis("kiss", 20);
    let ranked: Vec<(u32, usize)> = tied
        .iter()
        .filter_map(|e| {
            let idx = EMOJI_TABLE.iter().position(|item| item.glyph == e.glyph)?;
            Some((score_entry_token(e, "kiss"), idx))
        })
        .collect();
    assert!(ranked.iter().filter(|(s, _)| *s == 360).count() >= 3);
    assert!(
        ranked
            .windows(2)
            .all(|w| w[0].0 > w[1].0 || (w[0].0 == w[1].0 && w[0].1 < w[1].1))
    );
}
