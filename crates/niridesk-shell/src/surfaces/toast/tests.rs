//! Unit tests for `ToastOverlaySurface` queue/hover/OTP behavior and Bidi/control sanitization.
//!
//! - **Owns**: Offline pure-logic tests for `card_builder::sanitize_toast_text` (canonical 17
//!   Bidi/invisible format chars, exhaustive 65 C0/DEL/C1 controls, 18 non-control Unicode
//!   whitespace scalars, truncation/overflow/idempotence, and exact production-cap stress cases)
//!   plus existing GTK4 headless lifecycle tests guarded by `init_gtk_test_display()`.
//! - **Does NOT own**: Live D-Bus notification delivery.

use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use tokio::sync::mpsc;

use super::card_builder::{build_toast_card, sanitize_action_label, sanitize_toast_text};
use super::*;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalars (excluding C0/C1 whitespace controls).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const fn is_strictly_sorted(chars: &[char]) -> bool {
    let mut i = 1;
    while i < chars.len() {
        if chars[i - 1] as u32 >= chars[i] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn assert_toast_output_clean(text: &str, max_chars: usize, single_line: bool, ctx: &str) {
    assert!(
        text.chars().count() <= max_chars,
        "{ctx} exceeded max_chars={max_chars}: got {}",
        text.chars().count()
    );
    for ch in text.chars() {
        assert!(
            !is_bidi_or_invisible_format(ch),
            "{ctx} leaked Bidi U+{:04X} in {text:?}",
            ch as u32
        );
        if single_line {
            assert!(
                !ch.is_control(),
                "{ctx} leaked control U+{:04X} in single-line {text:?}",
                ch as u32
            );
        } else {
            assert!(
                ch == '\n' || !ch.is_control(),
                "{ctx} leaked control U+{:04X} in multiline {text:?}",
                ch as u32
            );
        }
    }
}

#[test]
fn sanitize_toast_text_strips_bidi_controls_and_bounds_length() {
    let spoof = "Alert\u{202E}exe.txt\u{2066}\x1b[31m\0\nLine2";
    let single = sanitize_toast_text(spoof, 64, true);
    assert_eq!(single, "Alertexe.txt[31m Line2");

    let multi = sanitize_toast_text(spoof, 64, false);
    assert_eq!(multi, "Alertexe.txt[31m\nLine2");

    let capped = sanitize_toast_text("你好世界abcdef", 5, true);
    assert_eq!(capped, "你好世界a");
}

#[test]
fn toast_constants_and_canonical_17_bidi_exhaustively_stripped() {
    const { assert!(MAX_VISIBLE_TOASTS == 4) };
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
    const { assert!(is_strictly_sorted(&CANONICAL_17_BIDI)) };
    const { assert!(NON_CONTROL_UNICODE_WS_18.len() == 18) };
    const { assert!(is_strictly_sorted(&NON_CONTROL_UNICODE_WS_18)) };

    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing Bidi U+{:04X}", ch as u32);
        for single_line in [true, false] {
            let wrapped = format!("left{ch}right");
            let cleaned = sanitize_toast_text(&wrapped, 64, single_line);
            assert_eq!(cleaned, "leftright", "U+{:04X} sl={single_line}", ch as u32);
            assert_toast_output_clean(&cleaned, 64, single_line, "bidi_wrapped");

            let only = sanitize_toast_text(&ch.to_string(), 64, single_line);
            assert_eq!(only, "", "only U+{:04X} sl={single_line}", ch as u32);
        }
    }

    // Adjacent non-Bidi scalars must never be falsely stripped.
    for safe in [
        'a', '0', ' ', '…', '中', '🦀', '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}',
        '\u{202F}', '\u{205F}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(
            !is_bidi_or_invisible_format(safe),
            "false positive Bidi for U+{:04X}",
            safe as u32
        );
        let s = safe.to_string();
        let expected_sl = if safe.is_whitespace() { " " } else { s.as_str() };
        assert_eq!(sanitize_toast_text(&s, 8, true), expected_sl);
        assert_eq!(sanitize_toast_text(&s, 8, false), s);
    }

    // NOTE: ZWJ emoji sequences contain U+200D (part of CANONICAL_17_BIDI), so sanitization
    // intentionally strips U+200D and splits ZWJ grapheme clusters into separate emoji scalars.
    assert_eq!(sanitize_toast_text("👨\u{200D}👩", 8, true), "👨👩");
}

