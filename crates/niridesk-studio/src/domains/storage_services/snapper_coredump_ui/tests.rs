//! Unit tests for `snapper_coredump_ui` Bidi/control sanitization and localized formatting.
//!
//! - **What this file owns**: Pure host-independent tests verifying whitespace-first single-line
//!   sanitization, multiline coredump clipboard sanitization, error toast bounds, constant
//!   invariants, and single-language copy compliance across `UiLocale::ALL`.
//! - **Explicitly does NOT own**: GTK display/widget tests or Polkit subprocess tests.
//! - **Safety & degradation boundaries**: Runs cleanly in headless CI without GTK, Snapper,
//!   host-specific paths, or environment mutation.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::sanitize::{
    COREDUMP_CLIPBOARD_MAX_CHARS, ERROR_DISPLAY_MAX_CHARS, LABEL_DISPLAY_MAX_CHARS,
    format_coredump_tile, format_diff_header, format_error_toast, format_restore_confirm_body,
    format_snapper_tile, sanitize_display_text, sanitize_multiline_text,
};

type SingleLineCase<'a> = (&'a str, usize, &'a str);
type MultilineCase<'a> = (&'a str, usize, &'a str);

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points.
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

#[test]
fn sanitize_display_text_strips_bidi_controls_and_collapses_whitespace_first() {
    let dirty =
        "  pre\u{202E}\n\tupgrade\r\n\x07\x1b\u{2066}check\u{2069}\u{061C}\u{200B}\u{FEFF}  ";
    assert_eq!(sanitize_display_text(dirty, 64), "pre upgrade check");
    assert_eq!(
        sanitize_display_text("\r\n\t\u{202E}\u{2066}\x00\x07\u{200B}", 64),
        ""
    );

    let cases: [SingleLineCase<'_>; 7] = [
        ("abcdef", 4, "abc…"),
        ("abcdef", 1, "…"),
        ("abcdef", 0, ""),
        ("你好世界", 3, "你好…"),
        ("🦀é你a", 3, "🦀é…"),
        ("alpha beta", 7, "alpha…"),
        ("a\u{00A0}\u{2003}\u{3000}b", 16, "a b"),
    ];
    for (raw, cap, expected) in cases {
        assert_eq!(
            sanitize_display_text(raw, cap),
            expected,
            "case {raw:?} cap={cap}"
        );
    }
}

#[test]
fn sanitize_display_text_exhaustively_handles_c0_c1_controls_and_all_bidi() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("x{ch}y");
        assert_eq!(sanitize_display_text(&wrapped, 16), "xy", "bidi {ch:?}");
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 16),
            "",
            "bidi-only {ch:?}"
        );
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let wrapped = format!("a{ch}b");
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_display_text(&wrapped, 16), expected, "ctrl {ch:?}");
    }
    assert_eq!(seen, 65);
    assert_eq!(sanitize_display_text("short", usize::MAX), "short");
}

