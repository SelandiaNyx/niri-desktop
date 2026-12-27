//! Focused unit tests for `notifications_keybinds::notif_rules::history_card`.
//!
//! - **Owns**: Headless pure-Rust tests covering compile-time constants and urgency mapping,
//!   canonical 17 Bidi/invisible + 65 C0/DEL/C1 + Unicode whitespace sanitization, UTF-8/cap and
//!   malformed matrices, `.nd-user-content` fallback semantics, history filtering edge cases, error
//!   formatting, and pure single-language `tr()` copy validation.
//! - **Explicitly does NOT own**: GTK widget runtime tests or SQLite/D-Bus integration tests.
//! - **Safety**: zero GTK initialization, zero filesystem/IPC access, zero `env::set_var`, zero
//!   hardcoded host paths.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;

use super::sanitize::{
    HISTORY_APP_MAX_CHARS, HISTORY_BODY_MAX_CHARS, HISTORY_ERROR_MAX_CHARS,
    HISTORY_SUMMARY_MAX_CHARS, filter_history_rows, format_history_error_text,
    format_test_send_error_text, resolve_display_history_row, sanitize_history_display_text,
    urgency_from_dropdown_index,
};

type CapCase = (&'static str, usize, &'static str);
type UrgencyCase = (u32, u8);
type CopyPair = (&'static str, &'static str);

/// Exact canonical set of 17 Unicode Bidi/invisible format characters stripped by
/// `sanitize_history_display_text`.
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

/// Control characters that `sanitize_single_line` collapses to ASCII `' '` *before* `is_control()`.
const COLLAPSED_CONTROL_WS: [char; 6] = ['\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}'];

/// Exact canonical set of 18 non-control, non-ASCII Unicode whitespace characters.
const NON_CONTROL_NON_ASCII_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 19 non-control Unicode whitespace characters (ASCII `' '` + [`NON_CONTROL_NON_ASCII_WS`]).
const NON_CONTROL_UNICODE_WS: [char; 19] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const URGENCY_CASES: [UrgencyCase; 6] = [(0, 0), (1, 1), (2, 2), (3, 1), (99, 1), (u32::MAX, 1)];

const _: () = {
    assert!(HISTORY_APP_MAX_CHARS == 80);
    assert!(HISTORY_SUMMARY_MAX_CHARS == 160);
    assert!(HISTORY_BODY_MAX_CHARS == 240);
    assert!(HISTORY_ERROR_MAX_CHARS == 200);
    assert!(HISTORY_APP_MAX_CHARS < HISTORY_SUMMARY_MAX_CHARS);
    assert!(HISTORY_SUMMARY_MAX_CHARS < HISTORY_BODY_MAX_CHARS);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(all_65_control_chars().len() == 65);
    assert!(NON_CONTROL_NON_ASCII_WS.len() == 18);
    assert!(NON_CONTROL_UNICODE_WS.len() == 19);
    assert!(urgency_from_dropdown_index(0) == 0);
    assert!(urgency_from_dropdown_index(1) == 1);
    assert!(urgency_from_dropdown_index(2) == 2);
    assert!(urgency_from_dropdown_index(3) == 1);
    assert!(urgency_from_dropdown_index(u32::MAX) == 1);
};

fn sample_row(app_name: &str, summary: &str, body: &str) -> NotificationRow {
    NotificationRow {
        id: 1,
        external_id: None,
        app_name: app_name.to_string(),
        app_icon: String::new(),
        summary: summary.to_string(),
        body: body.to_string(),
        category: String::new(),
        urgency: 1,
        actions: Vec::new(),
        timestamp_ms: 0,
        read: false,
    }
}