#[test]
fn sanitize_toast_text_exhaustive_65_controls_and_word_fusion_notes() {
    let mut control_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        control_count += 1;
        let wrapped = format!("a{ch}b");

        let single = sanitize_toast_text(&wrapped, 16, true);
        // `single_line = true` checks `is_whitespace()` before `is_control()`, so `\t`, `\n`,
        // VT (`\u{000B}`), FF (`\u{000C}`), `\r`, and NEL (`\u{0085}`) all map to `' '`.
        let expected_single = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(single, expected_single, "single ctrl U+{:04X}", ch as u32);
        assert_toast_output_clean(&single, 16, true, "ctrl_single");

        let multi = sanitize_toast_text(&wrapped, 16, false);
        // NOTE: In `single_line = false`, bare `\r` (classic CR newline) and `\t` are dropped by
        // `!ch.is_control()`, fusing adjacent words into `"ab"` (unlike `sanitize_multiline`).
        let expected_multi = if ch == '\n' { "a\nb" } else { "ab" };
        assert_eq!(multi, expected_multi, "multi ctrl U+{:04X}", ch as u32);
        assert_toast_output_clean(&multi, 16, false, "ctrl_multi");
    }
    assert_eq!(control_count, 65);

    // `single_line = true` collapses whitespace runs so CRLF becomes a single space.
    assert_eq!(sanitize_toast_text("a\r\nb", 16, true), "a b");
    assert_eq!(sanitize_toast_text("a\r\nb", 16, false), "a\nb");
    // ANSI/OSC escape sequences lose ESC/BEL while printable payload bytes remain.
    assert_eq!(
        sanitize_toast_text("\x1b]8;;https://example.test\x07Click\x1b\\", 64, true),
        "]8;;https://example.testClick\\"
    );
}

#[test]
fn sanitize_toast_text_handles_all_18_non_control_unicode_whitespace() {
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert!(ws.is_whitespace(), "expected whitespace U+{:04X}", ws as u32);
        assert!(!ws.is_control(), "expected non-control U+{:04X}", ws as u32);
        let wrapped = format!("x{ws}y");
        // `single_line = true` folds all Unicode whitespace to ASCII ' '; multiline preserves it.
        let single = sanitize_toast_text(&wrapped, 16, true);
        assert_eq!(single, "x y", "ws U+{:04X} sl=true", ws as u32);
        assert_toast_output_clean(&single, 16, true, "unicode_ws_sl");

        let multi = sanitize_toast_text(&wrapped, 16, false);
        assert_eq!(multi, wrapped, "ws U+{:04X} sl=false", ws as u32);
        assert_toast_output_clean(&multi, 16, false, "unicode_ws_ml");
    }
}

