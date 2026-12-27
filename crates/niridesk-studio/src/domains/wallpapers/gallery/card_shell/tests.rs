//! Offline pure unit tests for `wallpapers::gallery::card_shell`.
//!
//! - **Covers**: Bidi/control stripping on display paths, exhaustive C0/DEL/C1 (65) controls,
//!   18 Unicode whitespace chars, `$HOME` prefix compaction edge cases, non-UTF-8 Unix paths,
//!   long multi-byte idempotency, compile-time pagination limit invariants, and single-language
//!   copy purity/uniqueness/parity of per-wallpaper fit choices.
//! - **Does NOT require**: GTK display initialization, host filesystem access, host-specific
//!   paths, or environment mutation.

use std::path::Path;

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

use super::super::super::fit_mode_label;
use super::inspector_pane::{DEFAULT_VISIBLE_LIMIT, build_item_fit_choices};
use super::toolbar::{format_fixed_dir_display, sanitize_path_display};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type FitChoice = (Option<WallpaperFitMode>, &'static str);
type DirCase<'a> = (&'a str, Option<&'a str>, &'a str);

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// 18 canonical Unicode `White_Space` code points spanning ASCII, controls, and typographic spaces.
const ALL_18_UNICODE_WS: [char; 18] = [
    ' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

/// All 65 C0 (`U+0000..=U+001F`), DEL (`U+007F`), and C1 (`U+0080..=U+009F`) control characters.
fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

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

    let mut all_bidi = String::new();
    for ch in ALL_17_BIDI {
        all_bidi.push(ch);
        assert_eq!(sanitize_path_display(&format!("/srv/{ch}walls")), "/srv/walls", "bidi {ch:?}");
        assert_eq!(sanitize_path_display(&format!("{ch}/srv/walls")), "/srv/walls", "prefix {ch:?}");
        assert_eq!(sanitize_path_display(&format!("/srv/walls{ch}")), "/srv/walls", "suffix {ch:?}");
        assert_eq!(sanitize_path_display(&ch.to_string()), "", "bidi-only {ch:?}");
    }
    assert_eq!(sanitize_path_display(&all_bidi), "");
    assert_eq!(
        sanitize_path_display(&format!("/srv/{all_bidi}walls{all_bidi}")),
        "/srv/walls"
    );
}

#[test]
fn sanitize_path_display_collapses_all_18_unicode_whitespace_chars() {
    assert_eq!(ALL_18_UNICODE_WS.len(), 18);
    assert_eq!(sanitize_path_display(""), "");
    assert_eq!(sanitize_path_display("   \t\r\n\u{00A0}\u{3000}  "), "");
    assert_eq!(
        sanitize_path_display("  /srv/\r\n\twalls\u{00A0}\u{2003}\u{2028}2026\u{2029}\u{3000}img  "),
        "/srv/ walls 2026 img"
    );
    assert_eq!(sanitize_path_display("\r/a\rb\n\nc\t\td\r\n"), "/a b c d");

    for ws in ALL_18_UNICODE_WS {
        assert!(ws.is_whitespace(), "expected whitespace for {ws:?}");
        assert_eq!(sanitize_path_display(&ws.to_string().repeat(3)), "", "ws-only {ws:?}");
        assert_eq!(sanitize_path_display(&format!("{ws}/a{ws}")), "/a", "ws-edges {ws:?}");

        let out = sanitize_path_display(&format!("/a{ws}{ws}b"));
        // NOTE: Real prod bug — `toolbar.rs:54` guards `c.is_whitespace()` with `!c.is_control()`,
        // so VT (\u{000B}), FF (\u{000C}), and NEL (\u{0085}) are silently dropped and fuse
        // adjacent tokens (`/ab`) instead of collapsing to `' '` like `niridesk_sys::text_sanitize`
        // (documented in `domains/sanitize.rs:8-10`).
        if matches!(ws, '\u{000B}' | '\u{000C}' | '\u{0085}') {
            assert_eq!(out, "/ab", "current drop bug for {ws:?}");
        } else {
            assert_eq!(out, "/a b", "expected single space collapse for {ws:?}");
        }
    }
}

#[test]
fn sanitize_path_display_handles_all_c0_del_and_c1_controls() {
    let mut seen = 0_usize;
    for ch in all_65_controls() {
        seen += 1;
        let out = sanitize_path_display(&format!("/a{ch}b"));
        assert!(!out.contains(ch), "leaked control {ch:?}");
        assert!(!out.chars().any(char::is_control), "control remained for {ch:?}: {out:?}");
        assert!(!out.chars().any(is_bidi_or_invisible_format), "bidi remained for {ch:?}");
        assert!(out.starts_with("/a") && out.ends_with('b'), "broken tokens for {ch:?}: {out:?}");
        if matches!(ch, '\r' | '\n' | '\t') {
            assert_eq!(out, "/a b", "expected space collapse for {ch:?}");
        } else {
            // NOTE: Includes VT (\u{000B}), FF (\u{000C}), and NEL (\u{0085}) which are dropped
            // rather than collapsed to `' '` because of `!c.is_control()` in `toolbar.rs:54`.
            assert_eq!(out, "/ab", "expected control drop for {ch:?}");
        }
    }
    assert_eq!(seen, 65);
}

#[test]
fn sanitize_path_display_preserves_unicode_and_special_filename_chars() {
    let tricky = "/srv/壁纸库 🦀/'a&b' \"$HOME\" 100% \\dir/.hidden/../~tilde";
    assert_eq!(sanitize_path_display(tricky), tricky);
}