#[test]
fn sanitize_multiline_text_preserves_lines_while_stripping_bidi_and_escapes() {
    let raw = "PID: 42\r\nComm: \u{202E}bad\x07\x1b[31mapp\u{2066}\n\tFrame #0\r\n\n";
    let clean = sanitize_multiline_text(raw, 256);
    assert_eq!(clean, "PID: 42\nComm: bad[31mapp\n\tFrame #0");
    assert!(!clean.contains('\u{202E}'));
    assert!(!clean.contains('\u{2066}'));
    assert!(!clean.contains('\x1b'));
    assert!(!clean.contains('\r'));

    for ch in ALL_17_BIDI {
        let wrapped = format!("top{ch}\nbottom");
        assert_eq!(
            sanitize_multiline_text(&wrapped, 64),
            "top\nbottom",
            "bidi {ch:?}"
        );
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    for ch in controls {
        let wrapped = format!("a{ch}b");
        let expected = match ch {
            '\t' => "a\tb",
            '\n' | '\r' => "a\nb",
            _ => "ab",
        };
        assert_eq!(
            sanitize_multiline_text(&wrapped, 16),
            expected,
            "ctrl {ch:?}"
        );
    }
}

#[test]
fn sanitize_multiline_text_normalizes_mixed_line_endings_and_trims_tail() {
    let cases: [MultilineCase<'_>; 9] = [
        ("a\rb", 16, "a\nb"),
        ("a\r\nb", 16, "a\nb"),
        ("a\n\rb", 16, "a\n\nb"),
        ("a\r\rb", 16, "a\n\nb"),
        ("a\r\r\nb", 16, "a\n\nb"),
        ("a\r\n\nb", 16, "a\n\nb"),
        ("a\r\x00\nb", 16, "a\n\nb"),
        ("a\r\u{200B}\nb", 16, "a\n\nb"),
        (
            "  indented\n\tline2  \t\r\n\u{00A0}\u{3000}",
            64,
            "  indented\n\tline2",
        ),
    ];
    for (raw, cap, expected) in cases {
        assert_eq!(sanitize_multiline_text(raw, cap), expected, "case {raw:?}");
    }
}

#[test]
fn sanitize_multiline_text_bounds_utf8_scalars_and_handles_edge_caps() {
    assert_eq!(sanitize_multiline_text("line1\nline2", 6), "line1…");
    assert_eq!(sanitize_multiline_text("line1", 5), "line1");
    assert_eq!(sanitize_multiline_text("line1", 4), "lin…");
    assert_eq!(sanitize_multiline_text("line1", 1), "…");
    assert_eq!(sanitize_multiline_text("a", 1), "a");
    assert_eq!(sanitize_multiline_text("🦀", 1), "🦀");
    assert_eq!(sanitize_multiline_text("🦀a", 1), "…");
    assert_eq!(sanitize_multiline_text("你好\n世界", 4), "你好…");
    assert_eq!(sanitize_multiline_text("你好\n世界", 5), "你好\n世界");
    assert_eq!(sanitize_multiline_text("line1", 0), "");
    assert_eq!(sanitize_multiline_text("abc def", 5), "abc…");
    assert_eq!(sanitize_multiline_text("keep", usize::MAX), "keep");

    // Truncating directly after trailing spaces, newlines, or tabs strips them before '…'.
    let cut_at_nl = sanitize_multiline_text("line1\nline2", 7);
    assert_eq!(cut_at_nl, "line1…");
    assert!(!cut_at_nl.contains("\n…"));

    let cut_at_tab = sanitize_multiline_text("a\tb\nc", 3);
    assert_eq!(cut_at_tab, "a…");
    assert!(!cut_at_tab.contains("\t…"));

    let cut_at_mixed_ws = sanitize_multiline_text("ab \t\ncd", 6);
    assert_eq!(cut_at_mixed_ws, "ab…");
    assert!(!cut_at_mixed_ws.contains(" …"));
    assert!(!cut_at_mixed_ws.contains("\t…"));
    assert!(!cut_at_mixed_ws.contains("\n…"));
}

#[test]
fn sanitize_multiline_text_handles_empty_whitespace_and_invisible_only() {
    let bidi_only: String = ALL_17_BIDI.iter().collect();
    assert_eq!(sanitize_multiline_text("", 64), "");
    assert_eq!(sanitize_multiline_text("   \t\r\n\u{00A0}\u{3000}", 64), "");
    assert_eq!(sanitize_multiline_text(&bidi_only, 64), "");
    assert_eq!(
        sanitize_multiline_text("\x00\x07\x1b\x7f\u{0085}\u{009F}", 64),
        ""
    );
}

#[test]
fn format_error_toast_sanitizes_bounds_and_falls_back_when_empty() {
    let exact = "e".repeat(ERROR_DISPLAY_MAX_CHARS);
    assert_eq!(format_error_toast(&exact, UiLocale::EnUs), exact);

    let overflow_one = "e".repeat(ERROR_DISPLAY_MAX_CHARS + 1);
    let cut_one = format_error_toast(&overflow_one, UiLocale::EnUs);
    assert_eq!(cut_one.chars().count(), ERROR_DISPLAY_MAX_CHARS);
    assert!(cut_one.ends_with('…'));

    let space_edge = format!("{} tail", "e".repeat(ERROR_DISPLAY_MAX_CHARS - 1));
    let space_cut = format_error_toast(&space_edge, UiLocale::EnUs);
    assert!(space_cut.ends_with('…'));
    assert!(!space_cut.ends_with(" …"));
    assert!(space_cut.chars().count() <= ERROR_DISPLAY_MAX_CHARS);

    let long_err = format!("err\u{202E}\t{}", "x".repeat(ERROR_DISPLAY_MAX_CHARS + 40));
    let toast = format_error_toast(&long_err, UiLocale::EnUs);
    assert_eq!(toast.chars().count(), ERROR_DISPLAY_MAX_CHARS);
    assert!(toast.ends_with('…'));
    assert!(!toast.contains('\u{202E}'));

    let zh_fallback = format_error_toast("\u{202E}\x07\n\t", UiLocale::ZhCn);
    let en_fallback = format_error_toast("\u{202E}\x07\n\t", UiLocale::EnUs);
    assert!(!zh_fallback.is_empty());
    assert!(!en_fallback.is_empty());
    assert_ne!(zh_fallback, en_fallback);
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &zh_fallback),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &en_fallback),
        Ok(())
    );
    assert_eq!(format_error_toast("", UiLocale::ZhCn), zh_fallback);
    assert_eq!(format_error_toast("   \r\n", UiLocale::EnUs), en_fallback);
}

