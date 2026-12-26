//! Unit tests for `text_atlas` LRU caching, shelf packing, fallback rasterization, NaN guards,
//! Unicode/Bidi sanitization, FNV-1a hashing, and bounded input caps.
//!
//! All deterministic atlas/LRU/shelf/fallback tests use [`TextAtlas::new_fallback_only`] so they
//! have zero GTK, GPU, display-server, filesystem, environment-variable, or system-font dependency.

use std::collections::HashSet;

use super::bitmap_fallback::rasterize_fallback_bitmap;
use super::*;

type Rgba = [u8; 4];
type GlyphRect = (u32, u32, u32, u32);

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const WHITE: Rgba = [255, 255, 255, 255];

fn rects_overlap_padded(a: GlyphRect, b: GlyphRect, pad: u32) -> bool {
    let (ax, ay, aw, ah) = a;
    let (bx, by, bw, bh) = b;
    ax < bx + bw + pad && bx < ax + aw + pad && ay < by + bh + pad && by < ay + ah + pad
}

#[test]
fn const_atlas_and_glyph_invariants() {
    const { assert!(ATLAS_WIDTH == 512 && ATLAS_HEIGHT == 512) };
    const { assert!(ATLAS_WIDTH.is_power_of_two() && ATLAS_HEIGHT.is_power_of_two()) };
    const { assert!(ATLAS_PAD_PX > 0) };
    const { assert!(MAX_GLYPH_W > 0 && MAX_GLYPH_H > 0) };
    const { assert!(MAX_GLYPH_W + ATLAS_PAD_PX * 2 <= ATLAS_WIDTH) };
    const { assert!(MAX_GLYPH_H + ATLAS_PAD_PX * 2 <= ATLAS_HEIGHT) };
    const { assert!(DEFAULT_MAX_ATLAS_ENTRIES >= 16 && DEFAULT_MAX_ATLAS_ENTRIES <= 128) };
    const { assert!(MAX_LABEL_INPUT_BYTES == 256) };
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
}

#[test]
fn fnv1a_64_matches_standard_test_vectors_and_is_order_sensitive() {
    assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    assert_ne!(fnv1a_64(b"ab"), fnv1a_64(b"ba"));
    assert_ne!(fnv1a_64("桌面".as_bytes()), fnv1a_64("面桌".as_bytes()));
    assert_eq!(fnv1a_64(b"05:42"), fnv1a_64(b"05:42"));
}

#[test]
fn clamp_finite_f32_handles_bounds_signed_zero_and_non_finite() {
    assert_eq!(clamp_finite_f32(f32::NAN, 6.0, 48.0, 12.0), 12.0);
    assert_eq!(clamp_finite_f32(f32::INFINITY, 6.0, 48.0, 12.0), 12.0);
    assert_eq!(clamp_finite_f32(f32::NEG_INFINITY, 6.0, 48.0, 12.0), 12.0);
    assert_eq!(clamp_finite_f32(-0.0, 6.0, 48.0, 12.0), 6.0);
    assert_eq!(clamp_finite_f32(f32::MIN_POSITIVE, 6.0, 48.0, 12.0), 6.0);
    assert_eq!(clamp_finite_f32(1.0e-40_f32, 6.0, 48.0, 12.0), 6.0);
    assert_eq!(clamp_finite_f32(6.0, 6.0, 48.0, 12.0), 6.0);
    assert_eq!(clamp_finite_f32(48.0, 6.0, 48.0, 12.0), 48.0);
    assert_eq!(clamp_finite_f32(5.999, 6.0, 48.0, 12.0), 6.0);
    assert_eq!(clamp_finite_f32(48.001, 6.0, 48.0, 12.0), 48.0);
    assert_eq!(clamp_finite_f32(13.5, 6.0, 48.0, 12.0), 13.5);
}