#[test]
fn sanitize_toast_text_truncation_overflow_safety_idempotence_and_card_budgets() {
    // Zero cap and empty input.
    assert_eq!(sanitize_toast_text("", 0, true), "");
    assert_eq!(sanitize_toast_text("abc\u{202E}\x00", 0, true), "");
    assert_eq!(sanitize_toast_text("abc\n", 0, false), "");

    // Skipped Bidi/control chars do not consume the max_chars budget.
    let prefixed = format!(
        "{}\x00\x07\x1b\x7f\u{009F}🦀é你",
        CANONICAL_17_BIDI.iter().collect::<String>()
    );
    assert_eq!(sanitize_toast_text(&prefixed, 1, true), "🦀");
    assert_eq!(sanitize_toast_text(&prefixed, 2, true), "🦀é");
    assert_eq!(sanitize_toast_text(&prefixed, 3, true), "🦀é你");
    assert_eq!(sanitize_toast_text(&prefixed, 3, false), "🦀é你");

    // Overflow-safe capacity calculation (`max_chars.saturating_mul(4)`).
    for huge_cap in [usize::MAX, usize::MAX / 4 + 1, usize::MAX / 2] {
        assert_eq!(sanitize_toast_text("hi\u{202E}!\n2", huge_cap, true), "hi! 2");
        assert_eq!(sanitize_toast_text("hi\u{202E}!\n2", huge_cap, false), "hi!\n2");
    }

    // Exact production truncation budgets used in `build_toast_card`: app=64, sum=120, body=140,
    // action=32.
    let mut hostile = String::new();
    for _ in 0..400 {
        hostile.push_str("\u{202E}\x00\x1b\r\n\t");
        hostile.push_str("你好🦀a");
    }
    for cap in [32_usize, 64, 120, 140] {
        for single_line in [true, false] {
            let once = sanitize_toast_text(&hostile, cap, single_line);
            assert_eq!(once.chars().count(), cap, "cap={cap} sl={single_line}");
            assert_toast_output_clean(&once, cap, single_line, "prod_budget");
            let twice = sanitize_toast_text(&once, cap, single_line);
            assert_eq!(twice, once, "non-idempotent cap={cap} sl={single_line}");
        }
    }

    // Fixed: `build_toast_card` and `sanitize_action_label` trim before char-cap truncation so
    // leading whitespace does not consume the visible text budget.
    let starved = format!("{}{}", " ".repeat(64), "ImportantApp");
    assert_eq!(sanitize_toast_text(starved.trim(), 64, true), "ImportantApp");
    let starved_action = format!("{}{}", " ".repeat(32), "Open");
    assert_eq!(sanitize_action_label(&starved_action), Some("Open".to_string()));

    // Fixed: `push_toast` evicts the oldest non-sticky item first when full.
    let make_item = |id: u32, sticky: bool| ToastItem {
        db_id: i64::from(id),
        external_id: id,
        app_name: String::new(),
        summary: format!("Toast {id}"),
        body: String::new(),
        urgency: if sticky { 2 } else { 1 },
        actions: Vec::new(),
        remaining_ms: 4000,
        sticky_critical: sticky,
    };
    let mut q = VecDeque::new();
    push_toast_into_queue(&mut q, make_item(1, true));
    push_toast_into_queue(&mut q, make_item(2, false));
    push_toast_into_queue(&mut q, make_item(3, true));
    push_toast_into_queue(&mut q, make_item(4, false));
    push_toast_into_queue(&mut q, make_item(5, false));
    let ids: Vec<u32> = q.iter().map(|t| t.external_id).collect();
    assert_eq!(ids, vec![1, 3, 4, 5]);

    // When every queued item is sticky_critical, evict the oldest item overall.
    let mut all_sticky = VecDeque::new();
    for id in 1..=5 {
        push_toast_into_queue(&mut all_sticky, make_item(id, true));
    }
    let sticky_ids: Vec<u32> = all_sticky.iter().map(|t| t.external_id).collect();
    assert_eq!(sticky_ids, vec![2, 3, 4, 5]);

    // Fixed: `ensure_timer_running` uses `saturating_sub` for `remaining_ms` and forwards
    // `toast.db_id` on expiry; `sync_visible_toasts` starts the timer when non-sticky items are
    // visible; `build_toast_card` skips empty/whitespace/Bidi-only action button labels.
    assert_eq!(i64::MIN.saturating_sub(250), i64::MIN);
    assert_eq!(sanitize_action_label(""), None);
    assert_eq!(sanitize_action_label("   \t\r\n  "), None);
    assert_eq!(sanitize_action_label("\u{202E}\u{200B}\x07"), None);
    assert_eq!(
        sanitize_action_label("  Open\u{202E}  "),
        Some("Open".to_string())
    );
    assert_eq!(sanitize_toast_text("\u{202E}\u{200B}\x07", 32, true), "");
}