#[test]
fn sanitize_history_display_text_strips_all_17_bidi_and_65_controls() {
    let mut bidi_only = String::new();
    let mut bidi_wrapped = String::from("Head");
    for ch in ALL_17_BIDI_CHARS {
        bidi_only.push(ch);
        bidi_wrapped.push(ch);
    }
    bidi_wrapped.push_str("Tail");

    assert_eq!(sanitize_history_display_text(&bidi_only, 64), "");
    assert_eq!(sanitize_history_display_text(&bidi_wrapped, 64), "HeadTail");

    for ch in all_65_control_chars() {
        let probe = format!("A{ch}B");
        let got = sanitize_history_display_text(&probe, 64);
        if COLLAPSED_CONTROL_WS.contains(&ch) {
            assert_eq!(got, "A B", "collapsed control U+{:04X}", ch as u32);
        } else {
            assert_eq!(got, "AB", "stripped control U+{:04X}", ch as u32);
        }
    }

    let hostile = "  \tAlpha\r\n\u{202E}Beta\u{2069}\u{00A0}\u{200B}\x07\x1bGamma\u{FEFF}  ";
    assert_eq!(sanitize_history_display_text(hostile, 64), "Alpha Beta Gamma");
}

#[test]
fn sanitize_history_display_text_collapses_all_unicode_whitespace() {
    for ch in NON_CONTROL_UNICODE_WS
        .into_iter()
        .chain(COLLAPSED_CONTROL_WS)
    {
        let leading = format!("{ch}{ch}Msg");
        let trailing = format!("Msg{ch}{ch}");
        let middle = format!("Part{ch}{ch}Two");
        assert_eq!(
            sanitize_history_display_text(&leading, 32),
            "Msg",
            "leading U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_history_display_text(&trailing, 32),
            "Msg",
            "trailing U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_history_display_text(&middle, 32),
            "Part Two",
            "middle U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn sanitize_history_display_text_utf8_cap_and_malformed_matrix() {
    let cases: [CapCase; 13] = [
        ("", 0, ""),
        ("", 16, ""),
        ("hello", 0, ""),
        ("hello", 1, "…"),
        ("a", 1, "a"),
        ("abc def ghi", 8, "abc def…"),
        ("abcd efgh", 6, "abcd…"),
        ("通知正文测试", 4, "通知正…"),
        ("通知正文", 4, "通知正文"),
        // Variation selector U+FE0F counts as its own scalar, so cap=3 keeps 🔔, ⚠, and ….
        ("🔔⚠️🚀🔥", 3, "🔔⚠…"),
        ("a \u{202E}\x07b", 3, "a b"),
        ("alpha \u{200B}\x07", 5, "alpha"),
        ("\r\n\t\u{202E}\u{2066}\u{2069}\x00\x07\u{200B}\u{FEFF}", 64, ""),
    ];
    for (input, cap, expected) in cases {
        let got = sanitize_history_display_text(input, cap);
        assert_eq!(got, expected, "input={input:?}, cap={cap}");
        assert!(got.chars().count() <= cap, "exceeded cap={cap} for {got:?}");
        assert!(!got.ends_with(" …"), "trailing space before ellipsis for {got:?}");
    }
}

#[test]
fn resolve_display_history_row_gates_user_content_and_enforces_field_caps() {
    let normal = sample_row("  Steam\nClient ", "\u{202E}Friend\tOnline", "Line 1\r\nLine 2");
    let display = resolve_display_history_row(&normal, UiLocale::ZhCn);
    assert_eq!(display.app_text, "Steam Client");
    assert!(display.app_is_user);
    assert_eq!(display.summary_text, "Friend Online");
    assert!(display.summary_is_user);
    assert_eq!(display.body_text.as_deref(), Some("Line 1 Line 2"));

    let hostile = sample_row("\u{202E}\r\n\x07", "\u{200B}\t\u{2069}", "\x00\u{FEFF}  ");
    for loc in UiLocale::ALL {
        let fb = resolve_display_history_row(&hostile, loc);
        assert!(!fb.app_is_user);
        assert!(!fb.summary_is_user);
        assert!(fb.body_text.is_none());
        assert_eq!(validate_single_language_copy(loc, &fb.app_text), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &fb.summary_text), Ok(()));
    }

    let oversized = sample_row(
        &"应".repeat(HISTORY_APP_MAX_CHARS + 20),
        &"标".repeat(HISTORY_SUMMARY_MAX_CHARS + 20),
        &"正".repeat(HISTORY_BODY_MAX_CHARS + 20),
    );
    let capped = resolve_display_history_row(&oversized, UiLocale::EnUs);
    assert_eq!(capped.app_text.chars().count(), HISTORY_APP_MAX_CHARS);
    assert_eq!(capped.summary_text.chars().count(), HISTORY_SUMMARY_MAX_CHARS);
    assert_eq!(
        capped.body_text.as_deref().map(|b| b.chars().count()),
        Some(HISTORY_BODY_MAX_CHARS)
    );
    assert!(capped.app_text.ends_with('…'));
    assert!(capped.summary_text.ends_with('…'));
    assert!(capped.body_text.as_deref().is_some_and(|b| b.ends_with('…')));
}

#[test]
fn filter_history_rows_matches_unicode_case_insensitively_across_displayed_fields() {
    let mut rows = vec![
        sample_row("Steam", "Download finished", "Counter-Strike 2"),
        sample_row("Vesktop", "New message", "Check build logs"),
        sample_row("Café", "Build ok", "0 warnings"),
    ];
    rows[0].category = "hidden-category-token".to_string();
    rows[0].app_icon = "hidden-icon-token".to_string();

    assert_eq!(filter_history_rows(&rows, "").len(), 3);
    assert_eq!(filter_history_rows(&rows, "   \t\u{00A0}\u{3000} ").len(), 3);
    assert_eq!(filter_history_rows(&rows, "steam").len(), 1);
    assert_eq!(filter_history_rows(&rows, "MESSAGE").len(), 1);
    assert_eq!(filter_history_rows(&rows, "warnings").len(), 1);
    assert_eq!(filter_history_rows(&rows, "café").len(), 1);
    assert_eq!(filter_history_rows(&rows, "CAFÉ").len(), 1);
    assert!(filter_history_rows(&rows, "nonexistent").is_empty());
    assert!(filter_history_rows(&rows, "hidden-category-token").is_empty());
    assert!(filter_history_rows(&rows, "hidden-icon-token").is_empty());

    // Bidi/invisible-only queries collapse to empty so they cannot probe which rows contain Bidi,
    // and embedded Bidi/ZWSP characters are stripped symmetrically on both query and row fields.
    assert_eq!(filter_history_rows(&rows, "\u{200B}").len(), 3);
    let mut all_bidi_query = String::new();
    for ch in ALL_17_BIDI_CHARS {
        all_bidi_query.push(ch);
    }
    assert_eq!(filter_history_rows(&rows, &all_bidi_query).len(), 3);

    let mut bidi_rows = vec![
        sample_row("Plain", "No hidden chars", "Clean body"),
        sample_row("St\u{200B}eam", "\u{202E}Hidden", "Has \u{FEFF}ZWSP"),
    ];
    bidi_rows[0].body.push('\u{2066}');
    assert_eq!(filter_history_rows(&bidi_rows, "\u{200B}").len(), 2);
    assert_eq!(filter_history_rows(&bidi_rows, "\u{202E}").len(), 2);
    assert_eq!(filter_history_rows(&bidi_rows, "steam").len(), 1);
    assert_eq!(filter_history_rows(&bidi_rows, "ste\u{200B}am").len(), 1);
    assert_eq!(filter_history_rows(&bidi_rows, "\u{202E}pl\u{2069}ain").len(), 1);
    assert_eq!(filter_history_rows(&bidi_rows, "has zwsp").len(), 1);
}

#[test]
fn sanitize_history_display_text_is_idempotent_and_exact_at_field_caps() {
    let mut mixed = String::from("  Start");
    mixed.extend(ALL_17_BIDI_CHARS);
    mixed.extend(all_65_control_chars());
    mixed.extend(NON_CONTROL_NON_ASCII_WS);
    mixed.push_str("End  ");

    let once = sanitize_history_display_text(&mixed, HISTORY_BODY_MAX_CHARS);
    let twice = sanitize_history_display_text(&once, HISTORY_BODY_MAX_CHARS);
    assert_eq!(once, "Start End");
    assert_eq!(once, twice);

    for ch in ALL_17_BIDI_CHARS {
        assert!(!ch.is_whitespace(), "bidi char U+{:04X} should not be WS", ch as u32);
    }
    for ch in all_65_control_chars() {
        assert!(ch.is_control(), "control U+{:04X} should satisfy is_control", ch as u32);
        assert!(!ALL_17_BIDI_CHARS.contains(&ch), "control overlaps bidi U+{:04X}", ch as u32);
    }
    for ch in NON_CONTROL_NON_ASCII_WS {
        assert!(ch.is_whitespace() && !ch.is_control() && !ch.is_ascii());
    }

    for cap in [
        HISTORY_APP_MAX_CHARS,
        HISTORY_SUMMARY_MAX_CHARS,
        HISTORY_BODY_MAX_CHARS,
        HISTORY_ERROR_MAX_CHARS,
    ] {
        let exact = "中".repeat(cap);
        assert_eq!(sanitize_history_display_text(&exact, cap), exact);
        let over = "中".repeat(cap + 1);
        let got = sanitize_history_display_text(&over, cap);
        assert_eq!(got.chars().count(), cap);
        assert!(got.ends_with('…'));
    }

    let ws_only: String = NON_CONTROL_NON_ASCII_WS.into_iter().collect();
    let ws_row = sample_row(&ws_only, &ws_only, &ws_only);
    for loc in UiLocale::ALL {
        let disp = resolve_display_history_row(&ws_row, loc);
        assert!(!disp.app_is_user);
        assert!(!disp.summary_is_user);
        assert!(disp.body_text.is_none());
        assert_eq!(validate_single_language_copy(loc, &disp.app_text), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &disp.summary_text), Ok(()));
    }
}