#[test]
fn sanitize_label_text_strips_all_17_canonical_bidi_chars_and_borrows_clean() {
    let clean = sanitize_label_text("05:42");
    assert!(matches!(clean, Cow::Borrowed("05:42")));

    let trimmed = sanitize_label_text("  05:42  ");
    assert!(matches!(trimmed, Cow::Borrowed("05:42")));

    for ch in CANONICAL_17_BIDI {
        let wrapped = format!("A{ch}B");
        assert_eq!(sanitize_label_text(&wrapped), "AB", "wrapped U+{:04X}", ch as u32);
        let only = ch.to_string();
        assert_eq!(sanitize_label_text(&only), "", "only U+{:04X}", ch as u32);
    }

    let mut hostile = String::from("A");
    hostile.extend(CANONICAL_17_BIDI);
    hostile.push_str("\u{0007}\nB");
    assert_eq!(sanitize_label_text(&hostile), "AB");

    let bidi_only: String = CANONICAL_17_BIDI.into_iter().collect();
    assert_eq!(sanitize_label_text(&bidi_only), "");
    assert_eq!(sanitize_label_text("\u{202E}\u{2066}\u{0007}"), "");
}

#[test]
fn sanitize_label_text_strips_c0_del_c1_controls_and_trims_unicode_whitespace() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        let wrapped = format!("X{ch}Y");
        assert_eq!(
            sanitize_label_text(&wrapped),
            "XY",
            "control U+{:04X} leaked",
            ch as u32
        );
    }
    assert_eq!(count, 65);

    // Outer Unicode whitespace around Bidi/controls is trimmed on both ends.
    assert_eq!(
        sanitize_label_text("\u{00A0}\u{2003}\u{3000}\u{202E}  label  \u{0007}\u{2028}\u{2029}"),
        "label"
    );
    assert_eq!(
        sanitize_label_text(" \t\r\n\u{000B}\u{000C}\u{0085}\u{00A0}\u{1680}\u{2003}\u{202F}\u{205F}\u{3000} "),
        ""
    );
}

#[test]
fn sanitize_label_text_preserves_adjacent_non_bidi_unicode_and_emoji() {
    for safe in [
        "Hello, World! 0123-_=+[]{}",
        "桌面・状态 — 100%",
        "日本語 / 한국어",
        "café … \u{061B}\u{061D}\u{200A}\u{2010}\u{202F}\u{205F}\u{2061}\u{206A}",
        "🎵🔥",
    ] {
        let out = sanitize_label_text(safe);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, safe);
    }
}

