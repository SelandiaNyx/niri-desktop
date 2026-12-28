//! Unit tests for `packages_security::repo_upgrade::inventory_card` helpers and guards.
//!
//! - **Owns**: pure unit tests covering display sanitization (`\r`/`\n`/`\t` collapsing before
//!   `is_control()`, Bidi stripping, trailing-space trim before `'…'`), AUR helper badge
//!   sanitization, orphan/update preview formatting, and `RefreshGuardState` concurrency/generation
//!   invariants.
//! - **Does NOT own**: GTK widget creation or live `pacman`/`checkupdates` calls.

use super::helpers::{
    MAX_AUR_HELPER_DISPLAY_CHARS, MAX_ORPHAN_NAME_DISPLAY_CHARS, MAX_ORPHAN_PREVIEW_ITEMS,
    MAX_PENDING_UPDATE_ITEMS, MAX_PENDING_UPDATE_LINE_CHARS, MAX_TOOL_PKG_DISPLAY_CHARS,
    RefreshGuardState, format_orphan_preview, format_pending_updates_text,
    sanitize_aur_helper_display, sanitize_display_text,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points (excluding ASCII `' '`
/// and the 6 control whitespace code points `\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}`).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const CONTROL_WHITESPACE_6: [char; 6] = ['\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}'];

const fn char_table_is_strictly_sorted(table: &[char]) -> bool {
    let mut i = 1;
    while i < table.len() {
        if table[i] as u32 <= table[i - 1] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn c0_del_c1_controls() -> Vec<char> {
    (0x00_u8..=0x1F)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F)
        .map(char::from)
        .collect()
}

#[test]
fn display_limit_constants_are_positive_and_ordered() {
    const {
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_CONTROL_UNICODE_WS_18.len() == 18);
        assert!(CONTROL_WHITESPACE_6.len() == 6);
        assert!(char_table_is_strictly_sorted(&ALL_17_BIDI_CHARS));
        assert!(char_table_is_strictly_sorted(&NON_CONTROL_UNICODE_WS_18));
        assert!(MAX_ORPHAN_PREVIEW_ITEMS > 0);
        assert!(MAX_ORPHAN_NAME_DISPLAY_CHARS >= 32);
        assert!(MAX_PENDING_UPDATE_ITEMS > 0);
        assert!(MAX_PENDING_UPDATE_LINE_CHARS >= 64);
        assert!(MAX_AUR_HELPER_DISPLAY_CHARS >= 16);
        assert!(MAX_TOOL_PKG_DISPLAY_CHARS >= 32);
    }
    assert_eq!(c0_del_c1_controls().len(), 65);
    assert!(
        NON_CONTROL_UNICODE_WS_18
            .iter()
            .copied()
            .all(|c| c.is_whitespace() && !c.is_control())
    );
    assert!(
        CONTROL_WHITESPACE_6
            .iter()
            .copied()
            .all(|c| c.is_whitespace() && c.is_control())
    );
}

#[test]
fn sanitize_display_text_collapses_whitespace_before_controls_and_trims_before_ellipsis() {
    // Line breaks and tabs must collapse into a single space rather than gluing tokens together.
    assert_eq!(
        sanitize_display_text("  foo\r\nbar\t\tbaz  ", 64),
        "foo bar baz"
    );
    // Bidi format overrides and remaining C0/ANSI control chars must be stripped cleanly.
    assert_eq!(
        sanitize_display_text("safe\u{202E}\u{2066}\u{200F}\u{061C}\x1b[31m\x00\x7f-pkg", 64),
        "safe[31m-pkg"
    );
    // Trailing space before truncation must be trimmed before appending '…', and output stays <= max_chars.
    assert_eq!(sanitize_display_text("alpha beta gamma", 6), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 8), "alpha b…");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    // Exact fit and trailing whitespace/control chars must not append a spurious ellipsis.
    assert_eq!(sanitize_display_text("alpha  \n\u{202E}", 5), "alpha");
    assert_eq!(sanitize_display_text("anything", 0), "");
    // Control-only AUR helper strings must degrade to None rather than an empty badge value.
    assert_eq!(sanitize_aur_helper_display(Some("\u{202E}\n\t\x07")), None);
    assert_eq!(
        sanitize_aur_helper_display(Some("  paru\n")),
        Some("paru".to_string())
    );
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_and_normalizes_unicode_whitespace() {
    for ch in ALL_17_BIDI_CHARS {
        let input = format!("pkg{ch}name");
        assert_eq!(sanitize_display_text(&input, 32), "pkgname", "bidi {ch:?}");
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 32),
            "",
            "bidi-only {ch:?}"
        );
    }
    let mixed_ws = "\u{000B}\u{000C}\u{0085}\u{00A0}a\u{2003}b\u{2028}c\u{2029}d\u{3000}e\r\nf\tg";
    assert_eq!(sanitize_display_text(mixed_ws, 32), "a b c d e f g");
    assert_eq!(sanitize_display_text("a\x00\x07\x1b\x7f\u{0080}\u{009F}b", 32), "ab");
    assert_eq!(sanitize_display_text("   \r\n\t\u{00A0}\x1b  ", 32), "");
}

