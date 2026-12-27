//! Unit tests for `wallpapers::gallery` filter chips, inspector fit hints,
//! playlist/alignment state contracts, and preview-image fallback behavior.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{UiLocale as DesignLocale, contains_cjk, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AspectCategory, WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperResolution,
    WallpaperSource, WallpaperStateFile, resolve_effective_fit_mode,
};
use serde_json::{Value, json};

use super::super::fit_mode_label;
use super::tile_widget::{FilterChip, format_inspector_fit_hint};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` scalar values.
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_c1_controls() -> impl Iterator<Item = char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
}

type AspectHintCase = (Option<(u32, u32)>, WallpaperFitMode, bool);

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID and monotonic sequence counter.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("niridesk-gallery-test-{tag}-{pid}-{seq}"));
        fs::create_dir_all(&path).expect("create isolated temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn has_control_bidi_or_unicode_ws(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_control()
            || ALL_17_BIDI_CHARS.contains(&c)
            || ALL_18_UNICODE_WS.contains(&c)
            || all_65_c0_c1_controls().any(|ctrl| ctrl == c)
    })
}

fn make_wallpaper_item(
    id: &str,
    title: &str,
    kind: WallpaperKind,
    media: &str,
    preview: Option<&str>,
) -> WallpaperItem {
    WallpaperItem {
        id: id.into(),
        workshop_id: None,
        title: title.into(),
        kind,
        source: WallpaperSource::Local,
        canonical_key: media.into(),
        project_dir: None,
        media_path: PathBuf::from(media),
        preview_path: preview.map(PathBuf::from),
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((3840, 2160)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".into(),
        favorite: false,
        file_size_bytes: 1024,
        modified_unix_secs: 0,
    }
}

#[test]
fn filter_chip_playlist_only_matches_curated_items() {
    let mut st = WallpaperStateFile::default();
    st.toggle_playlist_item("/virtual/b.png", "preview");
    let items = vec![
        make_wallpaper_item("a", "A", WallpaperKind::Video, "/virtual/a.mp4", None),
        make_wallpaper_item("b", "B", WallpaperKind::Image, "/virtual/b.png", None),
    ];
    let matched: Vec<_> = items
        .into_iter()
        .filter(|it| st.is_in_playlist(&it.canonical_key))
        .collect();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].id, "b");
}

#[test]
fn filter_chip_labels_pass_single_language_copy_validation() {
    for loc in UiLocale::ALL {
        let d_loc = to_design_locale(loc);
        for chip in FilterChip::ALL {
            let lbl = chip.label(loc);
            assert!(!lbl.is_empty());
            assert!(!has_control_bidi_or_unicode_ws(lbl));
            assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()));
            match loc {
                UiLocale::ZhCn => assert!(contains_cjk(lbl)),
                UiLocale::EnUs => {
                    assert!(!contains_cjk(lbl));
                    assert!(lbl.chars().all(|c| c.is_ascii_alphabetic() || c == ' '));
                }
            }
        }
    }
}

#[test]
fn filter_chip_dropdown_excludes_favorites_and_keeps_unique_labels() {
    const {
        assert!(FilterChip::ALL.len() == 8);
        assert!(FilterChip::DROPDOWN.len() == 7);
    }

    assert!(!FilterChip::DROPDOWN.contains(&FilterChip::FavoritesOnly));
    for chip in FilterChip::ALL {
        if chip == FilterChip::FavoritesOnly {
            continue;
        }
        let count = FilterChip::DROPDOWN.iter().filter(|&&c| c == chip).count();
        assert_eq!(count, 1, "expected {chip:?} exactly once in DROPDOWN");
    }

    for loc in UiLocale::ALL {
        let labels_all: HashSet<&str> = FilterChip::ALL.iter().map(|c| c.label(loc)).collect();
        assert_eq!(labels_all.len(), FilterChip::ALL.len());

        let labels_dd: HashSet<&str> = FilterChip::DROPDOWN.iter().map(|c| c.label(loc)).collect();
        assert_eq!(labels_dd.len(), FilterChip::DROPDOWN.len());
    }
}

#[test]
fn format_inspector_fit_hint_covers_full_mode_matrix_single_language() {
    for loc in UiLocale::ALL {
        let d_loc = to_design_locale(loc);
        for requested in WallpaperFitMode::ALL {
            for effective in WallpaperFitMode::ALL {
                let hint = format_inspector_fit_hint(requested, effective, loc);
                assert!(!hint.is_empty());
                assert!(!has_control_bidi_or_unicode_ws(&hint));
                assert_eq!(
                    validate_single_language_copy(d_loc, &hint),
                    Ok(()),
                    "hint copy violation for ({requested:?}, {effective:?}, {loc:?}): {hint:?}"
                );
                assert!(hint.contains(fit_mode_label(effective, loc)));

                match loc {
                    UiLocale::ZhCn => {
                        assert!(hint.starts_with("当前生效："));
                        assert!(!hint.contains("Active:"));
                    }
                    UiLocale::EnUs => {
                        assert!(hint.starts_with("Active: "));
                        assert!(!hint.contains("当前生效"));
                    }
                }

                let is_auto_resolved = requested == WallpaperFitMode::Auto
                    && matches!(effective, WallpaperFitMode::Contain | WallpaperFitMode::Cover);
                assert_eq!(hint.contains('→'), is_auto_resolved);
                if is_auto_resolved {
                    assert!(hint.contains(fit_mode_label(WallpaperFitMode::Auto, loc)));
                }
            }
        }

        // Explicit non-Auto requests with the same effective mode produce identical hints.
        for effective in WallpaperFitMode::ALL {
            let from_cover = format_inspector_fit_hint(WallpaperFitMode::Cover, effective, loc);
            let from_stretch = format_inspector_fit_hint(WallpaperFitMode::Stretch, effective, loc);
            let from_center = format_inspector_fit_hint(WallpaperFitMode::Center, effective, loc);
            assert_eq!(from_cover, from_stretch);
            assert_eq!(from_cover, from_center);
        }
    }

    // Verify ZhCn and EnUs parity for `WallpaperFitMode::Center`.
    assert!(
        format_inspector_fit_hint(WallpaperFitMode::Center, WallpaperFitMode::Center, UiLocale::ZhCn)
            .contains("大图自动缩小")
    );
    assert_eq!(
        format_inspector_fit_hint(WallpaperFitMode::Center, WallpaperFitMode::Center, UiLocale::EnUs),
        "Active: Center (downscales oversized)"
    );
}

#[test]
fn auto_fit_resolution_feeds_inspector_fit_hint_across_aspect_ratios() {
    let output_1080p = Some((1920, 1080));
    let cases: [AspectHintCase; 6] = [
        (Some((3840, 2160)), WallpaperFitMode::Cover, true),
        (Some((2560, 1600)), WallpaperFitMode::Cover, true),
        (Some((1080, 1920)), WallpaperFitMode::Contain, true),
        (Some((1024, 1024)), WallpaperFitMode::Contain, true),
        (Some((5120, 1440)), WallpaperFitMode::Contain, true),
        (None, WallpaperFitMode::Contain, true),
    ];

    for (media_dims, expected_eff, expect_arrow) in cases {
        let resolved = resolve_effective_fit_mode(WallpaperFitMode::Auto, media_dims, output_1080p);
        assert_eq!(resolved, expected_eff, "dims={media_dims:?}");
        for loc in UiLocale::ALL {
            let hint = format_inspector_fit_hint(WallpaperFitMode::Auto, resolved, loc);
            assert_eq!(hint.contains('→'), expect_arrow);
            assert!(hint.contains(fit_mode_label(resolved, loc)));
        }
    }

    // Explicit Cover on portrait media stays Cover with no auto arrow.
    let explicit = resolve_effective_fit_mode(WallpaperFitMode::Cover, Some((1080, 1920)), output_1080p);
    assert_eq!(explicit, WallpaperFitMode::Cover);
    assert!(!format_inspector_fit_hint(WallpaperFitMode::Cover, explicit, UiLocale::EnUs).contains('→'));
}

#[test]
fn resolve_effective_fit_mode_threshold_zero_and_extreme_dimensions() {
    // Exact 1.25 aspect-mismatch boundary (both landscape and portrait directions).
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1250, 1000)), Some((1000, 1000))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1251, 1000)), Some((1000, 1000))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1000, 1250)), Some((1000, 1000))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1000, 1251)), Some((1000, 1000))),
        WallpaperFitMode::Contain
    );

    // Zero or missing dimensions must safely default Auto to Contain without division by zero.
    for dims in [None, Some((0, 0)), Some((0, 1080)), Some((1920, 0))] {
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, dims, Some((1920, 1080))),
            WallpaperFitMode::Contain
        );
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1920, 1080)), dims),
            WallpaperFitMode::Contain
        );
    }

    // Extreme u32::MAX dimensions must never overflow or panic.
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((u32::MAX, 1)),
            Some((1, u32::MAX))
        ),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((u32::MAX, u32::MAX)),
            Some((1080, 1080))
        ),
        WallpaperFitMode::Cover
    );

    // Non-Auto modes bypass aspect resolution even when dims are missing/zero/extreme.
    for mode in [
        WallpaperFitMode::Cover,
        WallpaperFitMode::Contain,
        WallpaperFitMode::Center,
        WallpaperFitMode::Stretch,
    ] {
        assert_eq!(resolve_effective_fit_mode(mode, None, None), mode);
        assert_eq!(
            resolve_effective_fit_mode(mode, Some((0, 0)), Some((u32::MAX, 1))),
            mode
        );
    }
}

#[test]
fn playlist_membership_toggle_is_exact_and_reversible() {
    let mut st = WallpaperStateFile::default();
    assert!(!st.is_in_playlist("/virtual/wall.png"));

    assert!(st.toggle_playlist_item("/virtual/wall.png", "preview"));
    assert!(st.is_in_playlist("/virtual/wall.png"));
    // Substring/prefix siblings must never match accidentally.
    assert!(!st.is_in_playlist("/virtual/wall.png.bak"));
    assert!(!st.is_in_playlist("/virtual/wall"));

    assert!(st.toggle_playlist_item("/virtual/loop.mp4", "live"));
    assert_eq!(st.playlist.items.len(), 2);

    assert!(!st.toggle_playlist_item("/virtual/wall.png", "preview"));
    assert!(!st.is_in_playlist("/virtual/wall.png"));
    assert!(st.is_in_playlist("/virtual/loop.mp4"));

    // Re-adding restores membership cleanly.
    assert!(st.toggle_playlist_item("/virtual/wall.png", "preview"));
    assert!(st.is_in_playlist("/virtual/wall.png"));
    assert_eq!(st.playlist.items.len(), 2);

    // Case-sensitive exact matching: differing case must not collide.
    assert!(!st.is_in_playlist("/virtual/WALL.png"));
}

#[test]
fn playlist_membership_handles_hostile_and_blank_keys() {
    let mut st = WallpaperStateFile::default();
    let hostile_chars: Vec<char> = ALL_17_BIDI_CHARS
        .into_iter()
        .chain(all_65_c0_c1_controls())
        .chain(ALL_18_UNICODE_WS)
        .collect();
    assert_eq!(hostile_chars.len(), 17 + 65 + 18);

    let hostile_key = format!("/virtual/{}wall.png", hostile_chars.iter().collect::<String>());
    assert!(st.toggle_playlist_item(&hostile_key, "preview"));
    assert!(st.is_in_playlist(&hostile_key));
    assert!(!st.is_in_playlist("/virtual/wall.png"));
    assert!(!st.toggle_playlist_item(&hostile_key, "preview"));
    assert!(!st.is_in_playlist(&hostile_key));

    // NOTE: `WallpaperStateFile::toggle_playlist_item` does not currently reject empty or
    // whitespace-only `canonical_key` values (unlike `set_per_wallpaper_alignment`).
    assert!(st.toggle_playlist_item("", "preview"));
    assert!(st.is_in_playlist(""));
    assert!(!st.toggle_playlist_item("", "preview"));
}

#[test]
fn effective_preview_image_fallback_for_nonexistent_virtual_paths() {
    // Non-existent preview_path and media_path return None so callers cleanly fall back.
    let image_no_preview = make_wallpaper_item(
        "img1",
        "Img 1",
        WallpaperKind::Image,
        "/virtual/nonexistent/img1.png",
        None,
    );
    assert_eq!(image_no_preview.effective_preview_image(), None);

    let image_with_preview = make_wallpaper_item(
        "img2",
        "Img 2",
        WallpaperKind::Image,
        "/virtual/nonexistent/img2.png",
        Some("/virtual/nonexistent/img2_thumb.jpg"),
    );
    assert_eq!(image_with_preview.effective_preview_image(), None);

    for kind in [WallpaperKind::Video, WallpaperKind::Scene, WallpaperKind::Web] {
        let no_prev = make_wallpaper_item("k0", "K0", kind, "/virtual/nonexistent/m", None);
        assert_eq!(no_prev.effective_preview_image(), None);

        let with_prev = make_wallpaper_item(
            "k1",
            "K1",
            kind,
            "/virtual/nonexistent/m",
            Some("/virtual/nonexistent/preview.jpg"),
        );
        assert_eq!(with_prev.effective_preview_image(), None);
    }
}

#[test]
fn effective_preview_image_prefers_existing_preview_file_over_media_and_ignores_dirs() {
    let tmp = TempDir::new("preview");
    let media_file = tmp.path().join("wall.png");
    let preview_file = tmp.path().join("thumb.jpg");
    let dir_as_preview = tmp.path().join("not_a_file");
    fs::write(&media_file, b"png").expect("write media");
    fs::write(&preview_file, b"jpg").expect("write preview");
    fs::create_dir(&dir_as_preview).expect("create dir");

    let media_str = media_file.to_str().expect("utf8 media path");
    let preview_str = preview_file.to_str().expect("utf8 preview path");
    let dir_str = dir_as_preview.to_str().expect("utf8 dir path");

    // Existing preview_path always wins over media_path for every kind.
    for kind in [
        WallpaperKind::Image,
        WallpaperKind::Video,
        WallpaperKind::Scene,
        WallpaperKind::Web,
    ] {
        let it = make_wallpaper_item("p", "P", kind, media_str, Some(preview_str));
        assert_eq!(it.effective_preview_image(), Some(preview_file.as_path()));
    }

    // When preview_path is a directory or missing file, Image falls back to media_path;
    // Video/Scene/Web return None instead of returning a non-image media file.
    for bad_preview in [None, Some("/virtual/missing.jpg"), Some(dir_str)] {
        let img = make_wallpaper_item("img", "Img", WallpaperKind::Image, media_str, bad_preview);
        assert_eq!(img.effective_preview_image(), Some(media_file.as_path()));

        for kind in [WallpaperKind::Video, WallpaperKind::Scene, WallpaperKind::Web] {
            let other = make_wallpaper_item("o", "O", kind, media_str, bad_preview);
            assert_eq!(other.effective_preview_image(), None);
        }
    }
}

#[test]
fn per_wallpaper_alignment_override_sets_clears_and_isolates_siblings() {
    let mut st = WallpaperStateFile::default();
    let key_a = "/virtual/a.png";
    let key_b = "/virtual/b.png";

    for mode in WallpaperFitMode::ALL {
        st.set_per_wallpaper_alignment(key_a, Some(mode));
        assert_eq!(st.effective_display_for(Some(key_a)).fit_mode(), mode);
        assert_eq!(
            st.effective_display_for(Some(key_b)).fit_mode(),
            WallpaperFitMode::Auto
        );
    }

    // Blank key must be ignored without corrupting sibling overrides.
    st.set_per_wallpaper_alignment("   ", Some(WallpaperFitMode::Stretch));
    assert_eq!(
        st.effective_display_for(Some(key_a)).fit_mode(),
        WallpaperFitMode::Center
    );

    // Clearing restores fallback to global display mode.
    st.set_per_wallpaper_alignment(key_a, None);
    assert_eq!(
        st.effective_display_for(Some(key_a)).fit_mode(),
        WallpaperFitMode::Auto
    );
}

#[test]
fn per_wallpaper_alignment_recovers_from_malformed_json_and_clamps_overrides() {
    let mut st = WallpaperStateFile::default();
    let key = "/virtual/curated.png";

    // Corrupted non-object `wallpaper_properties` is replaced safely on write.
    st.extra
        .insert("wallpaper_properties".to_string(), json!("corrupt-string"));
    st.set_per_wallpaper_alignment(key, Some(WallpaperFitMode::Cover));
    assert_eq!(
        st.effective_display_for(Some(key)).fit_mode(),
        WallpaperFitMode::Cover
    );

    // Padded key trims consistently between setter and getter.
    assert_eq!(
        st.effective_display_for(Some("  /virtual/curated.png  "))
            .fit_mode(),
        WallpaperFitMode::Cover
    );

    // Non-object per-item entry is replaced cleanly without panicking.
    st.extra["wallpaper_properties"][key] = Value::from(42);
    st.set_per_wallpaper_alignment(key, Some(WallpaperFitMode::Contain));
    assert_eq!(
        st.effective_display_for(Some(key)).fit_mode(),
        WallpaperFitMode::Contain
    );

    // Out-of-range alignment sliders and zoom are clamped safely; sibling fields survive clearing.
    st.extra["wallpaper_properties"][key] = json!({
        "alignment": "cover",
        "align_x": 99.0,
        "align_y": -99.0,
        "zoom": 99.0,
        "blur_backdrop": true,
        "brightness": 0.85
    });
    let eff = st.effective_display_for(Some(key));
    assert_eq!(eff.fit_mode(), WallpaperFitMode::Cover);
    assert_eq!(eff.align_x, 1.0);
    assert_eq!(eff.align_y, -1.0);
    assert_eq!(eff.zoom, 2.5);
    assert!(eff.blur_backdrop);

    st.set_per_wallpaper_alignment(key, None);
    let after = st.effective_display_for(Some(key));
    assert_eq!(after.fit_mode(), WallpaperFitMode::Auto);
    assert!(after.blur_backdrop);
    assert_eq!(
        st.extra["wallpaper_properties"][key]["brightness"].as_f64(),
        Some(0.85)
    );
}