#[test]
fn format_error_toast_handles_multibyte_errors_and_control_sequences() {
    let cjk = "错误".repeat(ERROR_DISPLAY_MAX_CHARS);
    let toast = format_error_toast(&cjk, UiLocale::ZhCn);
    assert_eq!(toast.chars().count(), ERROR_DISPLAY_MAX_CHARS);
    assert!(toast.ends_with('…'));

    let dirty = "Polkit\r\n\u{202E}denied\x07\x1b[31m!";
    assert_eq!(
        format_error_toast(dirty, UiLocale::EnUs),
        "Polkit denied[31m!"
    );
}

#[test]
fn format_snapper_tile_sanitizes_config_caps_length_and_counts() {
    let long_cfg = format!("cfg\u{202E}\n{}", "a".repeat(80));
    for loc in UiLocale::ALL {
        let tile = format_snapper_tile(loc, &long_cfg, 12);
        assert!(tile.contains("12"));
        assert!(!tile.contains('\u{202E}'));
        assert!(!tile.contains('\n'));
        assert!(tile.contains('…'));
        let cfg_part = tile.split(" · ").next().unwrap_or("");
        assert_eq!(cfg_part.chars().count(), 64);

        // Empty and invisible-only configs omit the leading separator and still report count.
        let empty_tile = format_snapper_tile(loc, "", 0);
        assert!(empty_tile.contains('0'));
        assert!(!empty_tile.contains(" · "));
        let inv_tile = format_snapper_tile(loc, "\u{202E}\u{200B}\x07\r\n", usize::MAX);
        assert!(inv_tile.contains(&usize::MAX.to_string()));
        assert!(!inv_tile.contains(" · "));
        assert!(!inv_tile.contains('\u{202E}'));
        assert!(!inv_tile.contains('\x07'));
        assert_eq!(validate_single_language_copy(loc, &empty_tile), Ok(()));
    }
    assert_eq!(format_snapper_tile(UiLocale::ZhCn, "", 0), "0 个快照");
    assert_eq!(format_snapper_tile(UiLocale::EnUs, "", 0), "0 snapshots");
    assert_eq!(
        format_snapper_tile(UiLocale::ZhCn, "root", 3),
        "root · 3 个快照"
    );
    assert_eq!(
        format_snapper_tile(UiLocale::EnUs, "root", 3),
        "root · 3 snapshots"
    );
}

#[test]
fn format_coredump_tile_covers_boundary_counts_sanitizes_size_and_locales() {
    assert_eq!(format_coredump_tile(UiLocale::ZhCn, 0, "0 B"), "0 个 · 0 B");
    assert_eq!(
        format_coredump_tile(UiLocale::EnUs, 0, "0 B"),
        "0 dumps · 0 B"
    );
    assert_eq!(
        format_coredump_tile(UiLocale::ZhCn, 1, "4.2 MB"),
        "1 个 · 4.2 MB"
    );
    assert_eq!(
        format_coredump_tile(UiLocale::EnUs, 1, "4.2 MB"),
        "1 dump · 4.2 MB"
    );
    let max_str = usize::MAX.to_string();
    assert!(format_coredump_tile(UiLocale::EnUs, usize::MAX, "99 GiB").contains(&max_str));
    assert!(format_coredump_tile(UiLocale::ZhCn, 42, "").contains("42"));

    let dirty_size = "4.2\u{202E}\r\n\t\x07\x1b MiB";
    assert_eq!(
        format_coredump_tile(UiLocale::ZhCn, 2, dirty_size),
        "2 个 · 4.2 MiB"
    );
    assert_eq!(
        format_coredump_tile(UiLocale::EnUs, 2, dirty_size),
        "2 dumps · 4.2 MiB"
    );

    let long_size = format!("{} GiB", "9".repeat(40));
    let capped = format_coredump_tile(UiLocale::EnUs, 3, &long_size);
    let size_part = capped.split(" · ").nth(1).unwrap_or("");
    assert_eq!(size_part.chars().count(), 32);
    assert!(size_part.ends_with('…'));
}