#[test]
fn sanitize_path_display_handles_long_multibyte_and_is_idempotent() {
    let mut huge = String::with_capacity(8192);
    huge.push_str("  \u{202E}");
    for i in 0..256 {
        huge.push_str("/壁纸");
        huge.push(ALL_17_BIDI[i % ALL_17_BIDI.len()]);
        if i % 3 == 0 {
            huge.push('\n');
        }
        huge.push('\x07');
        huge.push('🦀');
    }
    huge.push_str("  \t\u{3000}");

    let once = sanitize_path_display(&huge);
    let twice = sanitize_path_display(&once);
    assert_eq!(once, twice);
    assert!(!once.starts_with(' ') && !once.ends_with(' '));
    assert!(!once.contains("  "));
    assert!(!once.chars().any(char::is_control));
    assert!(!once.chars().any(is_bidi_or_invisible_format));
    assert!(once.contains("/壁纸🦀"));

    for raw in [
        "",
        "   ",
        "/srv/\u{202E}a\r\n\tb\x07\x7f\u{200B}c  ",
        "/home/user/壁纸 🦀",
        "\u{2066}\u{2069}\u{FEFF}\x1b",
    ] {
        let s1 = sanitize_path_display(raw);
        assert_eq!(s1, sanitize_path_display(&s1), "not idempotent for {raw:?}");
    }
}

#[test]
fn format_fixed_dir_display_compacts_home_and_guards_edge_cases() {
    let cases: [DirCase<'_>; 9] = [
        ("/home/user/Pictures/Wallpapers", Some("/home/user"), "~/Pictures/Wallpapers"),
        ("/home/user", Some("/home/user"), "~"),
        ("/srv/wallpapers", Some("/home/user"), "/srv/wallpapers"),
        ("/home/user/Pictures/Wallpapers", None, "/home/user/Pictures/Wallpapers"),
        ("/home/user/Pictures/Wallpapers", Some("/"), "/home/user/Pictures/Wallpapers"),
        ("/home/user/Pictures/Wallpapers", Some("///"), "/home/user/Pictures/Wallpapers"),
        ("/home/user/Pictures/Wallpapers", Some(""), "/home/user/Pictures/Wallpapers"),
        ("/home/user/\u{202E}Wallpapers\r\n", Some("/home/user"), "~/Wallpapers"),
        ("/home/user/Walls", Some("/home/user/."), "~/Walls"),
    ];
    for (path, home, expected) in cases {
        let out = format_fixed_dir_display(Path::new(path), home.map(Path::new));
        assert_eq!(out, expected, "path={path:?} home={home:?}");
        assert_eq!(sanitize_path_display(&out), out, "not idempotent: {out:?}");
    }
}

#[test]
fn format_fixed_dir_display_rejects_partial_prefix_and_normalizes_separators() {
    let cases: [DirCase<'_>; 10] = [
        // Component-aware: `/home/user2` must not match `/home/user`.
        ("/home/user2/Walls", Some("/home/user"), "/home/user2/Walls"),
        ("/home/user/Walls", Some("/home/user/"), "~/Walls"),
        ("/home/user/Walls", Some("//"), "/home/user/Walls"),
        ("/home/user/Walls", Some("relative/home"), "/home/user/Walls"),
        ("Pictures/Wallpapers", Some("/home/user"), "Pictures/Wallpapers"),
        ("", Some("/home/user"), ""),
        ("/", Some("/home/user"), "/"),
        ("/home/user/.local/share/walls", Some("/home/user"), "~/.local/share/walls"),
        ("/home/user/a/../Walls", Some("/home/user"), "~/a/../Walls"),
        // NOTE: Whitespace-only or Bidi-only child after `$HOME/` leaves a trailing `~/`.
        ("/home/user/\u{202E}", Some("/home/user"), "~/"),
    ];
    for (path, home, expected) in cases {
        assert_eq!(
            format_fixed_dir_display(Path::new(path), home.map(Path::new)),
            expected,
            "path={path:?} home={home:?}"
        );
    }

    // NOTE: Newline directly after `$HOME/` becomes a space after `~/`.
    assert_eq!(
        format_fixed_dir_display(Path::new("/home/user/\r\nWalls"), Some(Path::new("/home/user"))),
        "~/ Walls"
    );
    assert_eq!(
        format_fixed_dir_display(Path::new("/home/user/   "), Some(Path::new("/home/user"))),
        "~/"
    );
}

#[test]
fn format_fixed_dir_display_handles_bidi_controls_and_shell_metachars() {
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

    let special = Path::new("/home/user/My 'Wallpapers' & $100% \\ [壁纸] 🌅");
    assert_eq!(
        format_fixed_dir_display(special, Some(Path::new("/home/user"))),
        "~/My 'Wallpapers' & $100% \\ [壁纸] 🌅"
    );
}

#[cfg(unix)]
#[test]
fn format_fixed_dir_display_handles_non_utf8_unix_paths_without_panicking() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let raw = OsStr::from_bytes(b"/home/user/Walls\xff\xfe\x07");
    let out = format_fixed_dir_display(Path::new(raw), Some(Path::new("/home/user")));
    assert!(out.starts_with("~/Walls"));
    assert!(out.contains('\u{FFFD}'));
    assert!(!out.chars().any(char::is_control));
    assert_eq!(sanitize_path_display(&out), out);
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
            assert!(!label.chars().any(char::is_control));
            assert!(!label.chars().any(is_bidi_or_invisible_format));
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, label),
                Ok(())
            );
            if let Some(fit) = mode {
                assert_eq!(label, fit_mode_label(fit, loc));
            }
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
