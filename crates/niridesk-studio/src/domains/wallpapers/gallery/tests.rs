//! Unit tests for `wallpapers::gallery` filter chips, inspector fit hints,
//! playlist/alignment state contracts, and preview-image fallback behavior.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use niridesk_design::{UiLocale as DesignLocale, contains_cjk, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AspectCategory, WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperResolution,
    WallpaperSource, WallpaperStateFile, resolve_effective_fit_mode,
};

use super::super::fit_mode_label;
use super::tile_widget::{FilterChip, format_inspector_fit_hint};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

type AspectHintCase = (Option<(u32, u32)>, WallpaperFitMode, bool);

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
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
            assert!(!has_control_or_bidi(lbl));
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
                assert!(!has_control_or_bidi(&hint));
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
}

#[test]
fn effective_preview_image_fallback_for_nonexistent_virtual_paths() {
    // Without touching disk, preview_path is returned via final fallback when present;
    // items without preview_path return None because `media_path.is_file()` is false.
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
    assert_eq!(
        image_with_preview.effective_preview_image(),
        Some(Path::new("/virtual/nonexistent/img2_thumb.jpg"))
    );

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
        assert_eq!(
            with_prev.effective_preview_image(),
            Some(Path::new("/virtual/nonexistent/preview.jpg"))
        );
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
