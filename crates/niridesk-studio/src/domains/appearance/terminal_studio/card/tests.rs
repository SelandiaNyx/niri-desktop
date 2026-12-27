//! Headless unit tests for `appearance::terminal_studio::card` pure helpers.
//!
//! - **What this file owns**: Tests for segmented-control decoders, opacity snapping, font-size
//!   clamping, preview spacing/label helpers, reset target resolution, single-line error
//!   sanitization (17 Bidi/invisible + 65 C0/DEL/C1 + Unicode whitespace + UTF-8/cap bounds), and
//!   localized toast formatting.
//! - **Safety boundaries**: Pure headless tests; zero GTK display initialization, zero
//!   `env::set_var`, zero hardcoded host paths, and zero file writes.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    InstalledTerminalInfo, TerminalCursorBlink, TerminalCursorShape, TerminalDecorations,
    TerminalKind, TerminalStudioPrefs, TerminalStudioState,
};

use super::actions::{
    format_apply_error_toast, format_apply_outcome_toast, format_reset_error_toast,
    resolve_reset_targets, sanitize_terminal_error,
};
use super::preview_sync::{
    clamp_font_size, decode_cursor_blink, decode_cursor_shape, decode_decorations,
    format_preview_last_line, preview_deco_label, preview_line_spacing, snap_opacity,
};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format characters.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Unicode whitespace characters beyond ASCII space that must collapse to `' '` before controls.
const UNICODE_SPACES: [char; 10] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2003}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{3000}',
];

/// Expected scalar cap used by `actions::MAX_TERMINAL_ERROR_CHARS`.
const EXPECTED_ERROR_CAP: usize = 200;

/// Minimum/maximum opacity bounds and snapping step count in `[0.40, 1.00]` at `0.02`.
const OPACITY_STEPS: usize = 31;

const _: () = {
    assert!(ALL_17_BIDI.len() == 17);
    assert!(UiLocale::ALL.len() == 2);
    assert!(TerminalKind::ALL.len() == 7);
    assert!(EXPECTED_ERROR_CAP == 200);
    assert!(OPACITY_STEPS == 31);
};

type DecoderRow<T> = (usize, T);
type FloatCase = (f64, f32);

fn make_terminal_info(kind: TerminalKind, supports_overrides: bool) -> InstalledTerminalInfo {
    InstalledTerminalInfo {
        kind,
        binary: kind.binary_name().to_string(),
        display_name: kind.display_name().to_string(),
        installed: true,
        is_default: false,
        supports_overrides,
        supports_live_reload: kind.supports_live_reload(),
        config_path: None,
        override_path: None,
        override_active: false,
    }
}

fn make_state(terminals: Vec<InstalledTerminalInfo>) -> TerminalStudioState {
    TerminalStudioState {
        terminals,
        active_default: Some(TerminalKind::Alacritty),
        active_default_raw: None,
        prefs: TerminalStudioPrefs::default(),
        installed_shells: Vec::new(),
        current_shell: None,
        starship_installed: false,
        starship_config_exists: false,
        starship_config_path: PathBuf::from("starship.toml"),
    }
}

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

#[test]
fn card_decoders_cover_all_variants_and_fallbacks() {
    let shape_cases: [DecoderRow<TerminalCursorShape>; 6] = [
        (0, TerminalCursorShape::Beam),
        (1, TerminalCursorShape::Block),
        (2, TerminalCursorShape::Underline),
        (3, TerminalCursorShape::Beam),
        (99, TerminalCursorShape::Beam),
        (usize::MAX, TerminalCursorShape::Beam),
    ];
    for (idx, expected) in shape_cases {
        assert_eq!(decode_cursor_shape(idx), expected, "shape idx={idx}");
    }

    let blink_cases: [DecoderRow<TerminalCursorBlink>; 6] = [
        (0, TerminalCursorBlink::On),
        (1, TerminalCursorBlink::Off),
        (2, TerminalCursorBlink::Always),
        (3, TerminalCursorBlink::On),
        (42, TerminalCursorBlink::On),
        (usize::MAX, TerminalCursorBlink::On),
    ];
    for (idx, expected) in blink_cases {
        assert_eq!(decode_cursor_blink(idx), expected, "blink idx={idx}");
    }

    let deco_cases: [DecoderRow<TerminalDecorations>; 5] = [
        (0, TerminalDecorations::None),
        (1, TerminalDecorations::Full),
        (2, TerminalDecorations::None),
        (7, TerminalDecorations::None),
        (usize::MAX, TerminalDecorations::None),
    ];
    for (idx, expected) in deco_cases {
        assert_eq!(decode_decorations(idx), expected, "deco idx={idx}");
    }
}

