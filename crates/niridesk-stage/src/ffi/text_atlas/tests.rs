//! Unit tests for `text_atlas` LRU caching, fallback rasterization, NaN guards, and input caps.

use super::*;

#[test]
fn text_atlas_caches_stationary_labels_and_evicts_cleanly_at_lru_cap() {
    let mut atlas = TextAtlas::new(150, 16);
    let color = [237, 248, 248, 255];
    let e1 = atlas
        .get_or_rasterize("05:42", 13.0, true, true, color)
        .expect("rasterize clock");
    assert!(e1.width > 0 && e1.height > 0);
    assert!(e1.x + e1.width <= ATLAS_WIDTH && e1.y + e1.height <= ATLAS_HEIGHT);
    assert_eq!(atlas.cache_misses, 1);
    assert_eq!(atlas.cache_hits, 0);

    // Second lookup hits LRU cache with zero new uploads.
    let _ = atlas.drain_uploads();
    let e1_again = atlas
        .get_or_rasterize("05:42", 13.0, true, true, color)
        .expect("cached clock");
    assert_eq!(e1_again.x, e1.x);
    assert_eq!(e1_again.y, e1.y);
    assert_eq!(atlas.cache_hits, 1);
    assert!(atlas.drain_uploads().is_empty());

    // Fill beyond 16 entries and verify strict cap & zero OOB.
    for i in 0..40 {
        let label = format!("{i:02}%");
        let entry = atlas
            .get_or_rasterize(&label, 11.0, false, true, color)
            .expect("rasterize pct");
        assert!(entry.x + entry.width <= ATLAS_WIDTH);
        assert!(entry.y + entry.height <= ATLAS_HEIGHT);
    }
    assert!(atlas.entry_count() <= 16);

    // Fractional DPI scale change invalidates cleanly.
    atlas.set_scale_120(240);
    assert_eq!(atlas.entry_count(), 0);
    assert!(atlas.take_full_clear_pending());
}

#[test]
fn fallback_bitmap_atlas_degrades_gracefully_without_pango() {
    let mut atlas = TextAtlas::new_fallback_only(120, 32);
    assert!(!atlas.uses_pango_cairo());
    let entry = atlas
        .get_or_rasterize("12:30", 14.0, true, true, [255, 255, 255, 255])
        .expect("fallback bitmap rasterization");
    assert!(entry.width >= 20 && entry.height >= 8);
    let uploads = atlas.drain_uploads();
    assert_eq!(uploads.len(), 1);
    assert!(uploads[0].rgba.iter().any(|&b| b > 0));
}

#[test]
fn non_finite_font_sizes_fall_back_safely_without_zero_scale_glyphs() {
    let color = [255, 255, 255, 255];
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let key = TextAtlasKey::new("99%", bad, false, true, 120, color);
        assert_eq!(key.font_px_10, 120);

        let mut fb = TextAtlas::new_fallback_only(120, 16);
        let fb_entry = fb
            .get_or_rasterize("99%", bad, false, true, color)
            .expect("fallback handles non-finite size");
        assert!(fb_entry.width > 0 && fb_entry.height > 0);
        let uploads = fb.drain_uploads();
        assert_eq!(uploads.len(), 1);
        assert!(uploads[0].rgba.iter().any(|&b| b > 0));

        let mut live = TextAtlas::new(120, 16);
        let live_entry = live
            .get_or_rasterize("99%", bad, false, true, color)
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

#[test]
fn bidi_and_control_chars_are_stripped_from_atlas_labels() {
    let hostile = "A\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0007}\nB";
    assert_eq!(sanitize_label_text(hostile), "AB");
    assert_eq!(sanitize_label_text("\u{202E}\u{2066}\u{0007}"), "");
}