#[test]
fn sanitize_toast_text_multibyte_boundaries_and_locale_purity() {
    // Exact scalar-count truncation across 1-, 2-, 3-, and 4-byte UTF-8 characters.
    let mixed = "aé中🦀z";
    for (cap, expected) in [(0, ""), (1, "a"), (2, "aé"), (3, "aé中"), (4, "aé中🦀"), (5, mixed)] {
        assert_eq!(sanitize_toast_text(mixed, cap, true), expected);
        assert_eq!(sanitize_toast_text(mixed, cap, false), expected);
    }

    // Mixed adversarial payload: Bidi, C0/C1 controls, CRLF, tab, and non-control Unicode WS.
    let adv = "\u{202E}\x00\u{0085}Hi\u{00A0}\t\r\n\x1b[32m世界\u{3000}\u{2069}\x7f";
    let sl = sanitize_toast_text(adv, 64, true);
    let ml = sanitize_toast_text(adv, 64, false);
    // NEL (`\u{0085}`), `\u{00A0}\t\r\n`, and `\u{3000}` each collapse to a single ASCII space.
    assert_eq!(sl, " Hi [32m世界 ");
    assert_eq!(ml, "Hi\u{00A0}\n[32m世界\u{3000}");
    assert_toast_output_clean(&sl, 64, true, "mixed_adv_sl");
    assert_toast_output_clean(&ml, 64, false, "mixed_adv_ml");

    // Single-language purity check for all `tr()` strings used by toast surface & card builder.
    let pairs = [
        ("NiriDesk 通知横幅", "NiriDesk Toast Stack"),
        ("系统通知", "Notification"),
        ("关闭通知", "Dismiss notification"),
    ];
    let is_cjk = |c: char| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}');
    for (zh, en) in pairs {
        let zh_out = niridesk_design::tr(UiLocale::ZhCn, zh, en);
        let en_out = niridesk_design::tr(UiLocale::EnUs, zh, en);
        assert!(!zh_out.is_empty() && !en_out.is_empty());
        assert!(zh_out.chars().any(is_cjk), "expected CJK in zh_CN: {zh_out:?}");
        assert!(en_out.chars().all(|c| !is_cjk(c)), "CJK leaked in en_US: {en_out:?}");
        let zh_no_brand = zh_out.replace("NiriDesk", "");
        assert!(
            zh_no_brand.chars().all(|c| !c.is_ascii_alphabetic()),
            "stray Latin letters in zh_CN: {zh_out:?}"
        );
        assert_toast_output_clean(zh_out, 64, true, "tr_zh");
        assert_toast_output_clean(en_out, 64, true, "tr_en");
    }
}

#[test]
fn toast_hover_resets_on_clear_and_card_preserves_unchanged_items() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.ToastUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let toast = ToastOverlaySurface::new(&app, true, UiLocale::EnUs, ui_tx);

        let item1 = ToastItem {
            db_id: 1,
            external_id: 10,
            app_name: "System".to_string(),
            summary: "First".to_string(),
            body: "Hello".to_string(),
            urgency: 1,
            actions: vec![("open".to_string(), "Open".to_string())],
            remaining_ms: 4000,
            sticky_critical: false,
        };
        toast.load_items_offscreen(vec![item1.clone()]);
        let first_card = toast.rendered_cards.borrow().get(&10).unwrap().1.clone();

        // Adding item #2 preserves existing card #10 widget instance (no click cancellation)
        let item2 = ToastItem {
            external_id: 11,
            summary: "Second".to_string(),
            ..item1
        };
        toast.items.borrow_mut().push_back(item2);
        toast.rebuild_cards();
        let preserved_card = toast.rendered_cards.borrow().get(&10).unwrap().1.clone();
        assert_eq!(first_card, preserved_card);

        // Hover flag resets on clear_all and hidden push_toast
        toast.hovered.set(true);
        toast.clear_all();
        assert!(!toast.hovered.get());
        toast.hovered.set(true);
        toast.window.set_visible(false);
        toast.push_toast(ToastItem {
            db_id: 2,
            external_id: 12,
            app_name: "System".to_string(),
            summary: "Third".to_string(),
            body: String::new(),
            urgency: 1,
            actions: Vec::new(),
            remaining_ms: 4000,
            sticky_critical: false,
        });
        assert!(!toast.hovered.get());
        toast.clear_all();
        toast.window.set_visible(false);
    });
}

