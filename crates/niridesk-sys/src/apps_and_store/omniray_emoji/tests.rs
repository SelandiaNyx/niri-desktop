//! Unit tests for the split `omniray_emoji` catalog and deterministic ranking invariants.
//!
//! - **What this file owns**: Compile-time catalog invariants, flattened block order/counts,
//!   glyph uniqueness, metadata & control/Bidi hygiene, category metadata checks, score hierarchy,
//!   multi-token AND semantics, case-insensitivity, Unicode whitespace/folding/hostile-input
//!   hardening, and `limit` edge cases.
//! - **Explicitly does NOT own**: Integration tests against Omni-Ray UI or clipboard helpers.

use std::collections::HashSet;

use super::search::score_entry_token;
use super::{EMOJI_TABLE, EmojiCategory, EmojiEntry, e, search_emojis};

/// `(category, expected_contiguous_count)` slice specification matching `catalog_*.rs`.
type CategoryBlock = (EmojiCategory, usize);

/// Compact `(glyph, token, expected_score)` scoring assertion tuple.
type ScoreCase = (&'static str, &'static str, u32);

/// All 9 emoji catalog categories in canonical flattened table order.
const ALL_CATEGORIES: [EmojiCategory; 9] = [
    EmojiCategory::Smileys,
    EmojiCategory::Hands,
    EmojiCategory::Hearts,
    EmojiCategory::Nature,
    EmojiCategory::Objects,
    EmojiCategory::Arrows,
    EmojiCategory::Symbols,
    EmojiCategory::MathUi,
    EmojiCategory::Kaomoji,
];

/// Canonical contiguous block counts in `EMOJI_TABLE`.
const EXPECTED_BLOCKS: [CategoryBlock; 9] = [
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

/// All 17 canonical Bidi / zero-width / BOM invisible formatting characters audited repo-wide.
const CANONICAL_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// ASCII control characters used to probe query sanitization and table hygiene.
const ASCII_CONTROL_CHARS: [char; 10] = [
    '\0', '\x07', '\x08', '\t', '\n', '\x0B', '\x0C', '\r', '\x1B', '\x7F',
];

/// Unicode whitespace characters beyond plain ASCII `' '`.
const UNICODE_WHITESPACE: [char; 5] = ['\u{0085}', '\u{00A0}', '\u{2003}', '\u{2009}', '\u{3000}'];

// Compile-time invariants over catalog counts and `const fn e(...)` constructor.
const _: () = {
    assert!(ALL_CATEGORIES.len() == 9);
    assert!(EXPECTED_BLOCKS.len() == 9);
    assert!(CANONICAL_BIDI_CHARS.len() == 17);

    let mut total = 0_usize;
    let mut i = 0;
    while i < EXPECTED_BLOCKS.len() {
        assert!(EXPECTED_BLOCKS[i].1 > 0);
        total += EXPECTED_BLOCKS[i].1;
        assert!(!ALL_CATEGORIES[i].label_zh().is_empty());
        assert!(!ALL_CATEGORIES[i].label_en().is_empty());
        assert!(!ALL_CATEGORIES[i].search_hint().is_empty());
        i += 1;
    }
    assert!(total == 382);

    let sample: EmojiEntry = e("🔥", "火焰", "Fire", EmojiCategory::Nature, "hot");
    assert!(sample.glyph.len() == 4);
    assert!(!sample.name_zh.is_empty());
    assert!(!sample.name_en.is_empty());
    assert!(!sample.keywords.is_empty());
};

fn has_cjk(text: &str) -> bool {
    text.chars().any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch))
}

fn has_control_or_bidi(text: &str) -> bool {
    text.chars()
        .any(|ch| ch.is_control() || CANONICAL_BIDI_CHARS.contains(&ch))
}

fn has_control_or_non_zwj_bidi(text: &str) -> bool {
    text.chars()
        .any(|ch| ch.is_control() || (ch != '\u{200D}' && CANONICAL_BIDI_CHARS.contains(&ch)))
}

fn find_entry(glyph: &str) -> EmojiEntry {
    match EMOJI_TABLE.iter().find(|entry| entry.glyph == glyph).copied() {
        Some(entry) => entry,
        None => panic!("expected glyph {glyph:?} in EMOJI_TABLE"),
    }
}

