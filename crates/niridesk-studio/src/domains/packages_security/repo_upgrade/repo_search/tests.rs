//! Unit tests for `packages_security::repo_upgrade::repo_search` helpers and guards.
//!
//! - **Owns**: pure unit tests covering whitespace-first Bidi display sanitization,
//!   multi-line upgrade log tail sanitization, `SearchGenState` monotonic stale-drop
//!   semantics, query bounds validation, and single-language banner/summary/error copy.
//! - **Does NOT own**: GTK widget creation or live `pacman`/`paru`/`yay` execution.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::PackageOpOutcome;

use super::helpers::{
    MAX_REPO_SEARCH_QUERY_BYTES, SearchGenState, SearchQueryError, format_repo_search_error,
    format_repo_search_summary, format_search_query_error, format_upgrade_result_banner,
    sanitize_aur_helper_display, sanitize_display_text, sanitize_snapshot_id_display,
    sanitize_upgrade_log_tail, validate_repo_search_query,
};

#[test]
fn sanitize_display_and_log_tail_collapse_whitespace_before_controls_and_strip_bidi() {
    // CR/LF/TAB and non-control Unicode whitespace must collapse into one space BEFORE `is_control()`.
    assert_eq!(
        sanitize_display_text("  foo\r\nbar\t\u{00A0}\u{3000}baz  ", 64),
        "foo bar baz"
    );
    // Bidi format controls and C0/ANSI control chars must be stripped cleanly.
    assert_eq!(
        sanitize_display_text(
            "safe\u{061C}\u{200E}\u{200F}\u{202A}\u{202E}\u{2066}\u{2069}\x1b[31m\x00\x7f-pkg",
            64
        ),
        "safe[31m-pkg"
    );
    // Trailing space before truncation must be trimmed before appending '…', staying <= max_chars.
    assert_eq!(sanitize_display_text("alpha beta gamma", 6), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 8), "alpha b…");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("a\u{0085}b", 16), "ab");
    assert_eq!(sanitize_display_text("alpha  \r\n\u{202E}", 5), "alpha");
    assert_eq!(sanitize_display_text("anything", 0), "");

    // Control-only metadata degrades to None instead of rendering empty badges.
    assert_eq!(sanitize_aur_helper_display(Some("\u{202E}\n\t\x07")), None);
    assert_eq!(
        sanitize_snapshot_id_display(Some("\u{2066}\r\n\x1b")),
        None
    );
    assert_eq!(
        sanitize_snapshot_id_display(Some("  42\u{202E} ")),
        Some("42".to_string())
    );

    // Multi-line upgrade log tail sanitizes each line while keeping line breaks and trimming blanks.
    assert_eq!(
        sanitize_upgrade_log_tail("\n  \u{202E}\nline\r1\t\u{00A0}ok\n\nline2\u{200F}\n  \n"),
        "line 1 ok\n\nline2"
    );
    assert_eq!(sanitize_upgrade_log_tail(" \r\n\u{202E}\t "), "");
}

#[test]
fn search_gen_and_query_validation_enforce_monotonic_drop_and_bounds() {
    let gen_state = SearchGenState::new();
    let g1 = gen_state.bump();
    assert_eq!(g1, 1);
    assert!(gen_state.is_current(g1));
    let g2 = gen_state.bump();
    assert_eq!(g2, 2);
    assert!(!gen_state.is_current(g1));
    assert!(gen_state.is_current(g2));

    // Normal package queries preserve exact trimmed tokens without mangling valid names.
    assert_eq!(
        validate_repo_search_query("  mesa-git lib32-vulkan  "),
        Ok("mesa-git lib32-vulkan".to_string())
    );
    assert_eq!(validate_repo_search_query("   \t\r\n "), Err(SearchQueryError::Empty));
    assert_eq!(
        validate_repo_search_query(&"a".repeat(MAX_REPO_SEARCH_QUERY_BYTES)),
        Ok("a".repeat(MAX_REPO_SEARCH_QUERY_BYTES))
    );
    assert_eq!(
        validate_repo_search_query(&"a".repeat(MAX_REPO_SEARCH_QUERY_BYTES + 1)),
        Err(SearchQueryError::TooLong)
    );
    assert_eq!(
        validate_repo_search_query("foo\x07bar"),
        Err(SearchQueryError::ControlChar)
    );
    assert_eq!(
        validate_repo_search_query("-Ss firefox"),
        Err(SearchQueryError::LeadingDash)
    );
    assert_eq!(
        validate_repo_search_query("firefox --noconfirm"),
        Err(SearchQueryError::LeadingDash)
    );

    for loc in UiLocale::ALL {
        for err in [
            SearchQueryError::Empty,
            SearchQueryError::TooLong,
            SearchQueryError::ControlChar,
            SearchQueryError::LeadingDash,
        ] {
            validate_single_language_copy(loc, format_search_query_error(err, loc)).unwrap();
        }
        validate_single_language_copy(loc, &format_repo_search_summary(3, true, loc)).unwrap();
        validate_single_language_copy(loc, &format_repo_search_summary(0, false, loc)).unwrap();
    }
}

#[test]
fn upgrade_banner_and_search_error_sanitize_untrusted_text_for_both_locales() {
    let clean = PackageOpOutcome {
        success: true,
        snapshot_created: Some("42".into()),
        summary: String::new(),
        output_tail: String::new(),
    };
    assert_eq!(
        format_upgrade_result_banner(&clean, UiLocale::ZhCn),
        "已创建 Snapper 快照 #42 并完成全系统更新。"
    );
    assert_eq!(
        format_upgrade_result_banner(&clean, UiLocale::EnUs),
        "Created Snapper root snapshot #42 and completed full system upgrade."
    );

    let hostile = PackageOpOutcome {
        success: false,
        snapshot_created: Some("\u{202E}99\r\nspoof\x1b".into()),
        summary: String::new(),
        output_tail: String::new(),
    };
    assert_eq!(
        format_upgrade_result_banner(&hostile, UiLocale::EnUs),
        "Created Snapper root snapshot #99 spoof, but system upgrade reported errors; inspect log below."
    );

    let blank_snap = PackageOpOutcome {
        success: true,
        snapshot_created: Some("\u{202E}\t\n".into()),
        summary: String::new(),
        output_tail: String::new(),
    };
    assert_eq!(
        format_upgrade_result_banner(&blank_snap, UiLocale::EnUs),
        "Completed full system upgrade."
    );

    let err_zh = format_repo_search_error(&"bad\r\n\u{202E}stderr", UiLocale::ZhCn);
    assert_eq!(err_zh, "搜索软件源失败：bad stderr");
    let err_en = format_repo_search_error(&"bad\r\n\u{202E}stderr", UiLocale::EnUs);
    assert_eq!(err_en, "Repository search failed: bad stderr");
}