#[test]
fn sanitize_display_text_bounds_multibyte_scalars_and_extreme_caps() {
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("🦀é你", 3), "🦀é你");
    assert_eq!(sanitize_display_text("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");
    assert_eq!(sanitize_display_text("  a\u{200B} ", 1), "a");
    assert_eq!(sanitize_display_text("a\u{200B}b", 1), "…");
    assert_eq!(sanitize_display_text("ok", usize::MAX), "ok");
}

#[test]
fn sanitize_aur_helper_display_handles_none_invisible_and_cap_boundaries() {
    assert_eq!(sanitize_aur_helper_display(None), None);
    assert_eq!(sanitize_aur_helper_display(Some("")), None);
    assert_eq!(
        sanitize_aur_helper_display(Some("  \r\n\t\u{00A0}\u{200B}\u{FEFF}\x1b  ")),
        None
    );
    assert_eq!(
        sanitize_aur_helper_display(Some("yay\u{202E}\t")),
        Some("yay".to_string())
    );
    assert_eq!(
        sanitize_aur_helper_display(Some("paru\r\n--wrap")),
        Some("paru --wrap".to_string())
    );

    let exact_cap = "a".repeat(MAX_AUR_HELPER_DISPLAY_CHARS);
    assert_eq!(
        sanitize_aur_helper_display(Some(&exact_cap)),
        Some(exact_cap.clone())
    );

    let over_cap = "b".repeat(MAX_AUR_HELPER_DISPLAY_CHARS + 1);
    let truncated = sanitize_aur_helper_display(Some(&over_cap)).unwrap_or_default();
    assert_eq!(truncated.chars().count(), MAX_AUR_HELPER_DISPLAY_CHARS);
    assert!(truncated.ends_with('…'));

    // `"c"*(cap-2) + " x"` is exactly `cap` chars and must fit untruncated.
    let space_exact_fit = format!("{} x", "c".repeat(MAX_AUR_HELPER_DISPLAY_CHARS - 2));
    assert_eq!(
        sanitize_aur_helper_display(Some(&space_exact_fit)),
        Some(space_exact_fit.clone())
    );

    // `"c"*(cap-2) + " xy"` overflows by 1 char: pops 'x', trims trailing ' ', then appends '…'.
    let space_at_boundary = format!("{} xy", "c".repeat(MAX_AUR_HELPER_DISPLAY_CHARS - 2));
    let trimmed = sanitize_aur_helper_display(Some(&space_at_boundary)).unwrap_or_default();
    assert!(trimmed.ends_with('…'));
    assert!(!trimmed.ends_with(" …"));
    assert_eq!(trimmed.chars().count(), MAX_AUR_HELPER_DISPLAY_CHARS - 1);

    let cjk_over = "助".repeat(MAX_AUR_HELPER_DISPLAY_CHARS + 5);
    let cjk_out = sanitize_aur_helper_display(Some(&cjk_over)).unwrap_or_default();
    assert_eq!(cjk_out.chars().count(), MAX_AUR_HELPER_DISPLAY_CHARS);
    assert!(cjk_out.ends_with('…'));
}

