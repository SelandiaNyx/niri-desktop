//! Unit tests for `packages_security::repo_upgrade::repo_search` helpers and guards.
//!
//! - **Owns**: pure offline unit tests covering canonical 17-char Bidi/invisible stripping,
//!   exhaustive 65-control C0/DEL/C1 and 19-char Unicode whitespace sanitization, UTF-8/cap
//!   truncation matrices, optional metadata helpers, multi-line upgrade log tail bounds,
//!   `SearchGenState` monotonic stale-drop semantics, query validation, and single-language copy.
//! - **Does NOT own**: GTK widget creation or live `pacman`/`paru`/`yay` execution.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::PackageOpOutcome;

use crate::domains::sanitize::is_bidi_or_invisible_format;

use super::helpers::{
    MAX_AUR_HELPER_DISPLAY_CHARS, MAX_ERROR_DISPLAY_CHARS, MAX_LOG_LINE_DISPLAY_CHARS,
    MAX_LOG_TAIL_LINES, MAX_REPO_SEARCH_QUERY_BYTES, MAX_REPO_SEARCH_RESULTS, MAX_SEARCH_TERMS,
    MAX_SNAP_ID_DISPLAY_CHARS, SearchGenState, SearchQueryError, format_repo_search_error,
    format_repo_search_summary, format_search_query_error, format_upgrade_result_banner,
    sanitize_aur_helper_display, sanitize_display_text, sanitize_snapshot_id_display,
    sanitize_upgrade_log_tail, validate_repo_search_query,
};

type DisplayCase<'a> = (&'a str, usize, &'a str);
type OptDisplayCase<'a> = (Option<&'a str>, Option<&'a str>);
type QueryCase<'a> = (&'a str, Result<&'a str, SearchQueryError>);
type BannerCase<'a> = (bool, Option<&'a str>, UiLocale, &'a str);

/// Exact canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Non-control Unicode whitespace scalars (`!ch.is_control() && ch.is_whitespace()`).
const UNICODE_WHITESPACE: [char; 19] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

#[test]
fn constants_and_canonical_bidi_predicate_matrix() {
    const {
        assert!(MAX_REPO_SEARCH_RESULTS == 40);
        assert!(MAX_REPO_SEARCH_QUERY_BYTES == 128);
        assert!(MAX_SEARCH_TERMS == 16);
        assert!(MAX_AUR_HELPER_DISPLAY_CHARS == 64);
        assert!(MAX_SNAP_ID_DISPLAY_CHARS == 64);
        assert!(MAX_ERROR_DISPLAY_CHARS == 256);
        assert!(MAX_LOG_LINE_DISPLAY_CHARS == 512);
        assert!(MAX_LOG_TAIL_LINES == 200);
        assert!(ALL_17_BIDI.len() == 17);
        assert!(UNICODE_WHITESPACE.len() == 19);
        assert!(is_bidi_or_invisible_format('\u{061C}'));
        assert!(is_bidi_or_invisible_format('\u{200B}'));
        assert!(is_bidi_or_invisible_format('\u{202E}'));
        assert!(is_bidi_or_invisible_format('\u{2060}'));
        assert!(is_bidi_or_invisible_format('\u{2069}'));
        assert!(is_bidi_or_invisible_format('\u{FEFF}'));
    }

    for (idx, &ch) in ALL_17_BIDI.iter().enumerate() {
        assert!(is_bidi_or_invisible_format(ch), "missing Bidi {ch:?}");
        assert!(
            !ALL_17_BIDI[idx + 1..].contains(&ch),
            "duplicate Bidi {ch:?}"
        );
    }

    for safe in [
        'a', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}',
        '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}',
        '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(
            !is_bidi_or_invisible_format(safe),
            "false positive Bidi match for {safe:?}"
        );
    }
}

