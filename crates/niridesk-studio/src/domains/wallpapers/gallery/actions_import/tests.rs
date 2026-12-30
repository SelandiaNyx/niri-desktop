//! Unit tests for `wallpapers::gallery::actions_import`.
//!
//! - **Covers**: Bidi/control/whitespace sanitization edge cases, canonical 17-code-point coverage,
//!   exhaustive C0/C1 control behavior, UTF-8/emoji truncation boundaries, idempotence, synthetic
//!   hostile filename inputs, cross-check against `domains::sanitize::sanitize_single_line`, and
//!   single-language purity + boundary formatting across all import, open-folder, and duplicate
//!   cleanup copy formatters.
//! - **Note**: existing gallery filter-chip tests remain untouched in `gallery/tests.rs`.
//! - **Constraints**: pure Rust, zero hardcoded host paths, zero `env::set_var`, zero GTK display.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::copy_and_sanitize::{
    IMPORT_ERROR_MAX_CHARS, format_dedupe_confirm_copy, format_dedupe_result_message,
    format_dedupe_scan_error_message, format_import_error_message, format_import_outcome_message,
    format_open_dir_error_message, sanitize_import_display_text,
};
use crate::domains::sanitize::{is_bidi_or_invisible_format, sanitize_single_line};
use crate::i18n_helpers::format_bytes_compact;

type ErrorFormatter = fn(&str, UiLocale) -> String;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control non-ASCII Unicode `White_Space` code points.
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const ERROR_FORMATTERS: [(&str, ErrorFormatter); 3] = [
    ("import", format_import_error_message),
    ("open_dir", format_open_dir_error_message),
    ("dedupe_scan", format_dedupe_scan_error_message),
];

const _: () = {
    assert!(IMPORT_ERROR_MAX_CHARS == 240);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(ALL_18_NON_CONTROL_UNICODE_WS.len() == 18);
    assert!(ERROR_FORMATTERS.len() == 3);
};

fn assert_clean_single_line_invariants(clean: &str, max_chars: usize) {
    assert!(
        clean.chars().count() <= max_chars,
        "exceeded {max_chars}: {clean:?}"
    );
    assert!(!clean.starts_with(' '), "leading space in {clean:?}");
    assert!(!clean.ends_with(' '), "trailing space in {clean:?}");
    assert!(!clean.contains("  "), "double space in {clean:?}");
    assert!(!clean.ends_with(" …"), "space before ellipsis in {clean:?}");
    assert!(
        !clean.chars().any(char::is_control),
        "control char in {clean:?}"
    );
    assert!(
        !clean.chars().any(is_bidi_or_invisible_format),
        "bidi/invisible char in {clean:?}"
    );
}

#[test]
fn sanitize_import_display_text_strips_bidi_controls_and_trims_before_ellipsis() {
    let dirty = "  \u{202E}wall/\u{2066}night\u{2069}\r\n\0\u{001B}\u{0085}\u{200E}\u{200F}\u{061C}   sky.png  ";
    let clean = sanitize_import_display_text(dirty, 240);
    assert_eq!(clean, "wall/night sky.png");
    assert_clean_single_line_invariants(&clean, 240);

    // Bare \r, \n, \t must collapse to ' ' BEFORE is_control() so words never glue together.
    assert_eq!(
        sanitize_import_display_text("line1\nline2\tcol\rend", 240),
        "line1 line2 col end"
    );
    // Truncation trims trailing space immediately before '…' and handles tiny bounds.
    assert_eq!(sanitize_import_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_import_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_import_display_text("hello", 5), "hello");
    assert_eq!(sanitize_import_display_text("hello", 1), "…");
    assert_eq!(sanitize_import_display_text("hello", 0), "");
}

#[test]
fn sanitize_import_display_text_strips_all_17_canonical_bidi_chars() {
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch));
        assert_eq!(sanitize_import_display_text(&ch.to_string(), 32), "");
        assert_eq!(
            sanitize_import_display_text(&format!("x{ch}y"), 32),
            "xy",
            "embedded U+{:04X} must drop without injecting space",
            ch as u32
        );
        assert_eq!(
            sanitize_import_display_text(&format!("a {ch} b"), 32),
            "a b",
            "space-wrapped U+{:04X} must collapse to single space",
            ch as u32
        );
        assert_eq!(
            sanitize_import_display_text(&format!("{ch}  ok  {ch}"), 32),
            "ok",
            "boundary U+{:04X} must not leave stray spaces",
            ch as u32
        );
    }
}