#[test]
fn format_diff_header_covers_boundary_ids_counts_and_single_language_copy() {
    for loc in UiLocale::ALL {
        for snap_id in [0_u32, 1, 7, u32::MAX] {
            for count in [0_usize, 1, 30, 31, usize::MAX] {
                let hdr = format_diff_header(loc, snap_id, count);
                assert_eq!(
                    validate_single_language_copy(loc, &hdr),
                    Ok(()),
                    "diff header copy violation for {loc:?}: {hdr:?}"
                );
                assert!(hdr.contains(&format!("#{snap_id}")));
                assert!(hdr.contains(&count.to_string()));
            }
        }
    }
}

#[test]
fn format_restore_confirm_body_sanitizes_and_bounds_long_hostile_paths() {
    let mut all_bidi_path = String::from("/etc/");
    all_bidi_path.extend(ALL_17_BIDI);
    all_bidi_path.push_str("conf\r\n\t\x07\x1bfile.d");

    let long_path = format!("/etc/{}.conf", "子目录/".repeat(60));
    let exact_path = format!("/{}", "p".repeat(LABEL_DISPLAY_MAX_CHARS - 1));

    for loc in UiLocale::ALL {
        let restore_body = format_restore_confirm_body(loc, 9, "/etc/\u{202E}foo\nbar.conf");
        assert!(!restore_body.contains('\u{202E}'));
        assert!(!restore_body.contains('\n'));
        assert!(restore_body.contains("#9"));
        assert!(restore_body.contains("/etc/foo bar.conf"));

        let bidi_body = format_restore_confirm_body(loc, 0, &all_bidi_path);
        for ch in ALL_17_BIDI {
            assert!(!bidi_body.contains(ch), "leaked bidi {ch:?}");
        }
        assert!(!bidi_body.contains('\r'));
        assert!(!bidi_body.contains('\n'));
        assert!(!bidi_body.contains('\x07'));
        assert!(!bidi_body.contains('\x1b'));
        assert!(bidi_body.contains("#0"));
        assert!(bidi_body.contains("/etc/conf file.d"));

        let exact_body = format_restore_confirm_body(loc, 42, &exact_path);
        assert!(exact_body.contains(&exact_path));
        assert!(!exact_body.contains('…'));

        let long_body = format_restore_confirm_body(loc, u32::MAX, &long_path);
        assert!(long_body.contains(&format!("#{}", u32::MAX)));
        assert!(long_body.contains('…'));

        let empty_body = format_restore_confirm_body(loc, 5, "");
        assert_eq!(validate_single_language_copy(loc, &empty_body), Ok(()));
    }
    assert_ne!(
        format_restore_confirm_body(UiLocale::ZhCn, 1, "/etc/hosts"),
        format_restore_confirm_body(UiLocale::EnUs, 1, "/etc/hosts")
    );
}

#[test]
fn clipboard_limit_and_display_constants_satisfy_invariants() {
    const {
        assert!(LABEL_DISPLAY_MAX_CHARS > 0);
        assert!(ERROR_DISPLAY_MAX_CHARS > 0);
        assert!(LABEL_DISPLAY_MAX_CHARS <= ERROR_DISPLAY_MAX_CHARS);
        assert!(ERROR_DISPLAY_MAX_CHARS < COREDUMP_CLIPBOARD_MAX_CHARS);
        assert!(COREDUMP_CLIPBOARD_MAX_CHARS == 32 * 1024);
    }

    let exact_payload = "f".repeat(COREDUMP_CLIPBOARD_MAX_CHARS);
    assert_eq!(
        sanitize_multiline_text(&exact_payload, COREDUMP_CLIPBOARD_MAX_CHARS).len(),
        COREDUMP_CLIPBOARD_MAX_CHARS
    );

    let oversized = format!(
        "\u{202E}{}\x07",
        "f".repeat(COREDUMP_CLIPBOARD_MAX_CHARS + 32)
    );
    let clamped = sanitize_multiline_text(&oversized, COREDUMP_CLIPBOARD_MAX_CHARS);
    assert_eq!(clamped.chars().count(), COREDUMP_CLIPBOARD_MAX_CHARS);
    assert!(clamped.ends_with('…'));
    assert!(!clamped.contains('\u{202E}'));
    assert!(!clamped.contains('\x07'));
}