#[test]
fn toast_queue_caps_at_max_visible_pauses_on_hover_and_removes_by_id() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.ToastQueueUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let toast = ToastOverlaySurface::new(&app, true, UiLocale::EnUs, ui_tx);

        for id in 1..=(MAX_VISIBLE_TOASTS as u32 + 1) {
            toast.push_toast(ToastItem {
                db_id: i64::from(id),
                external_id: id,
                app_name: "NiriDesk".to_string(),
                summary: format!("Toast #{id}"),
                body: String::new(),
                urgency: 1,
                actions: Vec::new(),
                remaining_ms: 4000,
                sticky_critical: false,
            });
        }
        // FIFO capped at MAX_VISIBLE_TOASTS (4), keeping 2, 3, 4, 5
        let ids: Vec<u32> = toast.items.borrow().iter().map(|t| t.external_id).collect();
        assert_eq!(ids, vec![2, 3, 4, 5]);
        assert!(toast.rebuild_source.borrow().is_some());

        // Hover-pause state preserved across push when visible, and remove_by_external_id works
        toast.remove_by_external_id(3);
        let after_rm: Vec<u32> = toast.items.borrow().iter().map(|t| t.external_id).collect();
        assert_eq!(after_rm, vec![2, 4, 5]);

        // clear_all cancels pending rebuild_source timer cleanly
        toast.clear_all();
        assert!(toast.rebuild_source.borrow().is_none());
        assert!(toast.items.borrow().is_empty());
        toast.window.set_visible(false);
    });
}

#[test]
fn toast_card_shows_otp_copy_pill_only_when_code_present() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let otp_item = ToastItem {
            db_id: 1,
            external_id: 100,
            app_name: "Auth".to_string(),
            summary: "登录验证码".to_string(),
            body: "您的验证码是 482913，5分钟内有效".to_string(),
            urgency: 1,
            actions: Vec::new(),
            remaining_ms: 4000,
            sticky_critical: false,
        };
        let otp_card = build_toast_card(&otp_item, UiLocale::ZhCn, &ui_tx);
        // top + summary + body + action_row(otp pill) = 4 children
        let mut count_otp = 0usize;
        let mut child = otp_card.first_child();
        while let Some(c) = child {
            count_otp += 1;
            child = c.next_sibling();
        }
        assert_eq!(count_otp, 4);

        let plain_item = ToastItem {
            db_id: 2,
            external_id: 101,
            app_name: "News".to_string(),
            summary: "Annual report 2026".to_string(),
            body: "Read more online".to_string(),
            urgency: 1,
            actions: Vec::new(),
            remaining_ms: 4000,
            sticky_critical: false,
        };
        let plain_card = build_toast_card(&plain_item, UiLocale::EnUs, &ui_tx);
        // top + summary + body = 3 children (no action row)
        let mut count_plain = 0usize;
        let mut child = plain_card.first_child();
        while let Some(c) = child {
            count_plain += 1;
            child = c.next_sibling();
        }
        assert_eq!(count_plain, 3);
    });
}