#[test]
fn sanitize_import_display_text_handles_all_65_controls_and_unicode_whitespace() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let got = sanitize_import_display_text(&format!("a{ch}b"), 32);
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(got, expected, "unexpected handling for U+{:04X}", ch as u32);
        assert_clean_single_line_invariants(&got, 32);
    }
    assert_eq!(seen, 65);

    // Non-control Unicode whitespace collapses to a single ASCII space and trims cleanly.
    assert_eq!(
        sanitize_import_display_text(
            "\u{00A0}\u{2003}alpha\u{2028}\u{2029}\u{3000}beta\u{00A0}",
            64
        ),
        "alpha beta"
    );
    assert_eq!(
        sanitize_import_display_text("   \t\r\n\u{00A0}\u{3000}\x00\x1b\u{202E}\u{FEFF}  ", 64),
        ""
    );
    assert_eq!(sanitize_import_display_text("", 64), "");
}

#[test]
fn sanitize_import_display_text_matches_canonical_including_vt_ff_nel() {
    for ch in ['\u{000B}', '\u{000C}', '\u{0085}'] {
        let sample = format!("foo{ch}bar");
        assert_eq!(
            sanitize_single_line(&sample, 32),
            "foo bar",
            "canonical sanitizer separates on U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_import_display_text(&sample, 32),
            "foo bar",
            "copy_and_sanitize.rs must collapse U+{:04X} to space like canonical",
            ch as u32
        );
    }

    let parity_cases = [
        ("", 0),
        ("", 16),
        ("abc", 0),
        ("a", 1),
        (" a ", 1),
        ("\u{200B}a\u{200B}", 1),
        ("\u{200B}ab", 1),
        ("🦀", 1),
        ("🦀a", 1),
        ("🦀é你", 3),
        ("🦀é你a", 3),
        ("你好世界", 4),
        ("你好世界测试", 4),
        ("a b", 2),
        ("a b c", 3),
        ("a b c", 4),
        ("a   b", 3),
        ("alpha \x07\u{200B}", 5),
        ("  \u{202E}line1\r\n\tline2\u{00A0}\x1b\x7f  ", 64),
    ];
    for (raw, cap) in parity_cases {
        let got = sanitize_import_display_text(raw, cap);
        assert_eq!(
            got,
            sanitize_single_line(raw, cap),
            "parity mismatch for {raw:?} cap={cap}"
        );
        assert_clean_single_line_invariants(&got, cap);
        assert_eq!(
            sanitize_import_display_text(&got, cap),
            got,
            "sanitizer must be idempotent for {raw:?} cap={cap}"
        );
    }
}

#[test]
fn sanitize_import_display_text_handles_extreme_bounds_safe_unicode_and_hostile_names() {
    assert_eq!(sanitize_import_display_text("ok", usize::MAX), "ok");
    // `\u{200A}` (HAIR SPACE) is Unicode whitespace so it collapses to ASCII `' '`, while the
    // adjacent non-whitespace non-Bidi chars are preserved verbatim.
    assert_eq!(
        sanitize_import_display_text("safe … \u{061B}\u{200A}\u{2010}\u{FFFD}", 64),
        "safe … \u{061B} \u{2010}\u{FFFD}"
    );

    let hostile = "wall 'quote' 100% & $VAR `id` \\ \u{202E}gnp.exe\x1b[31m\r\nnext";
    let clean = sanitize_import_display_text(hostile, 240);
    assert_eq!(clean, "wall 'quote' 100% & $VAR `id` \\ gnp.exe[31m next");
    assert_clean_single_line_invariants(&clean, 240);
}