#[test]
fn sanitize_display_text_exhausts_bidi_controls_and_unicode_whitespace() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_display_text(&wrapped, 8), "ab", "bidi {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 8), "", "solo {ch:?}");
        assert_eq!(sanitize_display_text(&format!("a{ch}"), 1), "a", "cap1 {ch:?}");
        assert_eq!(
            sanitize_display_text(&format!("a{ch}b"), 1),
            "…",
            "trunc {ch:?}"
        );
    }

    // Like `niridesk_sys::text_sanitize::sanitize_single_line`, `sanitize_display_text` checks
    // `is_whitespace()` before `is_control()`, turning CR/LF/TAB/VT/FF/NEL into `' '`.
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let wrapped = format!("a{ch}b");
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_display_text(&wrapped, 8),
            expected,
            "control {ch:?}"
        );
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 8),
            "",
            "solo control {ch:?}"
        );
    }
    assert_eq!(sanitize_display_text("a\x0Bb\x0Cc\u{0085}d", 16), "a b c d");

    for ws in UNICODE_WHITESPACE {
        assert!(ws.is_whitespace() && !ws.is_control(), "ws class {ws:?}");
        assert_eq!(
            sanitize_display_text(&format!("{ws}foo{ws}{ws}bar{ws}"), 16),
            "foo bar",
            "ws {ws:?}"
        );
        assert_eq!(sanitize_display_text(&ws.to_string(), 16), "", "solo {ws:?}");
    }

    let mut hostile = String::from("  \u{202E}alpha\r\n\t\u{00A0}\u{3000}beta");
    hostile.extend(ALL_17_BIDI);
    hostile.push_str("\x1b[31m\x00\x07\x0B\x0C\x7f\u{0085}\u{009F}gamma  ");
    assert_eq!(
        sanitize_display_text(&hostile, 64),
        "alpha beta[31m gamma"
    );
}

#[test]
fn sanitize_display_text_utf8_and_cap_boundary_matrix() {
    let cases: &[DisplayCase<'_>] = &[
        ("", 0, ""),
        ("", 8, ""),
        ("anything", 0, ""),
        ("a", 1, "a"),
        ("a ", 1, "a"),
        ("ab", 1, "…"),
        ("🦀", 1, "🦀"),
        ("🦀a", 1, "…"),
        ("你", 1, "你"),
        ("你好", 1, "…"),
        ("a b", 2, "a…"),
        ("ab c", 2, "a…"),
        ("🦀é", 2, "🦀é"),
        ("🦀é你", 2, "🦀…"),
        ("a b c", 3, "a…"),
        ("a  b", 3, "a b"),
        ("🦀é你", 3, "🦀é你"),
        ("🦀é你a", 3, "🦀é…"),
        ("alpha  \r\n\u{202E}", 5, "alpha"),
        ("alpha beta", 5, "alph…"),
        ("alpha beta", 6, "alpha…"),
        ("alpha beta", 7, "alpha…"),
        ("alpha beta", 8, "alpha b…"),
        ("alpha beta", 9, "alpha be…"),
        ("alpha beta", 10, "alpha beta"),
        ("alpha beta", 11, "alpha beta"),
        // Scalar-based truncation splits combining marks (`'e'`, `'\u{0301}'`, `'x'`).
        ("e\u{0301}x", 2, "e…"),
        ("e\u{0301}x", 3, "e\u{0301}x"),
        ("a\u{200B}\nb", 16, "a b"),
        ("  \u{200B} ", 16, ""),
    ];
    for &(input, cap, expected) in cases {
        let got = sanitize_display_text(input, cap);
        assert_eq!(got, expected, "input={input:?} cap={cap}");
        assert!(got.chars().count() <= cap, "exceeded cap for {input:?}");
    }

    let multi = "🦀你好 \u{202E}\talpha\r\nbeta\x07 \u{3000}gamma";
    for cap in 0..=24 {
        let got = sanitize_display_text(multi, cap);
        assert!(got.chars().count() <= cap, "cap={cap} got={got:?}");
        assert!(!got.ends_with(" …"), "space before ellipsis at cap={cap}");
    }
}