#[test]
fn sanitize_display_text_collapses_all_18_non_control_unicode_ws_and_handles_edge_caps() {
    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert!(
            ch.is_whitespace() && !ch.is_control(),
            "expected non-control Unicode whitespace: {ch:?}"
        );
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_display_text(&wrapped, 16), "a b", "ws {ch:?}");
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 16),
            "",
            "ws-only {ch:?}"
        );
    }

    let mut combined = String::from("left");
    combined.extend(NON_CONTROL_UNICODE_WS_18);
    combined.push_str("right");
    assert_eq!(sanitize_display_text(&combined, 32), "left right");

    // Near-MAX caps must never overflow capacity calculations or panic.
    assert_eq!(sanitize_display_text("ok", usize::MAX / 4 + 1), "ok");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");
    assert_eq!(sanitize_display_text("ab   cd", 5), "ab cd");
    assert_eq!(sanitize_display_text("ab   cd", 4), "ab…");
}

#[test]
fn sanitize_multiline_text_handles_18_non_control_ws_and_prev_cr_edges() {
    for ch in NON_CONTROL_UNICODE_WS_18 {
        let wrapped = format!("a{ch}b");
        assert_eq!(
            sanitize_multiline_text(&wrapped, 16),
            wrapped,
            "multiline keeps internal non-control ws {ch:?}"
        );
        assert_eq!(
            sanitize_multiline_text(&format!("end{ch}"), 16),
            "end",
            "multiline trims trailing non-control ws {ch:?}"
        );
    }

    // `truncate_chars` pops any Unicode `char::is_whitespace()` before appending `'…'`.
    assert_eq!(sanitize_multiline_text("a\u{00A0}bc", 3), "a…");
    assert_eq!(sanitize_multiline_text("a\u{3000}bc", 3), "a…");

    let cr_cases: [MultilineCase<'_>; 6] = [
        ("\r", 16, ""),
        ("a\r", 16, "a"),
        ("a\r\n", 16, "a"),
        ("\r\nb", 16, "\nb"),
        ("a\r\t\nb", 16, "a\n\t\nb"),
        ("a\r\x07\nb", 16, "a\n\nb"),
    ];
    for (raw, cap, expected) in cr_cases {
        assert_eq!(
            sanitize_multiline_text(raw, cap),
            expected,
            "cr case {raw:?}"
        );
    }

    // Large cap near usize::MAX/4 must not overflow `saturating_mul(4)`.
    assert_eq!(
        sanitize_multiline_text("ok\nline2", usize::MAX / 4 + 1),
        "ok\nline2"
    );
}

#[test]
fn format_error_toast_handles_combined_hostile_invisible_payloads_and_exact_bounds() {
    let mut hostile_only = String::new();
    hostile_only.extend(ALL_17_BIDI);
    hostile_only.extend(NON_CONTROL_UNICODE_WS_18);
    hostile_only.extend(
        ('\u{0000}'..='\u{001F}')
            .chain(std::iter::once('\u{007F}'))
            .chain('\u{0080}'..='\u{009F}'),
    );

    for loc in UiLocale::ALL {
        let fallback = format_error_toast(&hostile_only, loc);
        assert!(!fallback.is_empty());
        assert_eq!(validate_single_language_copy(loc, &fallback), Ok(()));
    }

    let exact_minus_one = "e".repeat(ERROR_DISPLAY_MAX_CHARS - 1);
    assert_eq!(
        format_error_toast(&exact_minus_one, UiLocale::EnUs),
        exact_minus_one
    );
    let exact = "e".repeat(ERROR_DISPLAY_MAX_CHARS);
    assert_eq!(format_error_toast(&exact, UiLocale::EnUs), exact);
    let exact_plus_one = "e".repeat(ERROR_DISPLAY_MAX_CHARS + 1);
    let cut = format_error_toast(&exact_plus_one, UiLocale::EnUs);
    assert_eq!(cut.chars().count(), ERROR_DISPLAY_MAX_CHARS);
    assert!(cut.ends_with('…'));
}

