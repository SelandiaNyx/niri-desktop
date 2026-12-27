//! Offline unit tests for `wallpapers::gallery::grid_inspector::filter_sort`.
//!
//! - **Covers**: compile-time cap and chip-table invariants, `build_library_filter` chip/toggle
//!   mapping across all [`FilterChip`] variants, `filter_and_sort_items` ordering and
//!   `Scene`/`PlaylistOnly` refinements, `key_matches_item` and `resolve_selection_key` fallback
//!   invariants, `sanitize_inspector_text` canonical 17 Bidi/invisible + 65 C0/DEL/C1 + Unicode
//!   whitespace + UTF-8/cap/malformed matrices, and single-language copy purity across `ZhCn` and
//!   `EnUs`.
//! - **Safety**: zero GTK initialization, zero filesystem/IPC access, zero `env::set_var`, zero
//!   hardcoded host paths.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
    WallpaperStateFile,
};

use super::super::tile_widget::FilterChip;
use super::filter_sort::{
    INSPECTOR_TAGS_MAX_CHARS, INSPECTOR_TITLE_MAX_CHARS, build_library_filter,
    filter_and_sort_items, format_empty_gallery_message, format_hero_badge_text,
    format_inspector_meta_text, format_inspector_tags_text, format_load_more_label,
    format_rescan_complete_message, key_matches_item, resolve_selection_key,
    sanitize_inspector_text,
};

type ChipMappingCase = (
    FilterChip,
    bool,
    Option<WallpaperKind>,
    Option<WallpaperSource>,
    bool,
);
type CapCase = (&'static str, usize, &'static str);
type SelectionCase = (Option<&'static str>, Option<&'static str>);

/// Exact canonical set of 17 Unicode Bidi/invisible format characters stripped by
/// `is_bidi_or_invisible_format`.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Exact set of 65 ASCII/Latin-1 control characters: C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1
/// (`0x80..=0x9F`).
const fn all_65_control_chars() -> [char; 65] {
    let mut out = ['\0'; 65];
    let mut idx = 0usize;
    let mut code = 0u32;
    while code <= 0x1F {
        out[idx] = match char::from_u32(code) {
            Some(c) => c,
            None => unreachable!(),
        };
        idx += 1;
        code += 1;
    }
    out[idx] = '\u{007F}';
    idx += 1;
    code = 0x80;
    while code <= 0x9F {
        out[idx] = match char::from_u32(code) {
            Some(c) => c,
            None => unreachable!(),
        };
        idx += 1;
        code += 1;
    }
    out
}

/// Non-control Unicode whitespace characters expected to collapse to single ASCII `' '`.
const NON_CONTROL_UNICODE_WS: [char; 17] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{3000}',
];

/// Narrow/mathematical spaces also classified as non-control Unicode whitespace.
const EXTRA_UNICODE_WS: [char; 2] = ['\u{202F}', '\u{205F}'];

/// Control characters with `is_whitespace() == true` that `sanitize_inspector_text` collapses
/// to ASCII `' '` *before* `is_control()` runs (matching `niridesk_sys::text_sanitize`).
const COLLAPSED_CONTROL_WS: [char; 6] = ['\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}'];

const _: () = {
    assert!(INSPECTOR_TITLE_MAX_CHARS == 160);
    assert!(INSPECTOR_TAGS_MAX_CHARS == 200);
    assert!(INSPECTOR_TITLE_MAX_CHARS < INSPECTOR_TAGS_MAX_CHARS);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(all_65_control_chars().len() == 65);
    assert!(FilterChip::ALL.len() == 8);
    assert!(FilterChip::DROPDOWN.len() == 7);
};