#[test]
fn sanitize_label_text_truncates_on_utf8_boundaries_fast_and_slow_paths() {
    let exact = "a".repeat(MAX_LABEL_INPUT_BYTES);
    let exact_out = sanitize_label_text(&exact);
    assert!(matches!(exact_out, Cow::Borrowed(_)));
    assert_eq!(exact_out.len(), MAX_LABEL_INPUT_BYTES);

    let over_ascii = "a".repeat(MAX_LABEL_INPUT_BYTES + 10);
    assert_eq!(sanitize_label_text(&over_ascii).len(), MAX_LABEL_INPUT_BYTES);

    // 255 ASCII bytes + 3-byte CJK scalar => must stop at 255 bytes.
    let mut split_cjk = "a".repeat(MAX_LABEL_INPUT_BYTES - 1);
    split_cjk.push('中');
    assert_eq!(sanitize_label_text(&split_cjk).len(), MAX_LABEL_INPUT_BYTES - 1);

    // 254 ASCII bytes + 4-byte emoji scalar => must stop at 254 bytes.
    let mut split_emoji = "b".repeat(MAX_LABEL_INPUT_BYTES - 2);
    split_emoji.push('🔥');
    assert_eq!(sanitize_label_text(&split_emoji).len(), MAX_LABEL_INPUT_BYTES - 2);

    // Slow path with mixed 1B/2B/3B/4B scalars, NULs, and Bidi chars stays bounded and trimmed.
    let mut mixed = String::new();
    for _ in 0..80 {
        mixed.push_str("A\u{202E}é\0中🔥");
    }
    let clean = sanitize_label_text(&mixed);
    assert!(matches!(clean, Cow::Owned(_)));
    assert!(!clean.contains('\0'));
    assert!(!clean.contains('\u{202E}'));
    assert!(clean.len() <= MAX_LABEL_INPUT_BYTES);
    assert!(!clean.is_empty());

    // Fast path trims trailing whitespace exposed when truncation stops before the next char
    // (matching the slow path's `out.trim()`).
    let mut fast_ws = "a".repeat(MAX_LABEL_INPUT_BYTES - 1);
    fast_ws.push_str(" 中");
    let fast_ws_clean = sanitize_label_text(&fast_ws);
    assert!(matches!(fast_ws_clean, Cow::Borrowed(_)));
    assert_eq!(fast_ws_clean.len(), MAX_LABEL_INPUT_BYTES - 1);
    assert!(!fast_ws_clean.ends_with(char::is_whitespace));

    let mut fast_multi_ws = "c".repeat(MAX_LABEL_INPUT_BYTES - 4);
    fast_multi_ws.push_str(" \u{3000}🔥");
    let fast_multi_ws_clean = sanitize_label_text(&fast_multi_ws);
    assert!(matches!(fast_multi_ws_clean, Cow::Borrowed(_)));
    assert_eq!(fast_multi_ws_clean.len(), MAX_LABEL_INPUT_BYTES - 4);
    assert!(!fast_multi_ws_clean.ends_with(char::is_whitespace));

    // Exact parity between fast path and slow path across boundary trailing whitespace.
    let mut slow_ws_parity = String::from("\u{200B}");
    slow_ws_parity.push_str(&fast_multi_ws);
    assert_eq!(fast_multi_ws_clean.as_ref(), sanitize_label_text(&slow_ws_parity).as_ref());

    // Slow path trims trailing whitespace exposed when truncation stops before the next char.
    let mut slow_ws = String::from("\u{200B}");
    slow_ws.push_str(&"a".repeat(MAX_LABEL_INPUT_BYTES - 2));
    slow_ws.push_str(" 中");
    let slow_ws_clean = sanitize_label_text(&slow_ws);
    assert_eq!(slow_ws_clean.len(), MAX_LABEL_INPUT_BYTES - 2);
    assert!(!slow_ws_clean.ends_with(' '));
}

#[test]
fn text_atlas_key_quantizes_size_clamps_scale_and_distinguishes_fields() {
    let base = TextAtlasKey::new("05:42", 12.0, false, true, 120, WHITE);
    assert_eq!(base.font_px_10, 120);
    assert_eq!(base.scale_120, 120);

    // Sanitization equivalence and rounding quantization.
    assert_eq!(
        base,
        TextAtlasKey::new("  \u{202E}05:42\0  ", 12.04, false, true, 120, WHITE)
    );
    assert_ne!(
        base,
        TextAtlasKey::new("05:42", 12.05, false, true, 120, WHITE)
    );

    // Size clamps to [6.0, 48.0] -> [60, 480], non-finite falls back to 120.
    assert_eq!(TextAtlasKey::new("A", 1.0, false, true, 120, WHITE).font_px_10, 60);
    assert_eq!(TextAtlasKey::new("A", 99.0, false, true, 120, WHITE).font_px_10, 480);
    assert_eq!(TextAtlasKey::new("A", f32::NAN, false, true, 120, WHITE).font_px_10, 120);
    assert_eq!(TextAtlasKey::new("A", f32::INFINITY, false, true, 120, WHITE).font_px_10, 120);
    assert_eq!(TextAtlasKey::new("A", f32::NEG_INFINITY, false, true, 120, WHITE).font_px_10, 120);

    // Scale clamps to >= 60.
    assert_eq!(TextAtlasKey::new("A", 12.0, false, true, 0, WHITE).scale_120, 60);
    assert_eq!(TextAtlasKey::new("A", 12.0, false, true, 59, WHITE).scale_120, 60);
    assert_eq!(TextAtlasKey::new("A", 12.0, false, true, 240, WHITE).scale_120, 240);

    // Every distinguishing field yields a distinct key in a HashSet.
    let mut keys = HashSet::new();
    keys.insert(base);
    keys.insert(TextAtlasKey::new("05:43", 12.0, false, true, 120, WHITE));
    keys.insert(TextAtlasKey::new("05:42", 13.0, false, true, 120, WHITE));
    keys.insert(TextAtlasKey::new("05:42", 12.0, true, true, 120, WHITE));
    keys.insert(TextAtlasKey::new("05:42", 12.0, false, false, 120, WHITE));
    keys.insert(TextAtlasKey::new("05:42", 12.0, false, true, 150, WHITE));
    keys.insert(TextAtlasKey::new("05:42", 12.0, false, true, 120, [255, 0, 0, 255]));
    assert_eq!(keys.len(), 7);
}