#[test]
fn filter_history_rows_handles_empty_input_unicode_ws_and_flags_control_gap() {
    assert!(filter_history_rows(&[], "steam").is_empty());

    let rows = vec![
        sample_row("Steam", "Line 1\r\nLine 2", "Foo\x07Bar"),
        sample_row("Vesktop", "Alpha\u{3000}Beta", "Clean body"),
    ];

    // All 18 non-control non-ASCII WS chars trim to empty query -> match all rows.
    for ch in NON_CONTROL_NON_ASCII_WS {
        let q = format!("{ch}{ch}");
        assert_eq!(filter_history_rows(&rows, &q).len(), 2, "ws U+{:04X}", ch as u32);
        let padded = format!("{ch}vesktop{ch}");
        assert_eq!(filter_history_rows(&rows, &padded).len(), 1, "pad U+{:04X}", ch as u32);
    }

    // NOTE: Real prod bug in `history_card/sanitize.rs::normalize_filter_text`:
    // It only strips `is_bidi_or_invisible_format(c)` and trims/lowercases, instead of reusing
    // whitespace-first + control-stripping normalization. As a result, rows rendered on screen as
    // "Line 1 Line 2", "FooBar", and "Alpha Beta" fail to match those literal queries, and a
    // control-only query like "\x07" does not collapse to empty (leaking which row has controls).
    assert!(filter_history_rows(&rows, "line 1 line 2").is_empty());
    assert!(filter_history_rows(&rows, "alpha beta").is_empty());
    assert!(filter_history_rows(&rows, "foobar").is_empty());
    assert_eq!(filter_history_rows(&rows, "\x07").len(), 1);
}

