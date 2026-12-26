//! Offline pure unit tests for `wallpapers::gallery::card_shell`.
//!
//! - **Covers**: Bidi/control stripping on display paths, exhaustive C0/DEL/C1 control handling,
//!   `$HOME` prefix compaction edge cases, idempotency, compile-time pagination limit invariants,
//!   and single-language copy purity/uniqueness of per-wallpaper fit choices.
//! - **Does NOT require**: GTK display initialization, host filesystem access, host-specific
//!   paths, or environment mutation.

use std::path::Path;

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

use super::inspector_pane::{DEFAULT_VISIBLE_LIMIT, build_item_fit_choices};
use super::toolbar::{format_fixed_dir_display, sanitize_path_display};

type FitChoice = (Option<WallpaperFitMode>, &'static str);
type DirCase<'a> = (&'a str, Option<&'a str>, &'a str);

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn to_design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

#[test]
fn sanitize_path_display_strips_bidi_and_control_chars() {
    let dirty = "/home/user/\u{202E}gpj.wall\u{2066}\u{2069}\u{200E}\u{200F}\u{061C}\n\x07\x7f";
    assert_eq!(sanitize_path_display(dirty), "/home/user/gpj.wall");
    assert_eq!(
        sanitize_path_display("/home/user/Pictures/Wallpapers"),
        "/home/user/Pictures/Wallpapers"
    );

    for ch in ALL_17_BIDI {
        let wrapped = format!("/srv/{ch}walls");
        assert_eq!(sanitize_path_display(&wrapped), "/srv/walls", "bidi {ch:?}");
        assert_eq!(sanitize_path_display(&ch.to_string()), "", "bidi-only {ch:?}");
    }
}

#[test]
fn sanitize_path_display_collapses_whitespace_and_trims_edges() {
    assert_eq!(sanitize_path_display(""), "");
    assert_eq!(sanitize_path_display("   \t\r\n\u{00A0}\u{3000}  "), "");
    assert_eq!(
        sanitize_path_display("  /srv/\r\n\twalls\u{00A0}\u{2003}\u{2028}2026\u{2029}\u{3000}img  "),
        "/srv/ walls 2026 img"
    );
    assert_eq!(sanitize_path_display("\r/a\rb\n\nc\t\td\r\n"), "/a b c d");
}

#[test]
fn sanitize_path_display_handles_all_c0_del_and_c1_controls() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let out = sanitize_path_display(&format!("/a{ch}b"));
        assert!(!out.contains(ch), "leaked control {ch:?}");
        assert!(!out.chars().any(char::is_control), "control remained for {ch:?}: {out:?}");
        assert!(out.starts_with("/a") && out.ends_with('b'), "broken tokens for {ch:?}: {out:?}");
        if matches!(ch, '\r' | '\n' | '\t') {
            assert_eq!(out, "/a b", "expected space collapse for {ch:?}");
        }
        // Note: VT (\u{000B}), FF (\u{000C}), and NEL (\u{0085}) are currently dropped
        // rather than collapsed to ' ' because toolbar.rs checks !c.is_control() first.
    }
    assert_eq!(seen, 65);
}

#[test]
fn sanitize_path_display_preserves_unicode_and_special_filename_chars() {
    let tricky = "/srv/壁纸库 🦀/'a&b' \"$HOME\" 100% \\dir/.hidden/../~tilde";
    assert_eq!(sanitize_path_display(tricky), tricky);
}

#[test]
fn format_fixed_dir_display_compacts_home_and_guards_edge_cases() {
    let wp = Path::new("/home/user/Pictures/Wallpapers");
    let cases: [DirCase<'_>; 6] = [
        ("/home/user/Pictures/Wallpapers", Some("/home/user"), "~/Pictures/Wallpapers"),
        ("/home/user", Some("/home/user"), "~"),
        ("/srv/wallpapers", Some("/home/user"), "/srv/wallpapers"),
        ("/home/user/Pictures/Wallpapers", None, "/home/user/Pictures/Wallpapers"),
        ("/home/user/Pictures/Wallpapers", Some("/"), "/home/user/Pictures/Wallpapers"),
        ("/home/user/Pictures/Wallpapers", Some(""), "/home/user/Pictures/Wallpapers"),
    ];
    for (path, home, expected) in cases {
        assert_eq!(
            format_fixed_dir_display(Path::new(path), home.map(Path::new)),
            expected,
            "path={path:?} home={home:?}"
        );
    }
    assert_eq!(
        format_fixed_dir_display(wp, Some(Path::new("/home/user"))),
        "~/Pictures/Wallpapers"
    );
    assert_eq!(
        format_fixed_dir_display(
            Path::new("/home/user/\u{202E}Wallpapers\r\n"),
            Some(Path::new("/home/user")),
        ),
        "~/Wallpapers"
    );
}