#[test]
fn text_atlas_clamps_constructor_params_and_ignores_empty_labels() {
    let mut low = TextAtlas::new_fallback_only(0, 0);
    assert!(!low.uses_pango_cairo());
    assert_eq!(low.scale_120(), 60);
    assert_eq!(low.entry_count(), 0);
    assert_eq!(low.cache_hits, 0);
    assert_eq!(low.cache_misses, 0);
    assert_eq!(low.resets, 0);
    assert!(low.take_full_clear_pending());
    assert!(!low.take_full_clear_pending());

    // Cap clamps up to 16 when max_entries < 16.
    for i in 0..20 {
        let lbl = format!("K{i:02}");
        assert!(low.get_or_rasterize(&lbl, 10.0, false, true, WHITE).is_some());
    }
    assert_eq!(low.entry_count(), 16);

    // Cap clamps down to 128 when max_entries > 128.
    let mut high = TextAtlas::new_fallback_only(120, 999);
    for i in 0..140 {
        let lbl = format!("{i}");
        assert!(high.get_or_rasterize(&lbl, 8.0, false, true, WHITE).is_some());
    }
    assert_eq!(high.entry_count(), 128);

    // Empty, whitespace-only, Bidi-only, and control-only labels return None without bumping stats.
    let mut empty_atlas = TextAtlas::new_fallback_only(120, 16);
    let bidi_only: String = CANONICAL_17_BIDI.into_iter().collect();
    for blank in ["", "   ", "\r\n\t\u{3000}", "\x00\x07\x1b\x7f", bidi_only.as_str()] {
        assert!(empty_atlas.get_or_rasterize(blank, 12.0, false, true, WHITE).is_none());
    }
    assert_eq!(empty_atlas.entry_count(), 0);
    assert_eq!(empty_atlas.cache_hits, 0);
    assert_eq!(empty_atlas.cache_misses, 0);
    assert!(empty_atlas.drain_uploads().is_empty());
}

#[test]
fn text_atlas_evicts_true_lru_not_fifo_and_updates_hit_recency() {
    let mut atlas = TextAtlas::new_fallback_only(120, 16);
    for i in 0..16 {
        let label = format!("L{i:02}");
        assert!(atlas.get_or_rasterize(&label, 10.0, false, true, WHITE).is_some());
    }
    assert_eq!(atlas.entry_count(), 16);
    assert_eq!(atlas.cache_misses, 16);
    assert_eq!(atlas.cache_hits, 0);

    // Touch L00 so it becomes most recently used; L01 is now the oldest entry.
    let _ = atlas.drain_uploads();
    assert!(atlas.get_or_rasterize("L00", 10.0, false, true, WHITE).is_some());
    assert_eq!(atlas.cache_hits, 1);
    assert!(atlas.drain_uploads().is_empty());

    // Inserting L16 must evict L01, keeping L00 resident.
    assert!(atlas.get_or_rasterize("L16", 10.0, false, true, WHITE).is_some());
    assert_eq!(atlas.entry_count(), 16);
    assert_eq!(atlas.cache_misses, 17);

    // L00 must still be a cache hit.
    assert!(atlas.get_or_rasterize("L00", 10.0, false, true, WHITE).is_some());
    assert_eq!(atlas.cache_hits, 2);
    assert_eq!(atlas.cache_misses, 17);

    // L01 must have been evicted, so requesting it triggers a miss.
    assert!(atlas.get_or_rasterize("L01", 10.0, false, true, WHITE).is_some());
    assert_eq!(atlas.cache_misses, 18);
}