fn make_item(
    id: &str,
    title: &str,
    kind: WallpaperKind,
    source: WallpaperSource,
    favorite: bool,
) -> WallpaperItem {
    let key = format!("fixture://gallery/{id}.dat");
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
fn build_library_filter_covers_every_chip_and_favorites_toggle() {
    let cases: [ChipMappingCase; 10] = [
        (FilterChip::All, false, None, None, false),
        (FilterChip::All, true, None, None, true),
        (
            FilterChip::LocalOnly,
            false,
            None,
            Some(WallpaperSource::Local),
            false,
        ),
        (
            FilterChip::WorkshopOnly,
            true,
            None,
            Some(WallpaperSource::SteamWorkshop),
            true,
        ),
        (
            FilterChip::StaticImage,
            false,
            Some(WallpaperKind::Image),
            None,
            false,
        ),
        (
            FilterChip::Video,
            true,
            Some(WallpaperKind::Video),
            None,
            true,
        ),
        (FilterChip::Scene, false, None, None, false),
        (FilterChip::FavoritesOnly, false, None, None, true),
        (FilterChip::FavoritesOnly, true, None, None, true),
        (FilterChip::PlaylistOnly, false, None, None, false),
    ];

    for (chip, fav_toggle, expected_kind, expected_source, expected_fav) in cases {
        let query = "  skyline  ".to_string();
        let f = build_library_filter(chip, fav_toggle, query.clone());
        assert_eq!(f.kind, expected_kind, "chip={chip:?}");
        assert_eq!(f.source, expected_source, "chip={chip:?}");
        assert_eq!(f.favorites_only, expected_fav, "chip={chip:?}");
        assert_eq!(f.aspect, None, "chip={chip:?}");
        assert_eq!(f.query, query, "chip={chip:?}");
    }
}

#[test]
fn filter_and_sort_items_orders_favorites_then_local_then_title_and_refines_chips() {
    let mut state = WallpaperStateFile::default();
    let items = vec![
        make_item(
            "ws_z",
            "Zebra",
            WallpaperKind::Web,
            WallpaperSource::SteamWorkshop,
            false,
        ),
        make_item(
            "loc_b",
            "beta",
            WallpaperKind::Image,
            WallpaperSource::Local,
            false,
        ),
        make_item(
            "loc_a",
            "Alpha",
            WallpaperKind::Image,
            WallpaperSource::Local,
            false,
        ),
        make_item(
            "ws_fav",
            "Omega",
            WallpaperKind::Scene,
            WallpaperSource::SteamWorkshop,
            true,
        ),
        make_item(
            "loc_vid",
            "Gamma",
            WallpaperKind::Video,
            WallpaperSource::Local,
            true,
        ),
    ];
    state.toggle_playlist_item(&items[1].canonical_key, "beta");

    let all_ids: Vec<&str> =
        filter_and_sort_items(&items, FilterChip::All, false, String::new(), &state)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
    assert_eq!(all_ids, vec!["loc_vid", "ws_fav", "loc_a", "loc_b", "ws_z"]);

    let scene_ids: Vec<&str> =
        filter_and_sort_items(&items, FilterChip::Scene, false, String::new(), &state)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
    assert_eq!(scene_ids, vec!["ws_z", "ws_fav"]);

    let scene_fav_ids: Vec<&str> =
        filter_and_sort_items(&items, FilterChip::Scene, true, String::new(), &state)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
    assert_eq!(scene_fav_ids, vec!["ws_fav"]);

    let playlist =
        filter_and_sort_items(&items, FilterChip::PlaylistOnly, false, String::new(), &state);
    assert_eq!(playlist.len(), 1);
    assert_eq!(playlist[0].id, "loc_b");

    let playlist_empty_fav =
        filter_and_sort_items(&items, FilterChip::PlaylistOnly, true, String::new(), &state);
    assert!(playlist_empty_fav.is_empty());

    let local_ids: Vec<&str> =
        filter_and_sort_items(&items, FilterChip::LocalOnly, false, String::new(), &state)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
    assert_eq!(local_ids, vec!["loc_b", "loc_a", "loc_vid"]);

    let ws_ids: Vec<&str> =
        filter_and_sort_items(&items, FilterChip::WorkshopOnly, false, String::new(), &state)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
    assert_eq!(ws_ids, vec!["ws_z", "ws_fav"]);
}

#[test]
fn filter_and_sort_items_case_insensitive_unicode_ties_and_empty_input() {
    let state = WallpaperStateFile::default();
    assert!(filter_and_sort_items(&[], FilterChip::All, false, String::new(), &state).is_empty());

    let items = vec![
        make_item(
            "u_upper",
            "Élan",
            WallpaperKind::Image,
            WallpaperSource::Local,
            false,
        ),
        make_item(
            "u_lower",
            "alpha",
            WallpaperKind::Image,
            WallpaperSource::Local,
            false,
        ),
        make_item(
            "u_mixed",
            "Bravo",
            WallpaperKind::Image,
            WallpaperSource::Local,
            false,
        ),
        make_item(
            "u_cjk",
            "星夜",
            WallpaperKind::Image,
            WallpaperSource::Local,
            false,
        ),
    ];

    let all_titles: Vec<&str> =
        filter_and_sort_items(&items, FilterChip::All, false, String::new(), &state)
            .iter()
            .map(|i| i.title.as_str())
            .collect();
    assert_eq!(all_titles, vec!["alpha", "Bravo", "Élan", "星夜"]);
}

#[test]
fn key_matches_item_and_resolve_selection_key_handle_canonical_and_media_paths() {
    let first = make_item("first", "First", WallpaperKind::Image, WallpaperSource::Local, false);
    let mut second =
        make_item("second", "Second", WallpaperKind::Image, WallpaperSource::Local, false);
    second.media_path = PathBuf::from("fixture://media-alt/second-real.png");

    assert!(key_matches_item("fixture://gallery/first.dat", &first));
    assert!(!key_matches_item("fixture://gallery/other.dat", &first));
    assert!(key_matches_item("fixture://gallery/second.dat", &second));
    assert!(key_matches_item("fixture://media-alt/second-real.png", &second));

    let items = [first, second];
    let refs: Vec<&WallpaperItem> = items.iter().collect();
    let cases: [SelectionCase; 5] = [
        (
            Some("fixture://gallery/second.dat"),
            Some("fixture://gallery/second.dat"),
        ),
        (
            Some("fixture://media-alt/second-real.png"),
            Some("fixture://media-alt/second-real.png"),
        ),
        (
            Some("fixture://gallery/removed.dat"),
            Some("fixture://gallery/first.dat"),
        ),
        (Some(""), Some("fixture://gallery/first.dat")),
        (None, Some("fixture://gallery/first.dat")),
    ];
    for (current, expected) in cases {
        assert_eq!(
            resolve_selection_key(&refs, current),
            expected.map(str::to_owned),
            "current={current:?}"
        );
    }
    assert_eq!(
        resolve_selection_key(&[], Some("fixture://gallery/first.dat")),
        None
    );
    assert_eq!(resolve_selection_key(&[], None), None);
}

#[test]
fn sanitize_inspector_text_strips_all_17_bidi_and_65_controls() {
    let mut bidi_payload = String::from("Left");
    for ch in ALL_17_BIDI_CHARS {
        bidi_payload.push(ch);
    }
    bidi_payload.push_str("Right");
    assert_eq!(sanitize_inspector_text(&bidi_payload, 64), "LeftRight");

    let mut only_bidi = String::new();
    for ch in ALL_17_BIDI_CHARS {
        only_bidi.push(ch);
    }
    assert_eq!(sanitize_inspector_text(&only_bidi, 64), "");

    let controls = all_65_control_chars();
    for ch in controls {
        let probe = format!("A{ch}B");
        let got = sanitize_inspector_text(&probe, 64);
        if COLLAPSED_CONTROL_WS.contains(&ch) {
            assert_eq!(got, "A B", "collapsed control U+{:04X}", ch as u32);
        } else {
            assert_eq!(got, "AB", "stripped control U+{:04X}", ch as u32);
        }
    }

    for ch in ['\u{000B}', '\u{000C}', '\u{0085}'] {
        assert!(ch.is_control() && ch.is_whitespace());
        assert_eq!(sanitize_inspector_text(&format!("left{ch}right"), 64), "left right");
        assert_eq!(sanitize_inspector_text(&format!("{ch}{ch}title{ch}{ch}"), 64), "title");
    }
}

#[test]
fn sanitize_inspector_text_collapses_unicode_whitespace_and_trims_edges() {
    for ch in NON_CONTROL_UNICODE_WS
        .into_iter()
        .chain(EXTRA_UNICODE_WS)
        .chain(COLLAPSED_CONTROL_WS)
    {
        let leading = format!("{ch}{ch}Word");
        let trailing = format!("Word{ch}{ch}");
        let middle = format!("One{ch}{ch}Two");
        assert_eq!(sanitize_inspector_text(&leading, 32), "Word", "U+{:04X}", ch as u32);
        assert_eq!(sanitize_inspector_text(&trailing, 32), "Word", "U+{:04X}", ch as u32);
        assert_eq!(sanitize_inspector_text(&middle, 32), "One Two", "U+{:04X}", ch as u32);
    }

    let mixed_ws = "\u{3000}\r\n\t\u{00A0}Neon\u{2028}\u{2029}\u{2003}City\t\u{FEFF}\u{202E} ";
    assert_eq!(sanitize_inspector_text(mixed_ws, 64), "Neon City");
}

#[test]
fn sanitize_inspector_text_utf8_cap_and_malformed_matrix() {
    let cases: [CapCase; 13] = [
        ("", 0, ""),
        ("", 16, ""),
        ("abc", 0, ""),
        ("a", 1, "a"),
        ("ab", 1, "…"),
        ("abcdefg", 7, "abcdefg"),
        ("abcdef g", 7, "abcdef…"),
        ("alpha beta gamma", 7, "alpha…"),
        ("你好世界测试", 4, "你好世…"),
        ("你好世界", 4, "你好世界"),
        ("🌌🚀🎨✨", 3, "🌌🚀…"),
        ("a \u{202E}\x07b", 3, "a b"),
        ("alpha \u{200B}\x07", 5, "alpha"),
    ];
    for (input, cap, expected) in cases {
        let got = sanitize_inspector_text(input, cap);
        assert_eq!(got, expected, "input={input:?}, cap={cap}");
        assert!(got.chars().count() <= cap, "exceeded cap={cap} for {got:?}");
        assert!(!got.ends_with(" …"), "trailing space before ellipsis for {got:?}");
    }

    let long_title = "星海 ".repeat(90);
    let capped_title = sanitize_inspector_text(&long_title, INSPECTOR_TITLE_MAX_CHARS);
    assert!(capped_title.ends_with('…'));
    assert!(!capped_title.ends_with(" …"));
    assert!(capped_title.chars().count() <= INSPECTOR_TITLE_MAX_CHARS);

    let long_tags = "标签".repeat(120);
    let capped_tags = sanitize_inspector_text(&long_tags, INSPECTOR_TAGS_MAX_CHARS);
    assert_eq!(capped_tags.chars().count(), INSPECTOR_TAGS_MAX_CHARS);
    assert!(capped_tags.ends_with('…'));

    // Multi-scalar emoji ZWJ sequence stays valid UTF-8 after truncation.
    let zwj = "👨\u{200D}💻".repeat(20);
    let zwj_clean = sanitize_inspector_text(&zwj, 5);
    assert_eq!(zwj_clean.chars().count(), 5);
    assert!(zwj_clean.ends_with('…'));
}

#[test]
fn gallery_grid_formatters_preserve_single_language_copy_and_edge_counts() {
    for loc in UiLocale::ALL {
        let (src_sample, tags_sample) = match loc {
            UiLocale::ZhCn => ("本地", "自然"),
            UiLocale::EnUs => ("Local", "Nature"),
        };

        let empty_pl = format_empty_gallery_message(FilterChip::PlaylistOnly, true, true, loc);
        let empty_pl_non_empty =
            format_empty_gallery_message(FilterChip::PlaylistOnly, false, true, loc);
        let empty_pl_with_query =
            format_empty_gallery_message(FilterChip::PlaylistOnly, true, false, loc);
        let empty_gen = format_empty_gallery_message(FilterChip::All, false, false, loc);
        assert_ne!(empty_pl, empty_gen);
        assert_eq!(empty_pl_non_empty, empty_gen);
        assert_eq!(empty_pl_with_query, empty_gen);

        let meta = format_inspector_meta_text(src_sample, "16:9", "4 MB", loc);
        match loc {
            UiLocale::ZhCn => {
                assert_eq!(meta, "来源：本地 · 16:9 · 4 MB");
                assert!(!meta.contains("Source:"));
            }
            UiLocale::EnUs => {
                assert_eq!(meta, "Source: Local · 16:9 · 4 MB");
                assert_eq!(validate_single_language_copy(loc, &meta), Ok(()));
            }
        }

        // Saturating remaining count when shown exceeds total_matched must clamp to 0.
        let overflow_more = format_load_more_label(120, 100, loc);
        assert!(overflow_more.contains('0'));

        for text in [
            empty_pl.to_owned(),
            empty_gen.to_owned(),
            format_hero_badge_text(0, 0, 0, loc),
            format_hero_badge_text(12, 24, 8, loc),
            format_load_more_label(72, 100, loc),
            overflow_more,
            format_inspector_tags_text(tags_sample, loc),
            format_rescan_complete_message(0, 0, loc),
            format_rescan_complete_message(24, 8, loc),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, &text),
                Ok(()),
                "copy violation ({loc}): {text:?}"
            );
        }
    }
}