#[test]
fn format_fixed_dir_display_rejects_partial_prefix_and_normalizes_separators() {
    let cases: [DirCase<'_>; 8] = [
        // Component-aware: `/home/user2` must not match `/home/user`.
        ("/home/user2/Walls", Some("/home/user"), "/home/user2/Walls"),
        ("/home/user/Walls", Some("/home/user/"), "~/Walls"),
        ("/home/user/Walls", Some("//"), "/home/user/Walls"),
        ("/home/user/Walls", Some("relative/home"), "/home/user/Walls"),
        ("Pictures/Wallpapers", Some("/home/user"), "Pictures/Wallpapers"),
        ("", Some("/home/user"), ""),
        ("/", Some("/home/user"), "/"),
        ("/home/user/.local/share/walls", Some("/home/user"), "~/.local/share/walls"),
    ];
    for (path, home, expected) in cases {
        assert_eq!(
            format_fixed_dir_display(Path::new(path), home.map(Path::new)),
            expected,
            "path={path:?} home={home:?}"
        );
    }
    assert_eq!(
        format_fixed_dir_display(
            Path::new("/home/user/a/../Walls"),
            Some(Path::new("/home/user")),
        ),
        "~/a/../Walls"
    );
}

#[test]
fn format_fixed_dir_display_handles_bidi_and_controls_in_home_and_path() {
    let bidi_home = Path::new("/home/\u{202E}user");
    assert_eq!(
        format_fixed_dir_display(Path::new("/home/\u{202E}user/Walls"), Some(bidi_home)),
        "~/Walls"
    );
    assert_eq!(
        format_fixed_dir_display(
            Path::new("/home/user/a\tb\r\nc\x07\x1b\u{2066}d\u{2069}\n"),
            Some(Path::new("/home/user")),
        ),
        "~/a b cd"
    );
    assert_eq!(
        format_fixed_dir_display(Path::new("/srv/\u{202E}wall\x7f\r\npaper"), None),
        "/srv/wall paper"
    );
    assert_eq!(format_fixed_dir_display(Path::new("  \t\r\n "), None), "");
}

#[test]
fn format_fixed_dir_display_preserves_special_shell_metacharacters() {
    let home = Path::new("/home/user");
    let path = Path::new("/home/user/My 'Wallpapers' & $100% \\ [壁纸] 🌅");
    assert_eq!(
        format_fixed_dir_display(path, Some(home)),
        "~/My 'Wallpapers' & $100% \\ [壁纸] 🌅"
    );
}

#[test]
fn sanitize_path_display_is_idempotent() {
    let samples = [
        "",
        "   ",
        "/srv/\u{202E}a\r\n\tb\x07\x7f\u{200B}c  ",
        "/home/user/壁纸 🦀",
        "\u{2066}\u{2069}\u{FEFF}\x1b",
    ];
    for raw in samples {
        let once = sanitize_path_display(raw);
        let twice = sanitize_path_display(&once);
        assert_eq!(once, twice, "not idempotent for {raw:?}");
    }
    let formatted = format_fixed_dir_display(
        Path::new("/home/user/\u{202E}Walls\t\n2026 "),
        Some(Path::new("/home/user")),
    );
    assert_eq!(sanitize_path_display(&formatted), formatted);
}

#[test]
fn item_fit_choices_cover_all_modes_with_pure_single_language_copy() {
    const {
        assert!(DEFAULT_VISIBLE_LIMIT == 72);
        assert!(DEFAULT_VISIBLE_LIMIT > 0);
        assert!(DEFAULT_VISIBLE_LIMIT.is_multiple_of(4));
        assert!(DEFAULT_VISIBLE_LIMIT <= 512);
        assert!(std::mem::size_of::<[FitChoice; 6]>() > 0);
    }

    let expected_order: [Option<WallpaperFitMode>; 6] = [
        None,
        Some(WallpaperFitMode::Auto),
        Some(WallpaperFitMode::Contain),
        Some(WallpaperFitMode::Cover),
        Some(WallpaperFitMode::Stretch),
        Some(WallpaperFitMode::Center),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let choices: [FitChoice; 6] = build_item_fit_choices(loc);
        for (i, (mode, label)) in choices.into_iter().enumerate() {
            assert_eq!(mode, expected_order[i]);
            assert!(!label.is_empty());
            assert_eq!(label.trim(), label);
            assert_eq!(sanitize_path_display(label), label);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, label),
                Ok(())
            );
        }
    }
}

#[test]
fn item_fit_choices_labels_are_unique_and_localized_across_locales() {
    let zh = build_item_fit_choices(UiLocale::ZhCn);
    let en = build_item_fit_choices(UiLocale::EnUs);

    for i in 0..6 {
        assert_eq!(zh[i].0, en[i].0, "mode order mismatch at {i}");
        assert_ne!(zh[i].1, en[i].1, "unlocalized label at {i}: {:?}", zh[i].1);
        for j in (i + 1)..6 {
            assert_ne!(zh[i].0, zh[j].0, "duplicate mode at {i}/{j}");
            assert_ne!(zh[i].1, zh[j].1, "duplicate ZhCn label at {i}/{j}");
            assert_ne!(en[i].1, en[j].1, "duplicate EnUs label at {i}/{j}");
        }
    }
}