#[test]
fn text_atlas_scale_change_invalidates_while_noop_scale_preserves_cache() {
    let mut atlas = TextAtlas::new_fallback_only(30, 16);
    assert_eq!(atlas.scale_120(), 60);
    assert!(atlas.take_full_clear_pending());

    let e0 = atlas
        .get_or_rasterize("FPS", 12.0, true, true, WHITE)
        .expect("first glyph");
    assert_eq!(e0.x, ATLAS_PAD_PX);
    assert_eq!(e0.y, ATLAS_PAD_PX);

    // Setting 59 clamps to 60 == current scale: must be a complete no-op.
    atlas.set_scale_120(59);
    assert_eq!(atlas.scale_120(), 60);
    assert_eq!(atlas.entry_count(), 1);
    assert_eq!(atlas.resets, 0);
    assert!(!atlas.take_full_clear_pending());

    // Changing scale clears entries, drops pending uploads, bumps resets, flags full clear.
    atlas.set_scale_120(180);
    assert_eq!(atlas.scale_120(), 180);
    assert_eq!(atlas.entry_count(), 0);
    assert_eq!(atlas.resets, 1);
    assert!(atlas.drain_uploads().is_empty());
    assert!(atlas.take_full_clear_pending());

    // Manual reset_storage restarts shelf cursor at (ATLAS_PAD_PX, ATLAS_PAD_PX).
    let _ = atlas.get_or_rasterize("AAA", 12.0, false, true, WHITE);
    let _ = atlas.get_or_rasterize("BBB", 12.0, false, true, WHITE);
    atlas.reset_storage();
    assert_eq!(atlas.entry_count(), 0);
    assert_eq!(atlas.resets, 2);
    assert!(atlas.take_full_clear_pending());
    assert!(atlas.drain_uploads().is_empty());
    let restarted = atlas
        .get_or_rasterize("CCC", 12.0, false, true, WHITE)
        .expect("restarted glyph");
    assert_eq!((restarted.x, restarted.y), (ATLAS_PAD_PX, ATLAS_PAD_PX));
}