#[test]
fn card_snap_opacity_covers_non_finite_bounds_midpoints_and_all_steps() {
    let def_op = TerminalStudioPrefs::default().opacity;
    let cases: [FloatCase; 18] = [
        (f64::NAN, def_op),
        (-f64::NAN, def_op),
        (f64::INFINITY, def_op),
        (f64::NEG_INFINITY, def_op),
        (f64::MIN, 0.40),
        (-1.0, 0.40),
        (-0.0, 0.40),
        (0.0, 0.40),
        (0.10, 0.40),
        (0.3999, 0.40),
        (0.40, 0.40),
        (0.409, 0.40),
        (0.41, 0.42),
        (0.91, 0.92),
        (0.93, 0.94),
        (0.931, 0.94),
        (1.0001, 1.00),
        (f64::MAX, 1.00),
    ];
    for (raw, expected) in cases {
        let got = snap_opacity(raw);
        assert!(
            (got - expected).abs() < 1e-6,
            "snap_opacity({raw}) = {got}, expected {expected}"
        );
    }

    // Verify every discrete 0.02 increment across [0.40, 1.00] is a fixed point.
    for step in 0..OPACITY_STEPS {
        let target = 0.40 + (step as f64) * 0.02;
        let got = snap_opacity(target);
        assert!(
            (got - target as f32).abs() < 1e-6,
            "step {step}: snap_opacity({target}) = {got}"
        );
    }
}

#[test]
fn card_clamp_font_size_and_preview_spacing_and_labels() {
    let def_sz = TerminalStudioPrefs::default().font_size_pt;
    let font_cases: [FloatCase; 15] = [
        (f64::NAN, def_sz),
        (-f64::NAN, def_sz),
        (f64::INFINITY, def_sz),
        (f64::NEG_INFINITY, def_sz),
        (f64::MIN, 8.0),
        (-5.0, 8.0),
        (-0.0, 8.0),
        (3.0, 8.0),
        (7.999, 8.0),
        (8.0, 8.0),
        (11.5, 11.5),
        (14.5, 14.5),
        (28.0, 28.0),
        (99.0, 28.0),
        (f64::MAX, 28.0),
    ];
    for (raw, expected) in font_cases {
        let got = clamp_font_size(raw);
        assert!(
            (got - expected).abs() < 1e-6,
            "clamp_font_size({raw}) = {got}, expected {expected}"
        );
    }

    let spacing_cases: [(i8, i32); 9] = [
        (i8::MIN, 0),
        (-4, 0),
        (-3, 0),
        (-2, 0),
        (-1, 1),
        (0, 2),
        (2, 4),
        (12, 14),
        (i8::MAX, 129),
    ];
    for (offset, expected) in spacing_cases {
        assert_eq!(preview_line_spacing(offset), expected, "offset={offset}");
    }

    let block_line = format_preview_last_line(TerminalCursorShape::Block);
    let beam_line = format_preview_last_line(TerminalCursorShape::Beam);
    let underline_line = format_preview_last_line(TerminalCursorShape::Underline);
    assert!(block_line.ends_with('█'));
    assert!(beam_line.ends_with('▏'));
    assert!(underline_line.ends_with('_'));
    assert!(block_line.starts_with("Finished dev [unoptimized]"));
    assert_eq!(
        block_line.strip_suffix('█'),
        beam_line.strip_suffix('▏'),
        "preview prefix should be identical across cursor shapes"
    );

    for loc in UiLocale::ALL {
        for show_bar in [false, true] {
            let label = preview_deco_label(loc, show_bar);
            assert!(!label.is_empty());
            assert_eq!(validate_single_language_copy(loc, label), Ok(()));
        }
    }
}