#[test]
fn refresh_guard_and_display_formatters_enforce_stale_drop_and_sanitized_previews() {
    let guard = RefreshGuardState::new();
    let gen1 = guard.try_begin_check();
    assert_eq!(gen1, Some(1));
    // Concurrent launch must be blocked while the first check is in flight.
    assert_eq!(guard.try_begin_check(), None);
    // External inventory refresh bumps the generation, superseding gen1.
    assert_eq!(guard.bump_gen(), 2);
    // Finishing gen1 releases busy lock so future checks proceed, yet marks result stale.
    assert!(!guard.finish_check(1));

    let gen3 = guard.try_begin_check();
    assert_eq!(gen3, Some(3));
    assert!(guard.finish_check(3));

    // Orphan and pending update formatters sanitize untrusted chars while preserving suffixes.
    let orphans = vec![
        "pkg-one\u{202E}".to_string(),
        "pkg\ntwo".to_string(),
        "pkg-three".to_string(),
    ];
    assert_eq!(
        format_orphan_preview(&orphans, 2, 32),
        "pkg-one, pkg two … (+1)"
    );
    let updates = vec![
        "mesa 1.0-1 ->\t1.1-1\r\n".to_string(),
        "gtk4\u{202E} 4.12-1 -> 4.12-2".to_string(),
        "curl 8.0-1 -> 8.1-1".to_string(),
    ];
    assert_eq!(
        format_pending_updates_text(&updates, 2, 64),
        "mesa 1.0-1 -> 1.1-1\ngtk4 4.12-1 -> 4.12-2\n... (+1)"
    );
}

#[test]
fn refresh_guard_shares_state_across_clones_and_isolates_distinct_instances() {
    let g1 = RefreshGuardState::new();
    let g2 = g1.clone();
    let independent = RefreshGuardState::new();

    assert_eq!(g1.try_begin_check(), Some(1));
    // Clone sees busy lock and blocks overlapping launch.
    assert_eq!(g2.try_begin_check(), None);
    // Independent instance maintains its own counter and lock.
    assert_eq!(independent.try_begin_check(), Some(1));
    assert!(independent.finish_check(1));

    // Multiple external bumps while in flight keep the busy lock held until finish_check.
    assert_eq!(g2.bump_gen(), 2);
    assert_eq!(g1.bump_gen(), 3);
    assert_eq!(g2.try_begin_check(), None);

    // Finishing with a non-current generation still releases the busy lock.
    assert!(!g2.finish_check(2));
    assert_eq!(g1.try_begin_check(), Some(4));
    assert!(!g2.finish_check(999));

    // Clean sequential cycles advance monotonically without sticking busy.
    assert_eq!(g1.try_begin_check(), Some(5));
    assert!(g2.finish_check(5));
    // Duplicate finish_check on the already-released current generation must return false.
    assert!(!g1.finish_check(5));

    assert_eq!(g2.bump_gen(), 6);
    assert_eq!(g1.try_begin_check(), Some(7));
    assert!(g1.finish_check(7));
}

