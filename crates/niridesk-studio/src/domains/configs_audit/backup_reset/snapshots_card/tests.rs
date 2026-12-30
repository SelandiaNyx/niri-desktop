//! Pure snapshot copy and sanitizer regression tests. Filesystem safety is
//! covered by the private transaction fixtures in niridesk-sys.

use std::path::PathBuf;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigSnapshotMeta;

use super::helpers::{
    INITIAL_BACKUP_CAP, INITIAL_SNAPSHOT_CAP, MAX_FETCH_BACKUPS, MAX_SNAPSHOT_ERROR_CHARS,
    localize_snapshot_title, sanitize_snapshot_display, sanitize_snapshot_label,
};

type SnapshotTitleCase = (&'static str, usize, UiLocale, &'static str);

const EXPECTED_MAX_LABEL_CHARS: usize = 120;
const ALL_LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars, sorted ascending.
const ALL_17_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode whitespace scalars (`is_whitespace() && !is_control()`), sorted ascending.
const UNICODE_NON_CONTROL_WS: [char; 19] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn chars_strictly_sorted(chars: &[char]) -> bool {
    let mut idx = 1;
    while idx < chars.len() {
        if (chars[idx] as u32) <= (chars[idx - 1] as u32) {
            return false;
        }
        idx += 1;
    }
    true
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn invisible_string() -> String {
    ALL_17_INVISIBLE_CHARS.iter().copied().collect()
}

fn make_meta(id: &str, label: String) -> ConfigSnapshotMeta {
    ConfigSnapshotMeta {
        id: id.to_string(),
        label,
        created_at_ms: 1_700_000_000_000,
        file_count: 3,
        snapshot_dir: PathBuf::from("nonexistent-snapshot"),
    }
}

#[test]
fn module_constants_and_canonical_tables_hold_invariants() {
    const { assert!(INITIAL_SNAPSHOT_CAP == 12) };
    const { assert!(INITIAL_BACKUP_CAP == 40) };
    const { assert!(MAX_FETCH_BACKUPS == 1000) };
    const { assert!(INITIAL_BACKUP_CAP < MAX_FETCH_BACKUPS) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS == 240) };
    const { assert!(EXPECTED_MAX_LABEL_CHARS == 120) };
    const { assert!(ALL_LOCALES.len() == 2) };
    const { assert!(ALL_17_INVISIBLE_CHARS.len() == 17) };
    const { assert!(chars_strictly_sorted(&ALL_17_INVISIBLE_CHARS)) };
    const { assert!(UNICODE_NON_CONTROL_WS.len() == 19) };
    const { assert!(chars_strictly_sorted(&UNICODE_NON_CONTROL_WS)) };
}

#[test]
fn sanitize_snapshot_label_strips_all_17_bidi_and_normalizes_whitespace() {
    let noise = invisible_string();
    let raw = format!("  Before\t\n{noise}monitor\x00\x07\x1b\x7f   \u{00A0}\u{3000}tuning  ");
    assert_eq!(
        sanitize_snapshot_label(&raw, UiLocale::EnUs),
        "Before monitor tuning"
    );
    assert_eq!(
        sanitize_snapshot_label(&raw, UiLocale::ZhCn),
        "Before monitor tuning"
    );

    for ch in ALL_17_INVISIBLE_CHARS {
        assert_eq!(
            sanitize_snapshot_label(&format!("a{ch}b"), UiLocale::EnUs),
            "ab"
        );
        assert_eq!(
            sanitize_snapshot_label(&ch.to_string(), UiLocale::ZhCn),
            "手动创建快照"
        );
        assert_eq!(
            sanitize_snapshot_label(&ch.to_string(), UiLocale::EnUs),
            "Manual Snapshot"
        );
    }

    for ws in UNICODE_NON_CONTROL_WS {
        let input = format!("{ws}left{ws}{ws}right{ws}");
        assert_eq!(
            sanitize_snapshot_label(&input, UiLocale::EnUs),
            "left right",
            "whitespace {ws:?} failed to collapse"
        );
    }

    let only_noise = format!(" \r\n\t{noise}\x00\x07\u{0085}\u{3000} ");
    for loc in ALL_LOCALES {
        let fallback = sanitize_snapshot_label(&only_noise, loc);
        assert_eq!(
            validate_single_language_copy(to_design_locale(loc), &fallback),
            Ok(())
        );
        assert_eq!(sanitize_snapshot_label("", loc), fallback);
    }
}