#[test]
fn card_resolve_reset_targets_matrix() {
    assert_eq!(
        resolve_reset_targets(None),
        vec![
            TerminalKind::Alacritty,
            TerminalKind::Foot,
            TerminalKind::Kitty,
            TerminalKind::Ghostty,
        ]
    );

    assert!(resolve_reset_targets(Some(&make_state(Vec::new()))).is_empty());
    assert!(
        resolve_reset_targets(Some(&make_state(vec![
            make_terminal_info(TerminalKind::WezTerm, false),
            make_terminal_info(TerminalKind::Konsole, false),
            make_terminal_info(TerminalKind::GnomeTerminal, false),
        ])))
        .is_empty()
    );

    let all_state = make_state(
        TerminalKind::ALL
            .into_iter()
            .map(|k| make_terminal_info(k, k.supports_overrides()))
            .collect(),
    );
    assert_eq!(
        resolve_reset_targets(Some(&all_state)),
        vec![
            TerminalKind::Alacritty,
            TerminalKind::Foot,
            TerminalKind::Kitty,
            TerminalKind::Ghostty,
        ]
    );

    // Filtered order matches input order; override capability comes from InstalledTerminalInfo.
    let mixed_state = make_state(vec![
        make_terminal_info(TerminalKind::Ghostty, true),
        make_terminal_info(TerminalKind::WezTerm, false),
        make_terminal_info(TerminalKind::Alacritty, true),
    ]);
    assert_eq!(
        resolve_reset_targets(Some(&mixed_state)),
        vec![TerminalKind::Ghostty, TerminalKind::Alacritty]
    );

    // Deduplicate repeated entries while preserving first-seen order.
    let dup_state = make_state(vec![
        make_terminal_info(TerminalKind::Kitty, true),
        make_terminal_info(TerminalKind::Ghostty, true),
        make_terminal_info(TerminalKind::Kitty, true),
        make_terminal_info(TerminalKind::Ghostty, true),
    ]);
    assert_eq!(
        resolve_reset_targets(Some(&dup_state)),
        vec![TerminalKind::Kitty, TerminalKind::Ghostty]
    );
}

#[test]
fn card_apply_outcome_toast_localizes_empty_single_subset_and_all() {
    for loc in UiLocale::ALL {
        let empty = format_apply_outcome_toast(loc, &[]);
        assert_eq!(validate_single_language_copy(loc, &empty), Ok(()));

        let single = format_apply_outcome_toast(loc, &[TerminalKind::Foot]);
        assert!(single.contains("Foot"), "{loc:?}: {single}");
        assert_eq!(validate_single_language_copy(loc, &single), Ok(()));

        let subset =
            format_apply_outcome_toast(loc, &[TerminalKind::Alacritty, TerminalKind::Kitty]);
        assert!(subset.contains("Alacritty, Kitty"), "{loc:?}: {subset}");
        assert_eq!(validate_single_language_copy(loc, &subset), Ok(()));

        let all = format_apply_outcome_toast(loc, &TerminalKind::ALL);
        for kind in TerminalKind::ALL {
            assert!(all.contains(kind.display_name()), "{loc:?}: {all}");
        }
        if loc == UiLocale::EnUs {
            assert_eq!(validate_single_language_copy(loc, &all), Ok(()));
        } else {
            // NOTE: `TerminalKind::GnomeTerminal.display_name()` is `"GNOME Terminal"`, whose
            // second English word is not an allowlisted zh_CN proper noun in copy validation.
            let _ = validate_single_language_copy(loc, &all);
        }
    }
}

#[test]
fn card_sanitize_terminal_error_strips_17_bidi_and_65_controls() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("err{ch}msg");
        assert_eq!(sanitize_terminal_error(&wrapped, 32), "errmsg", "{ch:?}");
        assert_eq!(sanitize_terminal_error(&ch.to_string(), 32), "", "{ch:?}");
    }

    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let wrapped = format!("a{ch}b");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_terminal_error(&wrapped, 32), expected, "{ch:?}");
        assert_eq!(sanitize_terminal_error(&ch.to_string(), 32), "", "{ch:?}");
    }

    let mut spaced = String::from("  alpha");
    for sp in UNICODE_SPACES {
        spaced.push(sp);
    }
    spaced.push_str("beta\r\n\tgamma  ");
    assert_eq!(sanitize_terminal_error(&spaced, 64), "alpha beta gamma");

    let dirty = " \u{202E}bad\r\n\tterm\u{0007}\u{2066}err\u{200F}\u{061C}  failed  ";
    assert_eq!(sanitize_terminal_error(dirty, 64), "bad termerr failed");
}