#[test]
fn import_and_dedupe_copy_formatters_preserve_single_language_purity() {
    for loc in UiLocale::ALL {
        for newly_copied in [true, false] {
            for applied in [true, false] {
                let msg = format_import_outcome_message(newly_copied, applied, loc);
                assert_eq!(validate_single_language_copy(loc, msg), Ok(()));
            }
        }

        let sample_err = match loc {
            UiLocale::ZhCn => "文件路径异常\u{202E}\n请检查权限\t重试",
            UiLocale::EnUs => "Invalid file path\u{202E}\nCheck permissions\tretry",
        };
        for (name, fmt) in ERROR_FORMATTERS {
            let msg = fmt(sample_err, loc);
            assert_eq!(
                validate_single_language_copy(loc, &msg),
                Ok(()),
                "{name} ({loc:?})"
            );
            assert!(!msg.contains('\u{202E}'));
            assert!(!msg.contains('\n'));
            assert!(!msg.contains('\t'));
            match loc {
                UiLocale::ZhCn => assert!(msg.contains("文件路径异常 请检查权限 重试")),
                UiLocale::EnUs => {
                    assert!(msg.contains("Invalid file path Check permissions retry"))
                }
            }
        }

        let (heading, body, accept) = format_dedupe_confirm_copy(3, 4_194_304, loc);
        assert_eq!(validate_single_language_copy(loc, &heading), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &body), Ok(()));
        assert_eq!(validate_single_language_copy(loc, accept), Ok(()));

        for failed in [0, 2] {
            let res_msg = format_dedupe_result_message(3, failed, loc);
            assert_eq!(validate_single_language_copy(loc, &res_msg), Ok(()));
        }
    }
}

#[test]
fn error_formatters_bound_long_inputs_and_handle_empty_or_invisible_only() {
    for loc in UiLocale::ALL {
        let sep = match loc {
            UiLocale::ZhCn => "：",
            UiLocale::EnUs => ": ",
        };
        for (name, fmt) in ERROR_FORMATTERS {
            // Empty and invisible-only error strings remain single-language pure without panicking.
            for blank in ["", "   \r\n\t\x1b\u{202E}\u{FEFF}  "] {
                let msg = fmt(blank, loc);
                assert_eq!(
                    validate_single_language_copy(loc, &msg),
                    Ok(()),
                    "{name} blank"
                );
                assert!(!msg.chars().any(char::is_control));
                assert!(!msg.chars().any(is_bidi_or_invisible_format));
                assert!(
                    msg.ends_with(sep),
                    "expected clean empty tail for {name}: {msg:?}"
                );
            }

            // Oversized ASCII / CJK strings truncate strictly to IMPORT_ERROR_MAX_CHARS.
            let oversized = match loc {
                UiLocale::ZhCn => "错".repeat(400),
                UiLocale::EnUs => "e".repeat(400),
            };
            let msg = fmt(&oversized, loc);
            assert_eq!(
                validate_single_language_copy(loc, &msg),
                Ok(()),
                "{name} long"
            );
            assert!(msg.ends_with('…'));
            let tail = msg
                .split_once(sep)
                .map(|(_, rest)| rest)
                .unwrap_or_default();
            assert_eq!(
                tail.chars().count(),
                IMPORT_ERROR_MAX_CHARS,
                "{name} tail len"
            );

            // Oversized space-separated tokens never leave a space immediately before ellipsis.
            let spaced = match loc {
                UiLocale::ZhCn => "错误 ".repeat(120),
                UiLocale::EnUs => "error ".repeat(80),
            };
            let spaced_msg = fmt(&spaced, loc);
            assert_eq!(
                validate_single_language_copy(loc, &spaced_msg),
                Ok(()),
                "{name} spaced"
            );
            assert!(spaced_msg.ends_with('…'));
            assert!(!spaced_msg.ends_with(" …"));
            let spaced_tail = spaced_msg
                .split_once(sep)
                .map(|(_, rest)| rest)
                .unwrap_or_default();
            assert!(
                spaced_tail.chars().count() <= IMPORT_ERROR_MAX_CHARS,
                "{name} spaced tail len {} > {IMPORT_ERROR_MAX_CHARS}",
                spaced_tail.chars().count()
            );
        }
    }
}

#[test]
fn sanitize_import_display_text_collapses_all_18_non_control_unicode_ws_and_interleaved_bidi() {
    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(
            !ws.is_control() && !ws.is_ascii() && ws.is_whitespace(),
            "unexpected ws {ws:?}"
        );
        assert_eq!(
            sanitize_import_display_text(&ws.to_string().repeat(2), 32),
            ""
        );
        assert_eq!(sanitize_import_display_text(&format!("{ws}w{ws}"), 32), "w");
        let collapsed = sanitize_import_display_text(&format!("a{ws}{ws}b"), 32);
        assert_eq!(
            collapsed, "a b",
            "expected single space collapse for U+{:04X}",
            ws as u32
        );
        assert_eq!(collapsed, sanitize_single_line(&format!("a{ws}{ws}b"), 32));
        assert_clean_single_line_invariants(&collapsed, 32);
    }

    // Whitespace split by invisible Bidi/control chars still collapses to a single ASCII space.
    assert_eq!(
        sanitize_import_display_text("a\u{00A0}\u{202E}\x07\t\u{2006}\u{FEFF}b", 64),
        "a b"
    );
    assert_eq!(
        sanitize_import_display_text("\u{202E}\x00 \u{3000}x\u{2069}\x7f\n", 64),
        "x"
    );
}