#[test]
fn format_orphan_preview_covers_empty_bounds_truncation_and_max_constants() {
    assert_eq!(format_orphan_preview(&[], 12, 128), "");
    assert_eq!(format_orphan_preview(&[], 0, 128), "");

    let two = vec!["alpha".to_string(), "beta".to_string()];
    // Exact fit omits overflow suffix.
    assert_eq!(format_orphan_preview(&two, 2, 32), "alpha, beta");
    assert_eq!(format_orphan_preview(&two, 5, 32), "alpha, beta");
    // Zero rendered items emit only the overflow count without a leading separator.
    assert_eq!(format_orphan_preview(&two, 0, 32), "(+2)");

    // Per-item truncation trims trailing spaces before '…' without affecting overflow suffix.
    let long_items = vec![
        "long pkg name".to_string(),
        "你好世界测试".to_string(),
        "third".to_string(),
    ];
    assert_eq!(
        format_orphan_preview(&long_items, 2, 5),
        "long…, 你好世界… … (+1)"
    );
    assert_eq!(format_orphan_preview(&[], 2, 0), "");
    assert_eq!(format_orphan_preview(&two, 2, 0), "(+2)");
    assert_eq!(format_orphan_preview(&two, 1, 0), "(+2)");

    // Hostile entries containing Bidi/CRLF/control chars remain confined to their own slot,
    // and control-only entries are dropped rather than leaving dangling comma separators.
    let hostile = vec![
        "a\r\n\u{202E}b".to_string(),
        " \x07\u{200B} ".to_string(),
        "c\x1b[32md".to_string(),
    ];
    assert_eq!(format_orphan_preview(&hostile, 3, 32), "a b, c[32md");

    let all_blank_prefix = vec![
        " \x07 ".to_string(),
        "\u{200B}\r\n".to_string(),
        "third".to_string(),
    ];
    assert_eq!(format_orphan_preview(&all_blank_prefix, 2, 32), "(+1)");

    let many: Vec<String> = (1..=MAX_ORPHAN_PREVIEW_ITEMS + 3)
        .map(|i| format!("orphan-{i}"))
        .collect();
    let preview = format_orphan_preview(&many, MAX_ORPHAN_PREVIEW_ITEMS, MAX_ORPHAN_NAME_DISPLAY_CHARS);
    assert!(preview.starts_with("orphan-1, orphan-2"));
    assert!(preview.ends_with("orphan-12 … (+3)"));
    assert!(!preview.contains("orphan-13"));
}

#[test]
fn format_pending_updates_text_covers_empty_bounds_injection_and_max_constants() {
    assert_eq!(format_pending_updates_text(&[], 60, 200), "");
    assert_eq!(format_pending_updates_text(&[], 0, 200), "");

    let two = vec!["pkg-a 1-1 -> 2-1".to_string(), "pkg-b 1-1 -> 2-1".to_string()];
    assert_eq!(
        format_pending_updates_text(&two, 2, 64),
        "pkg-a 1-1 -> 2-1\npkg-b 1-1 -> 2-1"
    );
    assert_eq!(
        format_pending_updates_text(&two, 10, 64),
        "pkg-a 1-1 -> 2-1\npkg-b 1-1 -> 2-1"
    );
    // Zero rendered items or zero char cap emit only the overflow summary without leading newline.
    assert_eq!(format_pending_updates_text(&two, 0, 64), "... (+2)");
    assert_eq!(format_pending_updates_text(&[], 2, 0), "");
    assert_eq!(format_pending_updates_text(&two, 2, 0), "... (+2)");
    assert_eq!(format_pending_updates_text(&two, 1, 0), "... (+2)");

    let all_blank_prefix = vec![
        " \x07 ".to_string(),
        "\u{200B}\r\n".to_string(),
        "curl 8.0-1 -> 8.1-1".to_string(),
    ];
    assert_eq!(
        format_pending_updates_text(&all_blank_prefix, 2, 64),
        "... (+1)"
    );

    // Embedded CRLF/Bidi/ANSI in one entry cannot forge an extra line in the output.
    let hostile = vec![
        "mesa 1.0 -> 1.1\r\nfake-pkg 9.9 -> 10.0\u{202E}\x1b[31m".to_string(),
        "系统库 1.2 -> 1.3".to_string(),
    ];
    let rendered = format_pending_updates_text(&hostile, 5, 24);
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], "mesa 1.0 -> 1.1 fake-pk…");
    assert_eq!(lines[1], "系统库 1.2 -> 1.3");

    let many: Vec<String> = (1..=MAX_PENDING_UPDATE_ITEMS + 3)
        .map(|i| format!("pkg-{i} 1.0-1 -> 1.1-1"))
        .collect();
    let out = format_pending_updates_text(&many, MAX_PENDING_UPDATE_ITEMS, MAX_PENDING_UPDATE_LINE_CHARS);
    let out_lines: Vec<&str> = out.lines().collect();
    assert_eq!(out_lines.len(), MAX_PENDING_UPDATE_ITEMS + 1);
    assert_eq!(out_lines[0], "pkg-1 1.0-1 -> 1.1-1");
    assert_eq!(out_lines[MAX_PENDING_UPDATE_ITEMS - 1], "pkg-60 1.0-1 -> 1.1-1");
    assert_eq!(out_lines[MAX_PENDING_UPDATE_ITEMS], "... (+3)");
}