#[test]
fn sanitize_optional_metadata_helpers_enforce_caps_and_none_degradation() {
    let mut all_bidi = String::new();
    all_bidi.extend(ALL_17_BIDI);
    let mut all_ctrl = String::new();
    all_ctrl.extend(all_65_controls());
    let mut all_ws = String::new();
    all_ws.extend(UNICODE_WHITESPACE);

    let cases: &[OptDisplayCase<'_>] = &[
        (None, None),
        (Some(""), None),
        (Some(all_bidi.as_str()), None),
        (Some(all_ctrl.as_str()), None),
        (Some(all_ws.as_str()), None),
        (Some("  42\u{202E} "), Some("42")),
        (Some("paru\r\n\x1b"), Some("paru")),
    ];
    for &(input, expected) in cases {
        assert_eq!(
            sanitize_aur_helper_display(input).as_deref(),
            expected,
            "aur {input:?}"
        );
        assert_eq!(
            sanitize_snapshot_id_display(input).as_deref(),
            expected,
            "snap {input:?}"
        );
    }

    let exact_aur = "p".repeat(MAX_AUR_HELPER_DISPLAY_CHARS);
    let over_aur = "p".repeat(MAX_AUR_HELPER_DISPLAY_CHARS + 1);
    let exact_cjk = "包".repeat(MAX_SNAP_ID_DISPLAY_CHARS);
    let over_cjk = "包".repeat(MAX_SNAP_ID_DISPLAY_CHARS + 1);

    assert_eq!(
        sanitize_aur_helper_display(Some(&exact_aur)).as_deref(),
        Some(exact_aur.as_str())
    );
    let trunc_aur = sanitize_aur_helper_display(Some(&over_aur)).unwrap();
    assert_eq!(trunc_aur.chars().count(), MAX_AUR_HELPER_DISPLAY_CHARS);
    assert!(trunc_aur.ends_with('…'));

    assert_eq!(
        sanitize_snapshot_id_display(Some(&exact_cjk)).as_deref(),
        Some(exact_cjk.as_str())
    );
    let trunc_snap = sanitize_snapshot_id_display(Some(&over_cjk)).unwrap();
    assert_eq!(trunc_snap.chars().count(), MAX_SNAP_ID_DISPLAY_CHARS);
    assert!(trunc_snap.ends_with('…'));
}

#[test]
fn sanitize_upgrade_log_tail_handles_line_caps_blanks_and_hostile_input() {
    assert_eq!(sanitize_upgrade_log_tail(""), "");
    assert_eq!(sanitize_upgrade_log_tail("\n\n\n"), "");
    assert_eq!(sanitize_upgrade_log_tail(" \r\n\u{202E}\t\x1b\x00 "), "");
    assert_eq!(
        sanitize_upgrade_log_tail("\n  \u{202E}\nline\r1\t\u{00A0}ok\n\nline2\u{200F}\n  \n"),
        "line 1 ok\n\nline2"
    );
    // NOTE: `sanitize_upgrade_log_tail` splits strictly on `\n` (`raw.rsplit('\n')`), so bare
    // `\r` stays on a single line and becomes a space via `sanitize_display_text`.
    assert_eq!(sanitize_upgrade_log_tail("a\rb"), "a b");
    assert_eq!(sanitize_upgrade_log_tail("l1\r\nl2\r\n"), "l1\nl2");
    assert_eq!(sanitize_upgrade_log_tail("top\n\x1b\u{202E}\nend"), "top\n\nend");

    // Exact MAX_LOG_TAIL_LINES (200) non-empty lines: no ellipsis prefix.
    let exact_lines = (1..=MAX_LOG_TAIL_LINES)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(sanitize_upgrade_log_tail(&exact_lines), exact_lines);

    // Leading blank/control/Bidi-only lines before 200 real lines must not trigger ellipsis.
    let with_noise_prefix = format!("\n\u{202E}\n\x07\n{exact_lines}\n\n");
    assert_eq!(sanitize_upgrade_log_tail(&with_noise_prefix), exact_lines);

    // 201 non-empty lines: drops line-1 and prepends "…\n".
    let over_lines = (1..=MAX_LOG_TAIL_LINES + 1)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let expected_tail = (2..=MAX_LOG_TAIL_LINES + 1)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        sanitize_upgrade_log_tail(&over_lines),
        format!("…\n{expected_tail}")
    );

    // Interior blank lines count toward the 200 kept entries, so an earlier non-empty line
    // beyond those 200 entries triggers the leading ellipsis marker.
    let mut mixed = vec!["early".to_string()];
    mixed.extend(std::iter::repeat_n(String::new(), 100));
    mixed.extend((1..=100).map(|i| format!("tail-{i}")));
    let mixed_out = sanitize_upgrade_log_tail(&mixed.join("\n"));
    assert!(mixed_out.starts_with("…\ntail-1\n"), "got start: {:?}", &mixed_out[..20]);
    assert!(mixed_out.ends_with("\ntail-100"));

    // Single-line scalar cap (MAX_LOG_LINE_DISPLAY_CHARS = 512).
    let exact_line = "日".repeat(MAX_LOG_LINE_DISPLAY_CHARS);
    let over_line = "日".repeat(MAX_LOG_LINE_DISPLAY_CHARS + 1);
    assert_eq!(sanitize_upgrade_log_tail(&exact_line), exact_line);
    let trunc_line = sanitize_upgrade_log_tail(&over_line);
    assert_eq!(trunc_line.chars().count(), MAX_LOG_LINE_DISPLAY_CHARS);
    assert!(trunc_line.ends_with('…'));
}