#[test]
fn omniray_emoji_flattened_catalog_preserves_counts_order_and_uniqueness() {
    let expected_total: usize = EXPECTED_BLOCKS.iter().map(|(_, n)| n).sum();
    assert_eq!(EMOJI_TABLE.len(), expected_total);

    let mut offset = 0;
    for (category, count) in EXPECTED_BLOCKS {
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
fn omniray_emoji_catalog_fields_respect_hygiene_and_locale_boundaries() {
    for cat in ALL_CATEGORIES {
        let zh = cat.label_zh();
        let en = cat.label_en();
        let hint = cat.search_hint();

        assert_eq!(zh.trim(), zh, "untrimmed label_zh for {cat:?}");
        assert_eq!(en.trim(), en, "untrimmed label_en for {cat:?}");
        assert_eq!(hint.trim(), hint, "untrimmed search_hint for {cat:?}");
        assert!(!has_control_or_bidi(zh), "control/bidi in label_zh for {cat:?}");
        assert!(!has_control_or_bidi(en), "control/bidi in label_en for {cat:?}");
        assert!(!has_control_or_bidi(hint), "control/bidi in search_hint for {cat:?}");
        assert!(has_cjk(zh), "label_zh missing CJK for {cat:?}: {zh:?}");
        assert!(
            !zh.chars().any(|c| c.is_ascii_alphabetic()),
            "label_zh leaked ASCII letters for {cat:?}: {zh:?}"
        );
        assert!(
            en.chars().any(|c| c.is_ascii_alphabetic()),
            "label_en missing ASCII letters for {cat:?}: {en:?}"
        );
        assert!(!has_cjk(en), "label_en leaked CJK for {cat:?}: {en:?}");
    }

    for entry in EMOJI_TABLE {
        for (field, val) in [
            ("glyph", entry.glyph),
            ("name_zh", entry.name_zh),
            ("name_en", entry.name_en),
            ("keywords", entry.keywords),
        ] {
            assert!(!val.trim().is_empty(), "empty {field} for {}", entry.glyph);
            assert_eq!(val.trim(), val, "outer whitespace in {field} for {:?}", entry.glyph);
            // Multi-codepoint ZWJ emoji sequences (e.g. `🧑‍💻`, `❤️‍🔥`) legitimately contain U+200D.
            let bad = if field == "glyph" {
                has_control_or_non_zwj_bidi(val)
            } else {
                has_control_or_bidi(val)
            };
            assert!(
                !bad,
                "control/bidi char in {field} for {:?}",
                entry.glyph
            );
        }
        assert!(
            has_cjk(entry.name_zh),
            "name_zh missing CJK for {:?}: {:?}",
            entry.glyph,
            entry.name_zh
        );
        assert!(
            !has_cjk(entry.name_en),
            "name_en leaked CJK for {:?}: {:?}",
            entry.glyph,
            entry.name_en
        );
        assert!(
            !entry.name_zh.chars().any(|c| c.is_ascii_alphabetic()),
            "name_zh leaked ASCII letters for {:?}: {:?}",
            entry.glyph,
            entry.name_zh
        );
    }

    let wink = find_entry("(｡•̀ᴗ-)✧");
    assert_eq!(wink.name_zh, "眨眼");
    assert!(wink.name_en.to_lowercase().contains("wink"));
    assert!(wink.keywords.to_lowercase().contains("wink"));
}

#[test]
fn omniray_emoji_search_ranking_hierarchy_and_case_insensitivity() {
    let cases: [ScoreCase; 12] = [
        ("🔥", "🔥", 1000),
        ("🔥", "火焰", 440),
        ("🔥", "fire", 420),
        ("🔥", "火", 380),
        ("🔥", "fir", 360),
        ("🔥", "焰", 320),
        ("🔥", "ir", 300),
        ("🔥", "hot", 280),
        ("🔥", "stre", 220),
        ("🔥", "treak", 160),
        ("🔥", "nature", 140),
        ("🔥", "zzzz_no_match", 0),
    ];
    for (glyph, tok, expected) in cases {
        let entry = find_entry(glyph);
        assert_eq!(
            score_entry_token(&entry, tok),
            expected,
            "score mismatch for glyph={glyph:?} tok={tok:?}"
        );
    }

    // Category hint prefix & substring scores divide keyword scores (220/2 = 110, 160/2 = 80).
    let fire = find_entry("🔥");
    assert_eq!(score_entry_token(&fire, "weath"), 110);
    assert_eq!(score_entry_token(&fire, "eath"), 80);

    // Direct `score_entry_token` with empty token hits `starts_with("")` on `name_zh` (380);
    // `search_emojis` filters empty tokens before calling `score_entry_token`.
    assert_eq!(score_entry_token(&fire, ""), 380);

    // Case-insensitive query returns the exact same top match.
    for variant in ["FIRE", "FiRe", "  fIrE  "] {
        let res = search_emojis(variant, 5);
        assert_eq!(res.first().map(|e| e.glyph), Some("🔥"));
    }

    // Single-token exact glyphs without whitespace always score 1000 and rank first.
    for exact_glyph in ["😀", "🦀", "❤️‍🔥", "→", "✅", "∑", "(=^･ω･^=)", "ಠ_ಠ"] {
        let res = search_emojis(exact_glyph, 5);
        assert_eq!(
            res.first().map(|e| e.glyph),
            Some(exact_glyph),
            "exact glyph {exact_glyph:?} did not rank first"
        );
    }
}

#[test]
fn omniray_emoji_search_multi_token_duplicate_tokens_and_limits() {
    // Whitespace-only (ASCII + Unicode) query acts like empty query and keeps catalog order.
    let mut blank_query = String::from("  \t\r\n");
    for ws in UNICODE_WHITESPACE {
        blank_query.push(ws);
    }
    for blank in ["", "   \t  ", blank_query.as_str()] {
        let res = search_emojis(blank, 4);
        assert_eq!(
            res.iter().map(|e| e.glyph).collect::<Vec<_>>(),
            vec!["😀", "😃", "😄", "😁"]
        );
    }

    // Limit bounds: 0, 1, exact table length, overflow above table length, and `usize::MAX`.
    assert!(search_emojis("", 0).is_empty());
    assert!(search_emojis("fire", 0).is_empty());
    assert_eq!(search_emojis("", 1).len(), 1);
    assert_eq!(search_emojis("", EMOJI_TABLE.len()).len(), EMOJI_TABLE.len());
    assert_eq!(
        search_emojis("", EMOJI_TABLE.len() + 50).len(),
        EMOJI_TABLE.len()
    );
    assert_eq!(search_emojis("", usize::MAX).len(), EMOJI_TABLE.len());

    // Strict AND semantics across tokens: one unmatched token drops everything.
    assert!(search_emojis("fire definitely_missing_token_xyz", 20).is_empty());

    // Order-independent multi-token query returns the same top match.
    let fwd = search_emojis("green check", 10);
    let rev = search_emojis("check green", 10);
    assert_eq!(fwd.first().map(|e| e.glyph), Some("✅"));
    assert_eq!(rev.first().map(|e| e.glyph), Some("✅"));

    // Duplicate tokens still enforce strict AND and remain deterministic.
    let dup = search_emojis("fire fire", 5);
    assert_eq!(dup.first().map(|e| e.glyph), Some("🔥"));

    // Multi-token query separated by Unicode whitespace still tokenizes properly.
    let uni_multi = search_emojis("green\u{3000}check\u{00A0}done", 5);
    assert_eq!(uni_multi.first().map(|e| e.glyph), Some("✅"));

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

#[test]
fn omniray_emoji_search_survives_bidi_control_case_expansion_and_long_queries() {
    // All 17 canonical Bidi / zero-width / BOM chars alone and attached to a valid token.
    for bidi in CANONICAL_BIDI_CHARS {
        let solo = bidi.to_string();
        let solo_res = search_emojis(&solo, 5);
        // Zero-width/format chars are not stripped, so non-whitespace Bidi yields no match
        // (and must never panic).
        if !bidi.is_whitespace() {
            assert!(
                solo_res.is_empty(),
                "unexpected match for bidi char U+{:04X}: {solo_res:?}",
                bidi as u32
            );
        }
        let attached = format!("{bidi}fire{bidi}");
        assert!(
            search_emojis(&attached, 5).is_empty(),
            "unexpected match for bidi-wrapped token U+{:04X}",
            bidi as u32
        );
    }

    // ASCII control chars must never panic; whitespace controls split cleanly.
    for ctrl in ASCII_CONTROL_CHARS {
        let q = format!("{ctrl}fire{ctrl}");
        let res = search_emojis(&q, 5);
        if ctrl.is_whitespace() {
            assert_eq!(res.first().map(|e| e.glyph), Some("🔥"));
        } else {
            assert!(res.is_empty());
        }
    }

    // Unicode case-folding expansion (`İ` -> `i\u{0307}`, `ß`, Kelvin `K` -> `k`) never panics.
    for tricky in ["İ", "İSTANBUL", "ß", "Kiss", "\u{FB01}re"] {
        let _ = search_emojis(tricky, 5);
    }

    // Oversized malformed queries and many repeated tokens finish deterministically without panic.
    let long_miss = "x".repeat(4096);
    assert!(search_emojis(&long_miss, 10).is_empty());
    let many_tokens = vec!["fire"; 64].join(" ");
    assert_eq!(search_emojis(&many_tokens, 3).first().map(|e| e.glyph), Some("🔥"));
    let poisoned_tail = format!("{} no_such_token", vec!["fire"; 32].join(" "));
    assert!(search_emojis(&poisoned_tail, 10).is_empty());

    // Exact kaomoji containing internal spaces must hit exact-glyph score 1000 (case-insensitive)
    // and rank first even when whitespace splitting would otherwise break the token.
    let space_kaomoji: Vec<&'static str> = EMOJI_TABLE
        .iter()
        .filter(|entry| entry.glyph.chars().any(char::is_whitespace))
        .map(|entry| entry.glyph)
        .collect();
    assert_eq!(space_kaomoji.len(), 6);
    for glyph in space_kaomoji {
        let entry = find_entry(glyph);
        assert_eq!(score_entry_token(&entry, &glyph.to_lowercase()), 1000);
        let res = search_emojis(glyph, 5);
        assert_eq!(
            res.first().map(|e| e.glyph),
            Some(glyph),
            "space-containing glyph {glyph:?} did not rank first"
        );
        let padded_lower = format!("  {}  ", glyph.to_lowercase());
        assert_eq!(
            search_emojis(&padded_lower, 5).first().map(|e| e.glyph),
            Some(glyph),
            "trimmed lowercase glyph {padded_lower:?} did not rank first"
        );
    }
    assert_eq!(
        search_emojis("(－_－) ZZZ", 5).first().map(|e| e.glyph),
        Some("(－_－) zzZ")
    );
}