#[test]
fn text_atlas_shelf_packing_uvs_uploads_and_full_atlas_reset() {
    let mut atlas = TextAtlas::new_fallback_only(240, 128);
    assert!(atlas.take_full_clear_pending());

    // Pack long labels at large scale (width=240, height=30) so shelves fill deterministically.
    // Two columns fit per 512px row; 15 rows fit vertically (30 entries before exhaustion).
    let mut rects: Vec<GlyphRect> = Vec::new();
    let mut saw_reset = false;
    let mut last_entry = None;
    for i in 0..35 {
        let label = format!("LONG-ATLAS-LABEL-{i:02}-ABCDEFGH");
        let entry = atlas
            .get_or_rasterize(&label, 48.0, false, true, WHITE)
            .expect("shelf glyph");
        assert!(entry.width > 0 && entry.width <= MAX_GLYPH_W);
        assert!(entry.height > 0 && entry.height <= MAX_GLYPH_H);
        assert!(entry.x + entry.width + ATLAS_PAD_PX <= ATLAS_WIDTH);
        assert!(entry.y + entry.height + ATLAS_PAD_PX <= ATLAS_HEIGHT);
        assert!((entry.u0 - entry.x as f32 / ATLAS_WIDTH as f32).abs() < 1e-6);
        assert!((entry.v0 - entry.y as f32 / ATLAS_HEIGHT as f32).abs() < 1e-6);
        assert!((entry.u1 - (entry.x + entry.width) as f32 / ATLAS_WIDTH as f32).abs() < 1e-6);
        assert!((entry.v1 - (entry.y + entry.height) as f32 / ATLAS_HEIGHT as f32).abs() < 1e-6);
        assert!(0.0 <= entry.u0 && entry.u0 < entry.u1 && entry.u1 <= 1.0);
        assert!(0.0 <= entry.v0 && entry.v0 < entry.v1 && entry.v1 <= 1.0);

        if atlas.resets > 0 {
            saw_reset = true;
            assert!(atlas.take_full_clear_pending());
            assert_eq!(atlas.entry_count(), 1);
            assert_eq!((entry.x, entry.y), (ATLAS_PAD_PX, ATLAS_PAD_PX));
            let uploads = atlas.drain_uploads();
            assert_eq!(uploads.len(), 1);
            assert_eq!(uploads[0].x, entry.x);
            assert_eq!(uploads[0].y, entry.y);
            assert_eq!(uploads[0].width, entry.width);
            assert_eq!(uploads[0].height, entry.height);
            assert_eq!(uploads[0].rgba.len(), (entry.width * entry.height * 4) as usize);
            last_entry = Some(entry);
            break;
        }

        let rect = (entry.x, entry.y, entry.width, entry.height);
        for &prev in &rects {
            assert!(
                !rects_overlap_padded(prev, rect, ATLAS_PAD_PX),
                "shelf overlap between {prev:?} and {rect:?}"
            );
        }
        rects.push(rect);
    }

    assert!(saw_reset, "expected shelf exhaustion to trigger reset_storage");
    assert!(last_entry.is_some());
}

#[test]
fn fallback_bitmap_handles_premultiplied_alpha_case_folding_empty_and_caps() {
    // Premultiplied alpha invariant for translucent color.
    let color: Rgba = [200, 100, 50, 128];
    let img = rasterize_fallback_bitmap("88%", 14.0, color);
    assert!(img.width > 0 && img.height > 0);
    assert_eq!(img.rgba.len(), (img.width * img.height * 4) as usize);
    let mut lit = 0_usize;
    let (pixels, _) = img.rgba.as_chunks::<4>();
    for px in pixels {
        if px[3] > 0 {
            lit += 1;
            assert_eq!(px[3], 128);
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
            assert_eq!(px[0], (200.0_f32 * (128.0 / 255.0)).round() as u8);
            assert_eq!(px[1], (100.0_f32 * (128.0 / 255.0)).round() as u8);
            assert_eq!(px[2], (50.0_f32 * (128.0 / 255.0)).round() as u8);
        } else {
            assert_eq!(*px, [0, 0, 0, 0]);
        }
    }
    assert!(lit > 0);

    // Fully transparent input yields zeroed RGBA buffer.
    let transparent = rasterize_fallback_bitmap("12:34", 14.0, [255, 255, 255, 0]);
    assert!(transparent.rgba.iter().all(|&b| b == 0));

    // ASCII case folding produces identical bitmaps.
    let lower = rasterize_fallback_bitmap("abcpst", 14.0, WHITE);
    let upper = rasterize_fallback_bitmap("ABCPST", 14.0, WHITE);
    assert_eq!(lower.width, upper.width);
    assert_eq!(lower.height, upper.height);
    assert_eq!(lower.rgba, upper.rgba);

    // Empty string returns minimum safe 2px width and blank buffer.
    let empty = rasterize_fallback_bitmap("", 7.0, WHITE);
    assert_eq!(empty.width, 2);
    assert_eq!(empty.height, 9);
    assert!(empty.rgba.iter().all(|&b| b == 0));

    // Extreme string length and non-finite/huge pixel size stay strictly bounded.
    let huge = "8".repeat(80);
    let capped = rasterize_fallback_bitmap(&huge, f32::INFINITY, WHITE);
    assert!(capped.width <= MAX_GLYPH_W);
    assert!(capped.height <= MAX_GLYPH_H);
    assert_eq!(capped.rgba.len(), (capped.width * capped.height * 4) as usize);

    let mut max_scale = TextAtlas::new_fallback_only(u32::MAX, 16);
    let entry = max_scale
        .get_or_rasterize(&huge, 48.0, false, true, WHITE)
        .expect("u32::MAX scale clamps safely");
    assert!(entry.width <= MAX_GLYPH_W);
    assert!(entry.height <= MAX_GLYPH_H);
}