#[test]
fn search_gen_state_tracks_monotonic_drops_and_shared_clones() {
    // NOTE: `SearchGenState::bump` uses `wrapping_add(1)` on a private `Rc<Cell<u64>>`,
    // so the `u64::MAX -> 0` wrap branch cannot be staged directly from sibling tests.
    let gen_a = SearchGenState::new();
    let gen_b = gen_a.clone();
    assert!(gen_a.is_current(0));
    assert!(!gen_a.is_current(1));

    let g1 = gen_a.bump();
    assert_eq!(g1, 1);
    assert!(!gen_b.is_current(0));
    assert!(gen_b.is_current(g1));

    let g2 = gen_b.bump();
    assert_eq!(g2, 2);
    assert!(!gen_a.is_current(g1));
    assert!(gen_a.is_current(g2));

    let mut last = g2;
    for expected in 3..=100 {
        let next = if expected % 2 == 0 {
            gen_a.bump()
        } else {
            gen_b.bump()
        };
        assert_eq!(next, expected);
        assert!(!gen_a.is_current(last));
        assert!(!gen_b.is_current(0));
        assert!(gen_a.is_current(next) && gen_b.is_current(next));
        last = next;
    }
}

#[test]
fn validate_repo_search_query_matrix_and_prod_drift_notes() {
    let ascii_128 = "a".repeat(MAX_REPO_SEARCH_QUERY_BYTES);
    let padded_128 = format!("  {ascii_128}  ");
    let ascii_129 = "a".repeat(MAX_REPO_SEARCH_QUERY_BYTES + 1);
    let cjk_126 = "包".repeat(42);
    let cjk_129 = "包".repeat(43);
    let latin_128 = "é".repeat(64);
    let latin_130 = "é".repeat(65);
    let too_long_and_ctrl = format!("-a\x07{ascii_128}");
    let ctrl_and_dash = "-a\x07b";

    let cases: &[QueryCase<'_>] = &[
        ("  mesa-git lib32-vulkan  ", Ok("mesa-git lib32-vulkan")),
        ("python@3.12 foo+bar a.b_c", Ok("python@3.12 foo+bar a.b_c")),
        ("x--y", Ok("x--y")),
        ("中文包", Ok("中文包")),
        ("", Err(SearchQueryError::Empty)),
        ("   \t\r\n ", Err(SearchQueryError::ControlChar)),
        ("\u{00A0}\u{2003}\u{3000}", Err(SearchQueryError::Empty)),
        (ascii_128.as_str(), Ok(ascii_128.as_str())),
        (padded_128.as_str(), Ok(ascii_128.as_str())),
        (ascii_129.as_str(), Err(SearchQueryError::TooLong)),
        (cjk_126.as_str(), Ok(cjk_126.as_str())),
        (cjk_129.as_str(), Err(SearchQueryError::TooLong)),
        (latin_128.as_str(), Ok(latin_128.as_str())),
        (latin_130.as_str(), Err(SearchQueryError::TooLong)),
        ("\x00foo", Err(SearchQueryError::ControlChar)),
        ("foo\x1b", Err(SearchQueryError::ControlChar)),
        ("\x7ffoo", Err(SearchQueryError::ControlChar)),
        ("\u{009F}foo", Err(SearchQueryError::ControlChar)),
        (ctrl_and_dash, Err(SearchQueryError::ControlChar)),
        (too_long_and_ctrl.as_str(), Err(SearchQueryError::ControlChar)),
        ("-S", Err(SearchQueryError::LeadingDash)),
        ("-Ss firefox", Err(SearchQueryError::LeadingDash)),
        ("--help", Err(SearchQueryError::LeadingDash)),
        ("firefox --noconfirm", Err(SearchQueryError::LeadingDash)),
        ("a\u{00A0}-b", Err(SearchQueryError::LeadingDash)),
        ("a\u{3000}--flag", Err(SearchQueryError::LeadingDash)),
    ];
    for &(raw, expected) in cases {
        let got = validate_repo_search_query(raw);
        assert_eq!(got.as_deref().map_err(|&e| e), expected, "query={raw:?}");
    }

    // All 65 C0/DEL/C1 controls fail with `SearchQueryError::ControlChar` anywhere in `raw`,
    // including leading/trailing whitespace controls checked before `raw.trim()`.
    for ch in all_65_controls() {
        for q in [format!("foo{ch}bar"), format!("{ch}firefox"), format!("firefox{ch}")] {
            assert_eq!(
                validate_repo_search_query(&q),
                Err(SearchQueryError::ControlChar),
                "control {ch:?} in {q:?}"
            );
        }
    }

    // All 17 canonical Bidi/invisible format scalars fail with `SearchQueryError::ControlChar`.
    for ch in ALL_17_BIDI {
        for q in [
            ch.to_string(),
            format!("{ch}firefox"),
            format!("firefox{ch}"),
            format!("fire{ch}fox"),
            format!("{ch}-Ss"),
        ] {
            assert_eq!(
                validate_repo_search_query(&q),
                Err(SearchQueryError::ControlChar),
                "bidi {ch:?} in {q:?}"
            );
        }
    }

    // `MAX_SEARCH_TERMS` (16) parity with `niridesk_sys::validate_arch_search_query`.
    let sixteen_terms = vec!["a"; MAX_SEARCH_TERMS].join(" ");
    let seventeen_terms = vec!["a"; MAX_SEARCH_TERMS + 1].join(" ");
    assert_eq!(validate_repo_search_query(&sixteen_terms), Ok(sixteen_terms));
    assert_eq!(
        validate_repo_search_query(&seventeen_terms),
        Err(SearchQueryError::TooManyTerms)
    );
    let mut sixteen_with_dash = vec!["a"; MAX_SEARCH_TERMS - 1];
    sixteen_with_dash.push("-flag");
    assert_eq!(
        validate_repo_search_query(&sixteen_with_dash.join(" ")),
        Err(SearchQueryError::LeadingDash)
    );
    let mut seventeen_with_dash = vec!["a"; MAX_SEARCH_TERMS];
    seventeen_with_dash.push("-flag");
    assert_eq!(
        validate_repo_search_query(&seventeen_with_dash.join(" ")),
        Err(SearchQueryError::TooManyTerms)
    );
}