#[test]
fn is_query_visually_empty_strips_all_17_bidi_for_empty_playlist_copy() {
    use super::gallery_grid::is_query_visually_empty;

    assert!(is_query_visually_empty(""));
    assert!(is_query_visually_empty("  \t\r\n\u{3000}\u{00A0}  "));
    let all_bidi: String = ALL_17_BIDI_CHARS.into_iter().collect();
    assert!(is_query_visually_empty(&all_bidi));
    assert!(is_query_visually_empty(&format!(" {all_bidi}\t\n ")));

    for loc in UiLocale::ALL {
        let empty_pl = format_empty_gallery_message(FilterChip::PlaylistOnly, true, true, loc);
        let no_match = format_empty_gallery_message(FilterChip::PlaylistOnly, true, false, loc);
        assert_ne!(empty_pl, no_match);

        for ch in ALL_17_BIDI_CHARS {
            let bidi_only = format!(" {ch}\u{2003}{ch} ");
            assert!(
                is_query_visually_empty(&bidi_only),
                "expected empty for U+{:04X}",
                ch as u32
            );
            assert_eq!(
                format_empty_gallery_message(
                    FilterChip::PlaylistOnly,
                    true,
                    is_query_visually_empty(&bidi_only),
                    loc,
                ),
                empty_pl
            );

            let real_query = format!("{ch} skyline {ch}");
            assert!(
                !is_query_visually_empty(&real_query),
                "expected non-empty for U+{:04X}",
                ch as u32
            );
            assert_eq!(
                format_empty_gallery_message(
                    FilterChip::PlaylistOnly,
                    true,
                    is_query_visually_empty(&real_query),
                    loc,
                ),
                no_match
            );
        }
    }
}