#[test]
fn sanitize_import_display_text_boundary_codepoints_combining_marks_and_zwj() {
    // Code points immediately adjacent to stripped control/Bidi ranges are preserved verbatim.
    for keep in [
        '~',
        '\u{061B}',
        '\u{061D}',
        '\u{2010}',
        '\u{2061}',
        '\u{2065}',
        '\u{206A}',
        '\u{FEFE}',
        '\u{FFFD}',
        '\u{10FFFF}',
    ] {
        let s = format!("p{keep}q");
        assert_eq!(
            sanitize_import_display_text(&s, 64),
            s,
            "unexpected strip of {keep:?}"
        );
    }
    assert_eq!(
        sanitize_import_display_text("cafe\u{0301}", 64),
        "cafe\u{0301}"
    );
    assert_eq!(
        sanitize_import_display_text("\u{1F469}\u{200D}\u{1F4BB}", 64),
        "\u{1F469}\u{1F4BB}"
    );

    let mut huge = String::with_capacity(4096);
    huge.push_str("  \u{202E}");
    for i in 0..128 {
        huge.push('壁');
        huge.push(ALL_17_BIDI_CHARS[i % ALL_17_BIDI_CHARS.len()]);
        if i % 4 == 0 {
            huge.push(ALL_18_NON_CONTROL_UNICODE_WS[i % ALL_18_NON_CONTROL_UNICODE_WS.len()]);
        }
        huge.push('\x07');
        huge.push('🦀');
    }
    let once = sanitize_import_display_text(&huge, IMPORT_ERROR_MAX_CHARS);
    assert_eq!(
        sanitize_import_display_text(&once, IMPORT_ERROR_MAX_CHARS),
        once
    );
    assert_clean_single_line_invariants(&once, IMPORT_ERROR_MAX_CHARS);
    assert!(once.ends_with('…'));
}

#[test]
fn error_formatters_strip_all_17_bidi_65_controls_and_18_unicode_ws() {
    for loc in UiLocale::ALL {
        let (tok_a, tok_b, tok_c, sep) = match loc {
            UiLocale::ZhCn => ("甲", "乙", "丙", "："),
            UiLocale::EnUs => ("a", "b", "c", ": "),
        };
        let mut dirty = String::from(tok_a);
        dirty.extend(ALL_17_BIDI_CHARS);
        dirty.extend(ALL_18_NON_CONTROL_UNICODE_WS);
        dirty.push_str(tok_b);
        for ch in ('\u{0000}'..='\u{001F}')
            .chain(std::iter::once('\u{007F}'))
            .chain('\u{0080}'..='\u{009F}')
        {
            dirty.push(ch);
        }
        dirty.push_str(tok_c);
        let expected_tail = format!("{tok_a} {tok_b} {tok_c}");

        for (name, fmt) in ERROR_FORMATTERS {
            let msg = fmt(&dirty, loc);
            assert_eq!(
                validate_single_language_copy(loc, &msg),
                Ok(()),
                "{name} ({loc:?})"
            );
            assert!(!msg.chars().any(char::is_control), "{name} control leaked");
            assert!(
                !msg.chars().any(is_bidi_or_invisible_format),
                "{name} bidi leaked"
            );
            let tail = msg
                .split_once(sep)
                .map(|(_, rest)| rest)
                .unwrap_or_default();
            assert_eq!(tail, expected_tail, "{name} unexpected tail: {tail:?}");
            assert_clean_single_line_invariants(tail, IMPORT_ERROR_MAX_CHARS);
        }
    }
}