#[test]
fn localized_copy_helpers_enforce_single_language_and_sanitization() {
    for loc in UiLocale::ALL {
        for err in [
            SearchQueryError::Empty,
            SearchQueryError::TooLong,
            SearchQueryError::TooManyTerms,
            SearchQueryError::ControlChar,
            SearchQueryError::LeadingDash,
        ] {
            let msg = format_search_query_error(err, loc);
            assert!(!msg.is_empty());
            validate_single_language_copy(loc, msg).unwrap();
        }
        for count in [0, 1, 3, MAX_REPO_SEARCH_RESULTS, usize::MAX] {
            for include_aur in [false, true] {
                let summary = format_repo_search_summary(count, include_aur, loc);
                assert!(summary.contains(&count.to_string()));
                validate_single_language_copy(loc, &summary).unwrap();
            }
        }
    }

    let banners: &[BannerCase<'_>] = &[
        (
            true,
            Some("42"),
            UiLocale::ZhCn,
            "已创建 Snapper 快照 #42 并完成全系统更新。",
        ),
        (
            true,
            None,
            UiLocale::ZhCn,
            "已完成全系统更新。",
        ),
        (
            false,
            Some("42"),
            UiLocale::ZhCn,
            "已创建 Snapper 快照 #42，但系统更新未完全成功，请展开下方日志排查。",
        ),
        (
            false,
            None,
            UiLocale::ZhCn,
            "全系统更新未成功，请展开下方输出日志排查原因。",
        ),
        (
            true,
            Some("42"),
            UiLocale::EnUs,
            "Created Snapper root snapshot #42 and completed full system upgrade.",
        ),
        (
            true,
            Some("\u{202E}\t\n"),
            UiLocale::EnUs,
            "Completed full system upgrade.",
        ),
        (
            false,
            Some("\u{202E}99\r\nspoof\x1b"),
            UiLocale::EnUs,
            "Created Snapper root snapshot #99 spoof, but system upgrade reported errors; inspect log below.",
        ),
        (
            false,
            None,
            UiLocale::EnUs,
            "System upgrade did not complete cleanly; inspect log output below.",
        ),
    ];
    for &(success, snap, loc, expected) in banners {
        let outcome = PackageOpOutcome {
            success,
            snapshot_created: snap.map(ToString::to_string),
            summary: "ignored\n\u{202E}".to_string(),
            output_tail: "ignored\x1b".to_string(),
        };
        let banner = format_upgrade_result_banner(&outcome, loc);
        assert_eq!(banner, expected);
        validate_single_language_copy(loc, &banner).unwrap();
    }

    let over_snap = PackageOpOutcome {
        success: true,
        snapshot_created: Some("7".repeat(MAX_SNAP_ID_DISPLAY_CHARS + 5)),
        summary: String::new(),
        output_tail: String::new(),
    };
    let expected_snap = format!("{}…", "7".repeat(MAX_SNAP_ID_DISPLAY_CHARS - 1));
    assert!(format_upgrade_result_banner(&over_snap, UiLocale::EnUs).contains(&expected_snap));

    let err_zh = format_repo_search_error(&"bad\r\n\u{202E}\x1bstderr", UiLocale::ZhCn);
    let err_en = format_repo_search_error(&"bad\r\n\u{202E}\x1bstderr", UiLocale::EnUs);
    assert_eq!(err_zh, "搜索软件源失败：bad stderr");
    assert_eq!(err_en, "Repository search failed: bad stderr");
    assert_eq!(format_repo_search_error(&"", UiLocale::EnUs), "Repository search failed: ");
    assert_eq!(
        format_repo_search_error(&"\u{202E}\r\n\x07", UiLocale::ZhCn),
        "搜索软件源失败："
    );

    let long_err = "错".repeat(MAX_ERROR_DISPLAY_CHARS + 20);
    let long_zh = format_repo_search_error(&long_err, UiLocale::ZhCn);
    let body = long_zh.strip_prefix("搜索软件源失败：").unwrap();
    assert_eq!(body.chars().count(), MAX_ERROR_DISPLAY_CHARS);
    assert!(body.ends_with('…'));

    validate_single_language_copy(UiLocale::ZhCn, &format_repo_search_error(&"连接超时", UiLocale::ZhCn)).unwrap();
    validate_single_language_copy(UiLocale::EnUs, &format_repo_search_error(&"timed out", UiLocale::EnUs)).unwrap();
}