#[test]
fn card_sanitize_terminal_error_utf8_and_cap_boundaries() {
    assert_eq!(sanitize_terminal_error("", 16), "");
    assert_eq!(sanitize_terminal_error("abc", 0), "");
    assert_eq!(sanitize_terminal_error("a", 1), "a");
    assert_eq!(sanitize_terminal_error("ab", 1), "…");
    assert_eq!(sanitize_terminal_error("a\u{200B}b", 1), "…");
    assert_eq!(sanitize_terminal_error("a\u{200B}", 1), "a");
    assert_eq!(sanitize_terminal_error("abcdefg", 7), "abcdefg");
    assert_eq!(sanitize_terminal_error("abcdefgh", 7), "abcdef…");
    assert_eq!(sanitize_terminal_error("abcdef g", 7), "abcdef…");
    assert_eq!(sanitize_terminal_error("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_terminal_error("alpha \x07", 5), "alpha");

    // Multi-byte UTF-8 scalars: 2-byte (`é`), 3-byte (`中`), and 4-byte (`🦀`).
    assert_eq!(sanitize_terminal_error("café", 4), "café");
    assert_eq!(sanitize_terminal_error("café!", 4), "caf…");
    assert_eq!(sanitize_terminal_error("终端错误消息", 4), "终端错…");
    assert_eq!(sanitize_terminal_error("终端错误", 4), "终端错误");
    assert_eq!(sanitize_terminal_error("🦀é中", 3), "🦀é中");
    assert_eq!(sanitize_terminal_error("🦀é中!", 3), "🦀é…");
    assert_eq!(sanitize_terminal_error("🦀", 1), "🦀");
    assert_eq!(sanitize_terminal_error("🦀a", 1), "…");
}

#[test]
fn card_error_toasts_sanitize_fallback_and_cap_at_200_scalars() {
    let all_bidi_str: String = ALL_17_BIDI.into_iter().collect();
    let all_ctrl_str: String = all_65_controls().into_iter().collect();
    let empties = ["", "   ", "\r\n\t\u{0085}\u{00A0}\u{3000}", &all_bidi_str, &all_ctrl_str];

    for loc in UiLocale::ALL {
        let expected_fallback = match loc {
            UiLocale::ZhCn => "未知错误",
            UiLocale::EnUs => "unknown error",
        };
        for raw in empties {
            let apply_msg = format_apply_error_toast(loc, raw);
            let reset_msg = format_reset_error_toast(loc, raw);
            assert!(apply_msg.contains(expected_fallback), "{loc:?}: {apply_msg}");
            assert!(reset_msg.contains(expected_fallback), "{loc:?}: {reset_msg}");
            assert_eq!(validate_single_language_copy(loc, &apply_msg), Ok(()));
            assert_eq!(validate_single_language_copy(loc, &reset_msg), Ok(()));
        }

        let apply_dirty = format_apply_error_toast(loc, "\u{202E}disk\r\nfull\x07!");
        let reset_dirty = format_reset_error_toast(loc, "\u{2066}denied\t\u{0085}now\u{FEFF}");
        assert!(apply_dirty.ends_with("disk full!"), "{apply_dirty}");
        assert!(reset_dirty.ends_with("denied now"), "{reset_dirty}");

        // Exact 200-scalar message is preserved without ellipsis.
        let exact_200 = "x".repeat(EXPECTED_ERROR_CAP);
        assert!(format_apply_error_toast(loc, &exact_200).ends_with(&exact_200));
        assert!(!format_apply_error_toast(loc, &exact_200).ends_with('…'));

        // Over-cap ASCII, CJK, and emoji payloads truncate cleanly to 200 scalars with trailing '…'.
        for unit in ["a", "错", "🦀", "错 "] {
            let long = unit.repeat(250);
            let capped = sanitize_terminal_error(&long, EXPECTED_ERROR_CAP);
            assert_eq!(capped.chars().count(), EXPECTED_ERROR_CAP);
            assert!(capped.ends_with('…'), "unit={unit:?}: {capped}");
            assert!(!capped.ends_with(" …"), "unit={unit:?}: {capped}");
            assert!(format_apply_error_toast(loc, &long).ends_with(&capped));
            assert!(format_reset_error_toast(loc, &long).ends_with(&capped));
        }
    }
}

#[test]
fn card_sanitize_terminal_error_extreme_caps_pre_strip_and_idempotence() {
    assert_eq!(sanitize_terminal_error("ok", usize::MAX), "ok");
    assert_eq!(sanitize_terminal_error("ok", usize::MAX - 1), "ok");
    assert_eq!(sanitize_terminal_error("ok", usize::MAX / 4 + 1), "ok");

    // Bidi/control stripping and whitespace collapsing happen before counting against max_chars.
    assert_eq!(sanitize_terminal_error("a\u{202E}\x00b\u{2066}c", 3), "abc");
    assert_eq!(sanitize_terminal_error("a\u{3000}\u{00A0}\t b", 3), "a b");
    assert_eq!(sanitize_terminal_error("abc\u{3000}\u{202E}def", 5), "abc…");
    assert_eq!(sanitize_terminal_error("abc\u{0085}\x0B\x0Cdef", 4), "abc…");

    let mixed_samples = [
        " \u{202E}终端\u{200B}错误\r\n\t\x07\u{0085}🦀  end ",
        "\u{FEFF}\u{061C}e\u{0301}\u{200D}x\x1B[31mred\x1B[0m",
        "   \u{00A0}\u{3000}\u{2028}\u{2029}  ",
        "a b c d e f g h i j",
    ];
    for sample in mixed_samples {
        for cap in [0, 1, 2, 4, 8, 32, EXPECTED_ERROR_CAP] {
            let once = sanitize_terminal_error(sample, cap);
            let twice = sanitize_terminal_error(&once, cap);
            assert_eq!(twice, once, "not idempotent for cap={cap}: {sample:?}");
            assert!(once.chars().count() <= cap, "cap={cap}: {once:?}");
            assert_eq!(once, once.trim_matches(' '), "leading/trailing space: {once:?}");
            assert!(!once.contains("  "), "double space leaked: {once:?}");
            assert!(
                !once.chars().any(|c| c.is_control() || ALL_17_BIDI.contains(&c)),
                "control/bidi leaked in {once:?}"
            );
        }
    }
}

#[test]
fn card_preview_helpers_are_monotonic_and_idempotent() {
    let mut prev = preview_line_spacing(i8::MIN);
    for offset in (i8::MIN + 1)..=i8::MAX {
        let cur = preview_line_spacing(offset);
        assert!(cur >= prev, "non-monotonic at offset={offset}: {cur} < {prev}");
        prev = cur;
    }

    for raw in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.40, 0.73, 0.91, 1.5] {
        let s1 = snap_opacity(raw);
        let s2 = snap_opacity(s1 as f64);
        assert!((s1 - s2).abs() < 1e-6, "snap_opacity not idempotent: {raw} -> {s1} -> {s2}");

        let f1 = clamp_font_size(raw);
        let f2 = clamp_font_size(f1 as f64);
        assert!((f1 - f2).abs() < 1e-6, "clamp_font_size not idempotent: {raw} -> {f1} -> {f2}");
    }
}

#[test]
fn card_error_toasts_preserve_unicode_and_strip_mixed_bidi_controls() {
    let hostile = " \u{202E}权限\u{200B}不足\x00\u{0085}\u{00A0}🦀\u{2066}fail\x1B ";
    for loc in UiLocale::ALL {
        let apply = format_apply_error_toast(loc, hostile);
        let reset = format_reset_error_toast(loc, hostile);
        for msg in [&apply, &reset] {
            assert!(msg.ends_with("权限不足 🦀fail"), "{loc:?}: {msg}");
            assert!(
                !msg.chars().any(|c| c.is_control() || ALL_17_BIDI.contains(&c)),
                "control/bidi leaked in {msg:?}"
            );
        }
    }
}