#[test]
fn import_outcome_messages_cover_all_8_combinations_distinctly() {
    let mut all_8: Vec<&'static str> = Vec::with_capacity(8);
    for loc in UiLocale::ALL {
        let msgs = [
            format_import_outcome_message(true, true, loc),
            format_import_outcome_message(false, true, loc),
            format_import_outcome_message(true, false, loc),
            format_import_outcome_message(false, false, loc),
        ];
        for (i, msg) in msgs.iter().enumerate() {
            assert!(!msg.trim().is_empty());
            assert_eq!(validate_single_language_copy(loc, msg), Ok(()));
            assert!(!msg.chars().any(char::is_control));
            assert!(!msg.chars().any(is_bidi_or_invisible_format));
            for (j, other) in msgs.iter().enumerate() {
                if i != j {
                    assert_ne!(msg, other, "outcomes {i} and {j} collided for {loc:?}");
                }
            }
            all_8.push(msg);
        }
        match loc {
            UiLocale::ZhCn => {
                assert!(msgs[1].contains("去重"));
                assert!(msgs[3].contains("去重"));
                // File import may succeed even when a running renderer
                // actively rejects playback. Never invent a transport failure.
                assert!(msgs[2].contains("已导入"));
                assert!(
                    msgs[2..]
                        .iter()
                        .all(|text| !text.contains("未连接") && !text.contains("已接收"))
                );
            }
            UiLocale::EnUs => {
                assert!(msgs[1].contains("deduplicated"));
                assert!(msgs[3].contains("deduplicated"));
                assert!(msgs[2].contains("imported"));
                assert!(
                    msgs[2..]
                        .iter()
                        .all(|text| !text.contains("unreachable") && !text.contains("accepted"))
                );
            }
        }
    }
    assert_eq!(all_8.len(), 8);
    for i in 0..all_8.len() {
        for j in (i + 1)..all_8.len() {
            assert_ne!(all_8[i], all_8[j], "cross-locale collision at {i}/{j}");
        }
    }
}

#[test]
fn dedupe_confirm_copy_handles_count_and_byte_size_boundaries() {
    let counts = [0_usize, 1, 3, 42, usize::MAX];
    let sizes: [(u64, &str); 8] = [
        (0, "0B"),
        (1023, "1023B"),
        (1024, "1KiB"),
        (1024 * 1024 - 1, "1.0MiB"),
        (4_194_304, "4.0MiB"),
        (1_u64 << 30, "1.00GiB"),
        (1_u64 << 40, "1.00TiB"),
        (u64::MAX, "16777216.00TiB"),
    ];

    for loc in UiLocale::ALL {
        let expected_accept = match loc {
            UiLocale::ZhCn => "移至回收站",
            UiLocale::EnUs => "Move to Trash",
        };
        for count in counts {
            for (bytes, expected_unit) in sizes {
                assert_eq!(format_bytes_compact(bytes), expected_unit);
                let (heading, body, accept) = format_dedupe_confirm_copy(count, bytes, loc);
                let count_s = count.to_string();
                assert!(
                    heading.contains(&count_s),
                    "heading missing {count_s}: {heading:?}"
                );
                assert!(body.contains(&count_s), "body missing {count_s}: {body:?}");
                assert!(
                    body.contains(expected_unit),
                    "body missing {expected_unit}: {body:?}"
                );
                assert!(!body.contains("NaN") && !body.contains("inf"));
                assert_eq!(accept, expected_accept);
                assert_eq!(validate_single_language_copy(loc, &heading), Ok(()));
                assert_eq!(validate_single_language_copy(loc, &body), Ok(()));
                assert_eq!(validate_single_language_copy(loc, accept), Ok(()));
                assert!(!heading.chars().any(is_bidi_or_invisible_format));
                assert!(!body.chars().any(is_bidi_or_invisible_format));
            }
        }
    }
}

#[test]
fn dedupe_result_message_handles_zero_partial_all_failed_and_max_counts() {
    let cases = [
        (0_usize, 0_usize),
        (1, 0),
        (5, 0),
        (0, 1),
        (3, 2),
        (0, usize::MAX),
        (usize::MAX, 0),
        (usize::MAX, usize::MAX),
    ];

    for loc in UiLocale::ALL {
        for (trashed, failed) in cases {
            let msg = format_dedupe_result_message(trashed, failed, loc);
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
            assert!(!msg.chars().any(char::is_control));
            assert!(!msg.chars().any(is_bidi_or_invisible_format));
            assert!(
                msg.contains(&trashed.to_string()),
                "missing trashed count: {msg:?}"
            );
            if failed == 0 {
                let fail_msg = format_dedupe_result_message(trashed, 1, loc);
                assert_ne!(msg, fail_msg);
            } else {
                assert!(
                    msg.contains(&failed.to_string()),
                    "missing failed count: {msg:?}"
                );
            }
        }
    }
}
