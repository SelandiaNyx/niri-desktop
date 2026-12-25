//! Offline unit tests for `wallpapers::gallery::grid_inspector::filter_sort`.
//!
//! - **Covers**: `build_library_filter` chip mappings, `filter_and_sort_items` ordering and
//!   `Scene`/`PlaylistOnly` refinements, `resolve_selection_key` fallback invariants, and
//!   single-language copy purity across `ZhCn` and `EnUs`.
//! - **Safety**: zero GTK initialization, zero filesystem/IPC access, zero panicking paths in
//!   production code.

use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
    WallpaperStateFile,
};

use super::filter_sort::{
    build_library_filter, filter_and_sort_items, format_empty_gallery_message,
    format_hero_badge_text, format_inspector_meta_text, format_inspector_tags_text,
    format_load_more_label, format_rescan_complete_message, resolve_selection_key,
    sanitize_inspector_text,
};
use super::super::tile_widget::FilterChip;

fn make_item(
    id: &str,
    title: &str,
    kind: WallpaperKind,
    source: WallpaperSource,
    favorite: bool,
) -> WallpaperItem {
    let key = format!("/tmp/{id}.dat");
    WallpaperItem {
        id: id.into(),
        workshop_id: (source == WallpaperSource::SteamWorkshop).then(|| id.into()),
        title: title.into(),
        kind,
        source,
        canonical_key: key.clone(),
        project_dir: None,
        media_path: PathBuf::from(key),
        preview_path: None,
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((3840, 2160)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".into(),
        favorite,
        file_size_bytes: 1024,
        modified_unix_secs: 0,
    }
}

#[test]
fn build_library_filter_maps_chips_and_favorites_toggle() {
    let local = build_library_filter(FilterChip::LocalOnly, false, "sky".into());
    assert_eq!(local.kind, None);
    assert_eq!(local.source, Some(WallpaperSource::Local));
    assert!(!local.favorites_only);
    assert_eq!(local.query, "sky");

    let video_fav = build_library_filter(FilterChip::Video, true, String::new());
    assert_eq!(video_fav.kind, Some(WallpaperKind::Video));
    assert_eq!(video_fav.source, None);
    assert!(video_fav.favorites_only);

    let fav_chip = build_library_filter(FilterChip::FavoritesOnly, false, String::new());
    assert_eq!(fav_chip.kind, None);
    assert!(fav_chip.favorites_only);
}

#[test]
fn filter_and_sort_items_orders_favorites_then_local_then_title() {
    let mut state = WallpaperStateFile::default();
    let items = vec![
        make_item("ws_z", "Zebra", WallpaperKind::Web, WallpaperSource::SteamWorkshop, false),
        make_item("loc_b", "beta", WallpaperKind::Image, WallpaperSource::Local, false),
        make_item("loc_a", "Alpha", WallpaperKind::Image, WallpaperSource::Local, false),
        make_item("ws_fav", "Omega", WallpaperKind::Scene, WallpaperSource::SteamWorkshop, true),
    ];
    state.toggle_playlist_item(&items[1].canonical_key, "beta");

    let all = filter_and_sort_items(&items, FilterChip::All, false, String::new(), &state);
    let all_ids: Vec<&str> = all.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(all_ids, vec!["ws_fav", "loc_a", "loc_b", "ws_z"]);

    let scenes = filter_and_sort_items(&items, FilterChip::Scene, false, String::new(), &state);
    let scene_ids: Vec<&str> = scenes.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(scene_ids, vec!["ws_z", "ws_fav"]);

    let playlist =
        filter_and_sort_items(&items, FilterChip::PlaylistOnly, false, String::new(), &state);
    assert_eq!(playlist.len(), 1);
    assert_eq!(playlist[0].id, "loc_b");
}

#[test]
fn resolve_selection_key_preserves_visible_or_falls_back() {
    let items = [
        make_item("first", "First", WallpaperKind::Image, WallpaperSource::Local, false),
        make_item("second", "Second", WallpaperKind::Image, WallpaperSource::Local, false),
    ];
    let refs: Vec<&WallpaperItem> = items.iter().collect();

    assert_eq!(
        resolve_selection_key(&refs, Some("/tmp/second.dat")),
        Some("/tmp/second.dat".into())
    );
    assert_eq!(
        resolve_selection_key(&refs, Some("/tmp/removed.dat")),
        Some("/tmp/first.dat".into())
    );
    assert_eq!(resolve_selection_key(&[], Some("/tmp/first.dat")), None);
}

#[test]
fn gallery_grid_formatters_preserve_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let (d_loc, src_sample, tags_sample) = match loc {
            UiLocale::ZhCn => (niridesk_design::UiLocale::ZhCn, "本地", "自然"),
            UiLocale::EnUs => (niridesk_design::UiLocale::EnUs, "Local", "Nature"),
        };
        let empty_pl = format_empty_gallery_message(FilterChip::PlaylistOnly, true, true, loc);
        let empty_gen = format_empty_gallery_message(FilterChip::All, false, false, loc);
        assert_ne!(empty_pl, empty_gen);

        let meta = format_inspector_meta_text(src_sample, "16:9", "4 MB", loc);
        match loc {
            UiLocale::ZhCn => {
                assert_eq!(meta, "来源：本地 · 16:9 · 4 MB");
                assert!(!meta.contains("Source:"));
            }
            UiLocale::EnUs => {
                assert_eq!(meta, "Source: Local · 16:9 · 4 MB");
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &meta), Ok(()));
            }
        }

        for text in [
            empty_pl.to_owned(),
            empty_gen.to_owned(),
            format_hero_badge_text(12, 24, 8, loc),
            format_load_more_label(72, 100, loc),
            format_inspector_tags_text(tags_sample, loc),
            format_rescan_complete_message(24, 8, loc),
        ] {
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &text),
                Ok(())
            );
        }
    }
}

#[test]
fn sanitize_inspector_text_strips_bidi_controls_and_bounds_cleanly() {
    let raw = " \u{202E}Neon\r\n\tCity\u{0007}\u{2066}4K\u{200F}\u{061C}  ";
    assert_eq!(sanitize_inspector_text(raw, 64), "Neon City4K");
    assert_eq!(sanitize_inspector_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_inspector_text("abcdefg", 7), "abcdefg");
    assert_eq!(sanitize_inspector_text("abcdef g", 7), "abcdef…");
    assert_eq!(sanitize_inspector_text("\u{202E}\n\t ", 16), "");
    assert_eq!(sanitize_inspector_text("abc", 0), "");
}