#[test]
fn sanitize_snapshot_label_c0_c1_controls_and_divergence_guard() {
    let mut count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        count += 1;
        let out = sanitize_snapshot_label(&format!("a{ch}b"), UiLocale::EnUs);
        // Whitespace controls (`\t`, `\n`, VT, FF, `\r`, NEL) collapse to `' '` just like
        // `niridesk_sys::text_sanitize::sanitize_single_line`; other controls are stripped.
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(out, expected, "control {ch:?} produced unexpected output");
    }
    assert_eq!(count, 65);
}

#[test]
fn sanitize_snapshot_label_caps_at_120_scalars_without_ellipsis() {
    let exact_ascii = "a".repeat(EXPECTED_MAX_LABEL_CHARS);
    assert_eq!(
        sanitize_snapshot_label(&exact_ascii, UiLocale::EnUs),
        exact_ascii
    );

    let over_ascii = "a".repeat(EXPECTED_MAX_LABEL_CHARS + 25);
    let capped_ascii = sanitize_snapshot_label(&over_ascii, UiLocale::EnUs);
    assert_eq!(capped_ascii.chars().count(), EXPECTED_MAX_LABEL_CHARS);
    assert!(!capped_ascii.ends_with('…'));

    let with_trailing_noise = format!("{exact_ascii}   \u{202E}\n\x07extra");
    assert_eq!(
        sanitize_snapshot_label(&with_trailing_noise, UiLocale::EnUs),
        exact_ascii
    );

    // Trailing space pushed at position 120 must be popped rather than stored.
    let space_at_cap = format!("{}   b", "x".repeat(EXPECTED_MAX_LABEL_CHARS - 1));
    let trimmed = sanitize_snapshot_label(&space_at_cap, UiLocale::EnUs);
    assert_eq!(trimmed.chars().count(), EXPECTED_MAX_LABEL_CHARS - 1);
    assert!(!trimmed.ends_with(' '));

    let long_cjk = "快".repeat(200);
    let capped_cjk = sanitize_snapshot_label(&long_cjk, UiLocale::ZhCn);
    assert_eq!(capped_cjk.chars().count(), EXPECTED_MAX_LABEL_CHARS);
    assert!(!capped_cjk.ends_with('…'));

    let long_emoji = "📸".repeat(150);
    let capped_emoji = sanitize_snapshot_label(&long_emoji, UiLocale::EnUs);
    assert_eq!(capped_emoji.chars().count(), EXPECTED_MAX_LABEL_CHARS);
}

#[test]
fn sanitize_snapshot_display_handles_bidi_controls_whitespace_and_ellipsis() {
    let noise = invisible_string();
    let raw = format!("  foo\r\n{noise}bar\t\x1b\x7f\u{000B}\u{000C}\u{0085}  baz  ");
    assert_eq!(sanitize_snapshot_display(&raw, 64), "foo bar baz");
    assert_eq!(sanitize_snapshot_display(&raw, 0), "");
    assert_eq!(sanitize_snapshot_display("hello world", 7), "hello…");
    assert_eq!(sanitize_snapshot_display("hello world", 6), "hello…");
    assert_eq!(sanitize_snapshot_display("hello world", 11), "hello world");
    assert_eq!(sanitize_snapshot_display("hello world", 10), "hello wor…");
    assert_eq!(sanitize_snapshot_display("hello\u{200B}", 5), "hello");
    assert_eq!(sanitize_snapshot_display("a", 1), "a");
    assert_eq!(sanitize_snapshot_display("ab", 1), "…");
    assert_eq!(sanitize_snapshot_display("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_snapshot_display("🦀é你a", 3), "🦀é…");
    assert_eq!(
        sanitize_snapshot_display(&format!(" {noise}\r\n\t\x00 "), 32),
        ""
    );

    let unicode_ws: String = UNICODE_NON_CONTROL_WS.iter().copied().collect();
    assert_eq!(
        sanitize_snapshot_display(&format!("{unicode_ws}one{unicode_ws}two{unicode_ws}"), 32),
        "one two"
    );

    // Exhaustive C0/DEL/C1 check confirming whitespace-first behavior on display sanitizer.
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_snapshot_display(&format!("a{ch}b"), 8),
            expected,
            "{ch:?}"
        );
    }
}