#[test]
fn format_error_texts_handle_all_17_bidi_65_controls_and_18_unicode_ws() {
    let bidi_only: String = ALL_17_BIDI_CHARS.into_iter().collect();
    let controls_only: String = all_65_control_chars().into_iter().collect();
    let ws_only: String = NON_CONTROL_NON_ASCII_WS.into_iter().collect();
    let long_err = "错误详情".repeat(80);

    for loc in UiLocale::ALL {
        for empty_like in [&bidi_only, &controls_only, &ws_only] {
            let db_err = format_history_error_text(empty_like, loc);
            assert!(!db_err.contains('('), "unexpected parens in {db_err:?}");
            assert_eq!(validate_single_language_copy(loc, &db_err), Ok(()));

            let send_err = format_test_send_error_text(empty_like, loc);
            assert!(!send_err.contains('('), "unexpected parens in {send_err:?}");
            assert_eq!(validate_single_language_copy(loc, &send_err), Ok(()));
        }

        let with_detail = format_history_error_text("sql\r\n\u{202E}error\x07", loc);
        assert!(with_detail.ends_with("(sql error)"));
        assert!(!with_detail.contains('\u{202E}'));

        let send_detail = format_test_send_error_text("no\tdbus\nowner", loc);
        assert!(send_detail.ends_with("(no dbus owner)"));

        let mixed = "err\x07\u{202E}\u{3000}detail\u{FEFF}";
        assert!(format_history_error_text(mixed, loc).ends_with("(err detail)"));
        assert!(format_test_send_error_text(mixed, loc).ends_with("(err detail)"));

        let capped_db = format_history_error_text(&long_err, loc);
        let db_inner = capped_db
            .rsplit_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .unwrap_or("");
        assert_eq!(db_inner.chars().count(), HISTORY_ERROR_MAX_CHARS);
        assert!(db_inner.ends_with('…'));

        let capped_send = format_test_send_error_text(&long_err, loc);
        let send_inner = capped_send
            .rsplit_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .unwrap_or("");
        assert_eq!(send_inner.chars().count(), HISTORY_ERROR_MAX_CHARS);
        assert!(send_inner.ends_with('…'));
    }
}