#[test]
fn text_atlas_caches_stationary_labels_and_evicts_cleanly_at_lru_cap() {
    let mut atlas = TextAtlas::new(150, 16);
    let color: Rgba = [237, 248, 248, 255];
    let e1 = atlas
        .get_or_rasterize("05:42", 13.0, true, true, color)
        .expect("rasterize clock");
    assert!(e1.width > 0 && e1.height > 0);
    assert!(e1.x + e1.width <= ATLAS_WIDTH && e1.y + e1.height <= ATLAS_HEIGHT);
    assert_eq!(atlas.cache_misses, 1);
    assert_eq!(atlas.cache_hits, 0);

    let _ = atlas.drain_uploads();
    let e1_again = atlas
        .get_or_rasterize("05:42", 13.0, true, true, color)
        .expect("cached clock");
    assert_eq!(e1_again.x, e1.x);
    assert_eq!(e1_again.y, e1.y);
    assert_eq!(atlas.cache_hits, 1);
    assert!(atlas.drain_uploads().is_empty());

    for i in 0..40 {
        let label = format!("{i:02}%");
        let entry = atlas
            .get_or_rasterize(&label, 11.0, false, true, color)
            .expect("rasterize pct");
        assert!(entry.x + entry.width <= ATLAS_WIDTH);
        assert!(entry.y + entry.height <= ATLAS_HEIGHT);
    }
    assert!(atlas.entry_count() <= 16);

    atlas.set_scale_120(240);
    assert_eq!(atlas.entry_count(), 0);
    assert!(atlas.take_full_clear_pending());
}

#[test]
fn non_finite_font_sizes_fall_back_safely_without_zero_scale_glyphs() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let key = TextAtlasKey::new("99%", bad, false, true, 120, WHITE);
        assert_eq!(key.font_px_10, 120);

        let mut fb = TextAtlas::new_fallback_only(120, 16);
        let fb_entry = fb
            .get_or_rasterize("99%", bad, false, true, WHITE)
            .expect("fallback handles non-finite size");
        assert!(fb_entry.width > 0 && fb_entry.height > 0);
        let uploads = fb.drain_uploads();
        assert_eq!(uploads.len(), 1);
        assert!(uploads[0].rgba.iter().any(|&b| b > 0));

        let mut live = TextAtlas::new(120, 16);
        let live_entry = live
            .get_or_rasterize("99%", bad, false, true, WHITE)
            .expect("live atlas handles non-finite size");
        assert!(live_entry.width > 0 && live_entry.height > 0);
    }
}

#[test]
fn overlong_and_nul_bearing_labels_are_bounded_on_utf8_boundaries() {
    let mut raw = String::new();
    for _ in 0..200 {
        raw.push_str("桌面\0A");
    }
    let clean = sanitize_label_text(&raw);
    assert!(!clean.contains('\0'));
    assert!(clean.len() <= MAX_LABEL_INPUT_BYTES);
    assert!(!clean.is_empty());

    let mut atlas = TextAtlas::new(120, 16);
    let entry = atlas
        .get_or_rasterize(&raw, 12.0, false, false, [240, 240, 240, 255])
        .expect("overlong label rasterizes cleanly");
    assert!(entry.width <= MAX_GLYPH_W);
    assert!(entry.height <= MAX_GLYPH_H);
}