#[test]
fn localize_snapshot_title_handles_hostile_labels_purity_and_idx_overflow() {
    let cases: [SnapshotTitleCase; 6] = [
        (
            "  pre-edit\u{202E}\r\n\x07now  ",
            0,
            UiLocale::EnUs,
            "pre-edit now",
        ),
        (
            "  pre-edit\u{202E}\r\n\x07now  ",
            0,
            UiLocale::ZhCn,
            "配置恢复快照 #01",
        ),
        ("调整显示器刷新率", 1, UiLocale::ZhCn, "调整显示器刷新率"),
        (
            "调整显示器刷新率",
            1,
            UiLocale::EnUs,
            "Recovery Snapshot #02",
        ),
        (
            "\u{200B}\u{FEFF}\x00\x1b\n\t",
            2,
            UiLocale::EnUs,
            "Recovery Snapshot #03",
        ),
        (
            "\u{200B}\u{FEFF}\x00\x1b\n\t",
            2,
            UiLocale::ZhCn,
            "配置恢复快照 #03",
        ),
    ];
    for (raw_label, idx, loc, expected) in cases {
        let meta = make_meta("manual-01", raw_label.to_string());
        let actual = localize_snapshot_title(&meta, idx, loc);
        assert_eq!(actual, expected, "case ({raw_label:?}, {idx}, {loc:?})");
        assert_eq!(
            validate_single_language_copy(to_design_locale(loc), &actual),
            Ok(())
        );
    }

    // Bilingual label in ZhCn / mixed CJK+ASCII in EnUs must fall back to pure copy.
    let mixed = make_meta("manual-02", "配置 · Restore now".to_string());
    assert_eq!(
        localize_snapshot_title(&mixed, 9, UiLocale::ZhCn),
        "配置恢复快照 #10"
    );
    assert_eq!(
        localize_snapshot_title(&mixed, 9, UiLocale::EnUs),
        "Recovery Snapshot #10"
    );

    // Overflow guard: `idx.saturating_add(1)` must not panic on `usize::MAX`.
    let empty = make_meta("manual-03", String::new());
    let zh_max = localize_snapshot_title(&empty, usize::MAX, UiLocale::ZhCn);
    let en_max = localize_snapshot_title(&empty, usize::MAX, UiLocale::EnUs);
    assert_eq!(zh_max, format!("配置恢复快照 #{}", usize::MAX));
    assert_eq!(en_max, format!("Recovery Snapshot #{}", usize::MAX));
    assert_eq!(
        validate_single_language_copy(DesignLocale::ZhCn, &zh_max),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(DesignLocale::EnUs, &en_max),
        Ok(())
    );

    // Exact 120-char boundary and overlong ellipsis truncation.
    let exact = make_meta("manual-04", "a".repeat(EXPECTED_MAX_LABEL_CHARS));
    assert_eq!(
        localize_snapshot_title(&exact, 0, UiLocale::EnUs)
            .chars()
            .count(),
        120
    );
    assert!(!localize_snapshot_title(&exact, 0, UiLocale::EnUs).ends_with('…'));

    let over = make_meta("manual-05", "a".repeat(EXPECTED_MAX_LABEL_CHARS + 80));
    let titled = localize_snapshot_title(&over, 0, UiLocale::EnUs);
    assert_eq!(titled.chars().count(), EXPECTED_MAX_LABEL_CHARS);
    assert!(titled.ends_with('…'));
}