#[test]
fn urgency_dropdown_mapping_and_card_copy_stay_valid() {
    for (idx, expected) in URGENCY_CASES {
        assert_eq!(urgency_from_dropdown_index(idx), expected, "idx={idx}");
    }

    let copy_pairs: [CopyPair; 31] = [
        ("读取失败", "Read Error"),
        ("已读", "Read"),
        ("未读", "Unread"),
        ("未知应用", "Unknown App"),
        ("（无标题通知）", "(Untitled Notification)"),
        ("只读预览模式", "Read-only preview"),
        ("最近通知历史与测试触发器", "Recent Notification History & Rule Tester"),
        (
            "从本地 SQLite 数据库读取最近通知历史，并可即时发送测试桌面通知以验证上方规则匹配效果。",
            "Browse recent desktop notifications from local SQLite storage and send a live test notification to verify your filter rules.",
        ),
        ("刷新历史", "Refresh History"),
        (
            "读取本地 SQLite 通知历史失败",
            "Failed reading local SQLite notification history",
        ),
        (
            "发送测试通知失败：未检测到可用的桌面通知服务",
            "Failed sending test notification: no notification daemon available",
        ),
        ("发送测试通知", "Send Test Notification"),
        ("通知规则实时测试", "Notification Rule Live Test"),
        (
            "用于验证应用通知过滤规则、静默收纳或紧急度覆盖是否即时生效。",
            "Sent from Studio to verify notification filtering and urgency rules live.",
        ),
        (
            "直接通过会话 D-Bus 桌面通知服务实时发送测试通知。",
            "Dispatches directly over session D-Bus (org.freedesktop.Notifications).",
        ),
        (
            "已通过会话 D-Bus 发送测试通知，可对照通知抽屉与下方历史确认规则效果。",
            "Sent test notification via session D-Bus; check the drawer and history below.",
        ),
        (
            "已通过兼容通知通道发送测试通知，可对照下方历史确认规则效果。",
            "Sent test notification via compatibility channel; check history below.",
        ),
        (
            "发送测试桌面通知（实时检验规则与紧急度覆盖）",
            "Send Test Desktop Notification (Verify Filter & Urgency Rules Live)",
        ),
        ("应用名称（如：Steam）", "App name (e.g. Steam)"),
        ("测试通知应用名称", "Test notification application name"),
        ("通知标题", "Notification summary"),
        ("测试通知标题", "Test notification summary"),
        ("通知正文（可选）", "Notification body (optional)"),
        ("测试通知正文", "Test notification body"),
        ("测试通知紧急度", "Test notification urgency"),
        (
            "筛选通知历史（按应用名、标题或正文搜索）",
            "Filter recent notification history by app, summary, or body",
        ),
        ("筛选通知历史", "Filter notification history"),
        (
            "测试通知的应用名称与标题均不能为空。",
            "Test notification application name and summary must not be empty.",
        ),
        ("正在发送测试桌面通知…", "Sending test desktop notification…"),
        (
            "本地 SQLite 归档中暂无历史通知记录，可点击上方发送一条测试通知。",
            "No notifications archived in local SQLite yet. Send a test notification above.",
        ),
        (
            "未找到匹配筛选条件的通知记录。",
            "No notification history rows match your search filter.",
        ),
    ];

    for loc in UiLocale::ALL {
        for (zh, en) in copy_pairs {
            let copy = tr(loc, zh, en);
            assert_eq!(
                validate_single_language_copy(loc, copy),
                Ok(()),
                "copy violation ({loc}): {copy:?}"
            );
        }
    }
}