#[test]
fn sanitize_display_text_exhaustive_65_controls_and_18_non_control_unicode_ws() {
    // Every non-control Unicode whitespace char (18 non-ASCII + ASCII space) collapses to ' '
    // between tokens and trims to "" when standalone.
    for ch in std::iter::once(' ').chain(NON_CONTROL_UNICODE_WS_18) {
        let between = format!("pkg{ch}ver");
        assert_eq!(sanitize_display_text(&between, 32), "pkg ver", "ws {ch:?}");
        assert_eq!(
            sanitize_display_text(&format!("{ch}{ch}"), 32),
            "",
            "ws-only {ch:?}"
        );
    }

    // All 65 C0/DEL/C1 controls: 6 whitespace-controls collapse to ' '; remaining 59 strip cleanly.
    for ch in c0_del_c1_controls() {
        let between = format!("left{ch}right");
        let expected = if ch.is_whitespace() {
            "left right"
        } else {
            "leftright"
        };
        assert_eq!(
            sanitize_display_text(&between, 32),
            expected,
            "ctrl {ch:?}"
        );
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 32),
            "",
            "ctrl-only {ch:?}"
        );
    }

    // Bidi between spaces still yields a single collapsed space between tokens.
    assert_eq!(sanitize_display_text("a \u{202E} b", 32), "a b");
    // Mixed consecutive whitespace across all categories collapses to one ASCII space.
    assert_eq!(
        sanitize_display_text("a \t\r\n\u{00A0}\u{2005}\u{202F}\u{3000} b", 32),
        "a b"
    );
}

#[test]
fn sanitize_aur_helper_display_covers_all_17_bidi_18_ws_trim_before_cap_and_emoji() {
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_aur_helper_display(Some(&ch.to_string())), None);
        assert_eq!(
            sanitize_aur_helper_display(Some(&format!("paru{ch}bin"))),
            Some("parubin".to_string())
        );
    }
    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(sanitize_aur_helper_display(Some(&ch.to_string())), None);
    }

    // Leading/trailing whitespace is trimmed before enforcing MAX_AUR_HELPER_DISPLAY_CHARS.
    let padded_exact = format!("  {}  \r\n", "p".repeat(MAX_AUR_HELPER_DISPLAY_CHARS));
    assert_eq!(
        sanitize_aur_helper_display(Some(&padded_exact)),
        Some("p".repeat(MAX_AUR_HELPER_DISPLAY_CHARS))
    );

    // 4-byte emoji at exact cap and cap + 1.
    let emoji_exact = "🦀".repeat(MAX_AUR_HELPER_DISPLAY_CHARS);
    assert_eq!(
        sanitize_aur_helper_display(Some(&emoji_exact)),
        Some(emoji_exact)
    );
    let emoji_over = "🦀".repeat(MAX_AUR_HELPER_DISPLAY_CHARS + 1);
    let emoji_out = sanitize_aur_helper_display(Some(&emoji_over)).unwrap_or_default();
    assert_eq!(emoji_out.chars().count(), MAX_AUR_HELPER_DISPLAY_CHARS);
    assert!(emoji_out.ends_with('…'));

    // 2-byte Latin accented at cap + 1.
    let latin_over = "é".repeat(MAX_AUR_HELPER_DISPLAY_CHARS + 1);
    let latin_out = sanitize_aur_helper_display(Some(&latin_over)).unwrap_or_default();
    assert_eq!(latin_out.chars().count(), MAX_AUR_HELPER_DISPLAY_CHARS);
    assert!(latin_out.ends_with('…'));
}