#[test]
fn format_snapper_coredump_and_restore_cover_exact_length_and_grammar_notes() {
    // Snapper config cap = 64.
    let cfg_exact = "c".repeat(64);
    assert_eq!(
        format_snapper_tile(UiLocale::EnUs, &cfg_exact, 2),
        format!("{cfg_exact} · 2 snapshots")
    );
    let cfg_over = "c".repeat(65);
    let snapper_cut = format_snapper_tile(UiLocale::EnUs, &cfg_over, 2);
    let cfg_part = snapper_cut.split(" · ").next().unwrap_or("");
    assert_eq!(cfg_part.chars().count(), 64);
    assert!(cfg_part.ends_with('…'));

    let cfg_space = format!("{} x", "c".repeat(63));
    let snapper_space = format_snapper_tile(UiLocale::EnUs, &cfg_space, 2);
    assert!(snapper_space.starts_with(&format!("{}… · ", "c".repeat(63))));

    let cjk_cfg_exact = "配".repeat(64);
    assert_eq!(
        format_snapper_tile(UiLocale::ZhCn, &cjk_cfg_exact, 5),
        format!("{cjk_cfg_exact} · 5 个快照")
    );

    // English formatters use singular nouns when `count == 1`.
    assert_eq!(
        format_snapper_tile(UiLocale::EnUs, "root", 1),
        "root · 1 snapshot"
    );
    assert_eq!(format_snapper_tile(UiLocale::EnUs, "", 1), "1 snapshot");
    assert_eq!(
        format_diff_header(UiLocale::EnUs, 3, 1),
        "Snapshot #3 diff: 1 changed file (30 per page)"
    );

    // `format_coredump_tile` omits " · " when `size_label` is empty or invisible-only.
    assert_eq!(format_coredump_tile(UiLocale::ZhCn, 7, ""), "7 个");
    assert_eq!(
        format_coredump_tile(UiLocale::EnUs, 7, "\u{202E}\x07"),
        "7 dumps"
    );
    assert_eq!(format_coredump_tile(UiLocale::EnUs, 1, ""), "1 dump");

    // Coredump size cap = 32.
    let size_exact = "s".repeat(32);
    assert_eq!(
        format_coredump_tile(UiLocale::EnUs, 4, &size_exact),
        format!("4 dumps · {size_exact}")
    );
    let size_space = format!("{} B", "9".repeat(31));
    let cd_space = format_coredump_tile(UiLocale::EnUs, 4, &size_space);
    assert!(cd_space.ends_with(&format!("{}…", "9".repeat(31))));

    // Restore confirm body path cap = LABEL_DISPLAY_MAX_CHARS.
    let path_space = format!("/{} x", "p".repeat(LABEL_DISPLAY_MAX_CHARS - 2));
    let restore_space = format_restore_confirm_body(UiLocale::EnUs, 1, &path_space);
    assert!(restore_space.contains(&format!("/{}…", "p".repeat(LABEL_DISPLAY_MAX_CHARS - 2))));
    assert!(!restore_space.contains(" …"));

    let path_over = format!("/{}", "p".repeat(LABEL_DISPLAY_MAX_CHARS));
    let restore_over = format_restore_confirm_body(UiLocale::EnUs, 0, &path_over);
    assert!(restore_over.contains('…'));
    assert!(restore_over.contains("#0"));

    // Clipboard exact boundary (-1 / exact / +1).
    let cb_minus = "f".repeat(COREDUMP_CLIPBOARD_MAX_CHARS - 1);
    assert_eq!(
        sanitize_multiline_text(&cb_minus, COREDUMP_CLIPBOARD_MAX_CHARS).len(),
        COREDUMP_CLIPBOARD_MAX_CHARS - 1
    );
    let cb_plus = "f".repeat(COREDUMP_CLIPBOARD_MAX_CHARS + 1);
    let cb_cut = sanitize_multiline_text(&cb_plus, COREDUMP_CLIPBOARD_MAX_CHARS);
    assert_eq!(cb_cut.chars().count(), COREDUMP_CLIPBOARD_MAX_CHARS);
    assert!(cb_cut.ends_with('…'));
}