#[test]
fn refresh_guard_idle_finish_drop_clone_and_monotonic_generation() {
    let g = RefreshGuardState::new();
    // Calling finish_check while idle returns false regardless of generation passed.
    assert!(!g.finish_check(0));
    assert!(!g.finish_check(1));
    assert!(!g.finish_check(u64::MAX));

    // External bumps while idle advance monotonically without marking guard busy.
    assert_eq!(g.bump_gen(), 1);
    assert_eq!(g.bump_gen(), 2);
    assert_eq!(g.try_begin_check(), Some(3));

    // Dropping a clone does not unlock or reset the shared state.
    {
        let temp = g.clone();
        assert_eq!(temp.try_begin_check(), None);
        assert_eq!(temp.bump_gen(), 4);
    }
    assert_eq!(g.try_begin_check(), None);
    // Stale generation 3 releases lock and returns false.
    assert!(!g.finish_check(3));
    assert_eq!(g.try_begin_check(), Some(5));
    assert!(g.finish_check(5));
}

#[test]
fn formatters_handle_all_blank_extreme_caps_single_char_and_65_controls() {
    let all_blank = vec![" \x07 ".to_string(), "\u{200B}\u{3000}".to_string()];
    assert_eq!(format_orphan_preview(&all_blank, 10, 32), "");
    assert_eq!(format_pending_updates_text(&all_blank, 10, 32), "");

    let pair = vec!["alpha".to_string(), "beta".to_string()];
    assert_eq!(format_orphan_preview(&pair, 2, 1), "…, …");
    assert_eq!(format_pending_updates_text(&pair, 2, 1), "…\n…");
    assert_eq!(format_orphan_preview(&pair, usize::MAX, usize::MAX), "alpha, beta");
    assert_eq!(
        format_pending_updates_text(&pair, usize::MAX, usize::MAX),
        "alpha\nbeta"
    );

    let single = vec!["only-pkg".to_string()];
    assert_eq!(format_orphan_preview(&single, 1, 32), "only-pkg");
    assert_eq!(format_orphan_preview(&single, 0, 32), "(+1)");
    assert_eq!(format_pending_updates_text(&single, 1, 32), "only-pkg");
    assert_eq!(format_pending_updates_text(&single, 0, 32), "... (+1)");

    // All 65 C0/DEL/C1 controls + 17 Bidi embedded in one update entry cannot forge extra lines.
    let mut hostile_line = String::from("pkg");
    for ch in c0_del_c1_controls() {
        hostile_line.push(ch);
    }
    for ch in ALL_17_BIDI_CHARS {
        hostile_line.push(ch);
    }
    hostile_line.push_str("1.0");
    let rendered = format_pending_updates_text(&[hostile_line], 5, 64);
    assert_eq!(rendered.lines().count(), 1);
    assert!(!rendered.contains('\r'));
    assert!(!rendered.contains('\x1b'));
    for ch in ALL_17_BIDI_CHARS {
        assert!(!rendered.contains(ch), "leaked bidi {ch:?}");
    }
}

#[test]
fn unverified_package_updates_never_display_a_zero_count() {
    use super::helpers::{update_metric, update_feedback};
    use niridesk_sys::RepositoryUpdateStatus as Status;
    use niridesk_ipc::UiLocale;
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        assert_eq!(update_metric(Status::Checked, 0, loc), "0");
        for status in [Status::Unchecked, Status::Failed, Status::ToolMissing, Status::FakerootMissing] {
            assert_ne!(update_metric(status, 0, loc), "0");
            assert_ne!(update_feedback(status, 0, loc), update_feedback(Status::Checked, 0, loc));
        }
    }
}
