//! Headless unit tests for `card_build` Bidi/control sanitization, Polkit error formatting,
//! single-language EN/ZH copy purity, and weak refresh-slot lifecycle semantics.
//!
//! - **Covers**: Canonical 17 Bidi/invisible format characters, exhaustive C0/DEL/C1 and Unicode
//!   whitespace-first collapsing, bounded scalar-safe truncation and idempotence, every
//!   `SystemOpsError` formatting branch in `format_safe_polkit_err`, strict EN/ZH purity and
//!   distinctness across every helper/constant in `copy.rs`, and pure `Rc`/`Weak` refresh-slot
//!   dispatch in `widgets.rs`.
//! - **Environment invariant**: 100% pure Rust — zero GTK display init, zero `env::set_var`,
//!   zero disk/network I/O, and zero hardcoded host paths.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemOpsError;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::copy::*;
use super::sanitize::{MAX_TOAST_ERR_CHARS, format_safe_polkit_err, sanitize_toast_error_text};
use super::widgets::trigger_refresh_slot;

type CopyFn = fn(UiLocale) -> &'static str;
type DialogTuple = (&'static str, &'static str, &'static str);
type PolkitCopyPair = (&'static str, &'static str, &'static str, &'static str);
type SanitizeCase = (&'static str, usize, &'static str);
type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Representative ASCII and non-ASCII Unicode whitespace scalars collapsed before control checks.
const UNICODE_WHITESPACE: [char; 12] = [
    ' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}', '\u{00A0}', '\u{2003}', '\u{2028}',
    '\u{2029}', '\u{3000}',
];

const UDEV_PAIR: PolkitCopyPair = (UDEV_CANCEL_ZH, UDEV_CANCEL_EN, UDEV_FAIL_ZH, UDEV_FAIL_EN);
const BLUEZ_PAIR: PolkitCopyPair = (
    BLUEZ_CANCEL_ZH,
    BLUEZ_CANCEL_EN,
    BLUEZ_FAIL_ZH,
    BLUEZ_FAIL_EN,
);

const STATIC_COPY_HELPERS: [(&str, CopyFn); 16] = [
    ("card_title", card_title),
    ("card_subtitle", card_subtitle),
    ("probing_badge_copy", probing_badge_copy),
    ("refresh_button_label", refresh_button_label),
    ("devices_group_title", devices_group_title),
    ("upower_probing_badge", upower_probing_badge),
    ("devices_probing_caption", devices_probing_caption),
    ("readiness_group_title", readiness_group_title),
    ("bluez_row_title", bluez_row_title),
    ("bluez_checking_desc", bluez_checking_desc),
    ("udev_row_title", udev_row_title),
    ("udev_row_desc", udev_row_desc),
    ("udev_install_button_label", udev_install_button_label),
    ("read_only_tooltip", read_only_tooltip),
    ("unreported_group_title", unreported_group_title),
    ("udev_install_success_toast", udev_install_success_toast),
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < CANONICAL_17_BIDI.len() {
        if CANONICAL_17_BIDI[i - 1] as u32 >= CANONICAL_17_BIDI[i] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn assert_no_control_or_bidi(text: &str, ctx: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control or bidi character in {ctx}: {text:?}"
    );
}

fn assert_dialog_tuple_clean(loc: UiLocale, name: &str, tuple: DialogTuple) {
    let (heading, body, accept) = tuple;
    for (field, val) in [("heading", heading), ("body", body), ("accept", accept)] {
        assert!(!val.is_empty(), "{name}.{field} empty for {loc:?}");
        assert_eq!(val.trim(), val, "{name}.{field} untrimmed for {loc:?}");
        assert_no_control_or_bidi(val, name);
        assert_eq!(
            validate_single_language_copy(loc, val),
            Ok(()),
            "{name}.{field} failed purity for {loc:?}: {val:?}"
        );
    }
    assert_ne!(heading, body, "{name} heading equals body for {loc:?}");
    assert_ne!(heading, accept, "{name} heading equals accept for {loc:?}");
    assert_ne!(body, accept, "{name} body equals accept for {loc:?}");
}

#[test]
fn sanitize_constants_and_canonical_17_bidi_table_invariants() {
    const { assert!(MAX_TOAST_ERR_CHARS == 200) };
    const { assert!(MAX_TOAST_ERR_CHARS >= 32 && MAX_TOAST_ERR_CHARS <= 512) };
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(UNICODE_WHITESPACE.len() == 12) };
    const { assert!(STATIC_COPY_HELPERS.len() == 16) };

    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing Bidi {ch:?}");
        let wrapped = format!("left{ch}right");
        assert_eq!(sanitize_toast_error_text(&wrapped, 64), "leftright", "{ch:?}");
        assert_eq!(sanitize_toast_error_text(&ch.to_string(), 64), "", "{ch:?}");
    }

    // Adjacent/lookalike safe code points must never be falsely classified as Bidi/format.
    for safe in [
        'a', '0', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}',
        '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}',
        '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(
            !is_bidi_or_invisible_format(safe),
            "false positive Bidi classification for {safe:?}"
        );
    }
}

#[test]
fn sanitize_toast_error_text_handles_c0_del_c1_and_unicode_whitespace() {
    // Exhaustive check across all 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) scalars.
    let mut control_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        control_count += 1;
        let wrapped = format!("a{ch}b");
        let cleaned = sanitize_toast_error_text(&wrapped, 16);
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(cleaned, expected, "control {ch:?}");
        assert_no_control_or_bidi(&cleaned, "c0_del_c1");
    }
    assert_eq!(control_count, 65);

    // Every Unicode whitespace scalar separates tokens and collapses runs into a single ASCII ' '.
    for ws in UNICODE_WHITESPACE {
        assert!(ws.is_whitespace(), "expected whitespace for {ws:?}");
        assert_eq!(
            sanitize_toast_error_text(&format!("{ws}{ws}tok{ws}{ws}end{ws}"), 32),
            "tok end",
            "whitespace {ws:?}"
        );
        assert_eq!(sanitize_toast_error_text(&ws.to_string(), 32), "");
    }

    // Combined hostile string containing all 17 Bidi chars, C0/DEL/C1 controls, and mixed spaces.
    let mut raw = String::from("  \u{202E}pkexec\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}failed");
    raw.extend(CANONICAL_17_BIDI);
    raw.push_str("\x00\x07\x1b\x7f\u{009F}with\u{2066}code\u{2069}127  ");
    let cleaned = sanitize_toast_error_text(&raw, 64);
    assert_eq!(cleaned, "pkexec failedwithcode127");
    assert_no_control_or_bidi(&cleaned, "combined_hostile");
}

#[test]
fn sanitize_toast_error_text_truncation_bounds_and_idempotence() {
    let cases: [SanitizeCase; 18] = [
        ("", 16, ""),
        ("abc", 0, ""),
        ("abc", 1, "…"),
        ("a", 1, "a"),
        ("a ", 1, "a"),
        ("a\u{200B}", 1, "a"),
        ("a\u{200B}b", 1, "…"),
        ("🦀", 1, "🦀"),
        ("🦀a", 1, "…"),
        ("🦀é你", 3, "🦀é你"),
        ("🦀é你a", 3, "🦀é…"),
        ("alpha beta gamma", 7, "alpha…"),
        ("alpha beta", 6, "alpha…"),
        ("alpha \x07", 5, "alpha"),
        ("abcdefgh", 5, "abcd…"),
        ("abc", 3, "abc"),
        ("权限不足需要管理员授权", 6, "权限不足需…"),
        ("\r\n\t\u{0000}\u{202A}\u{2067}\u{FEFF}\u{061C}", 64, ""),
    ];

    for (raw, cap, expected) in cases {
        let once = sanitize_toast_error_text(raw, cap);
        assert_eq!(once, expected, "raw={raw:?} cap={cap}");
        assert!(once.chars().count() <= cap, "exceeded cap={cap}: {once:?}");
        assert!(!once.ends_with(" …"), "trailing space before ellipsis: {once:?}");
        assert_no_control_or_bidi(&once, "truncation_cases");
        let twice = sanitize_toast_error_text(&once, cap);
        assert_eq!(twice, once, "non-idempotent for raw={raw:?} cap={cap}");
    }

    // Exact MAX_TOAST_ERR_CHARS boundary: 200 scalars preserved, 201 truncated with '…'.
    let exact = "x".repeat(MAX_TOAST_ERR_CHARS);
    assert_eq!(sanitize_toast_error_text(&exact, MAX_TOAST_ERR_CHARS), exact);

    let overflow = format!("{}y", "x".repeat(MAX_TOAST_ERR_CHARS));
    let trunc = sanitize_toast_error_text(&overflow, MAX_TOAST_ERR_CHARS);
    assert_eq!(trunc.chars().count(), MAX_TOAST_ERR_CHARS);
    assert!(trunc.ends_with('…'));
    assert!(trunc.starts_with(&"x".repeat(MAX_TOAST_ERR_CHARS - 1)));
}

#[test]
fn format_safe_polkit_err_cancel_ignores_dirty_payload_for_all_locales() {
    let mut hostile = String::from("user dismissed\r\n\t\u{202E}中文leak\x00\x07\x1b");
    hostile.extend(CANONICAL_17_BIDI);
    hostile.push_str(&"z".repeat(400));
    let cancel = SystemOpsError::PermissionDenied(hostile);

    for (label, pair) in [("udev", UDEV_PAIR), ("bluez", BLUEZ_PAIR)] {
        let (c_zh, c_en, f_zh, f_en) = pair;
        for loc in UiLocale::ALL {
            let msg = format_safe_polkit_err(&cancel, c_zh, c_en, f_zh, f_en, loc);
            let expected = match loc {
                UiLocale::ZhCn => c_zh,
                UiLocale::EnUs => c_en,
            };
            assert_eq!(msg, expected, "{label} cancel mismatch for {loc:?}");
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
            assert_no_control_or_bidi(&msg, label);
        }
    }
}

#[test]
fn format_safe_polkit_err_sanitizes_all_non_cancel_variants_and_bounds_length() {
    let json_err = serde_json::from_str::<serde_json::Value>("{bad\u{202E}\n")
        .err()
        .unwrap_or_else(|| unreachable!("invalid JSON must fail"));
    let dirty_variants: [(&str, SystemOpsError); 4] = [
        (
            "command_failed",
            SystemOpsError::CommandFailed("exit\n1\u{202E}\u{0007}\u{2066}boom\u{2069}".into()),
        ),
        (
            "validation",
            SystemOpsError::Validation("bad\r\n\trule\u{200B}\x1b[31m!".into()),
        ),
        (
            "io",
            SystemOpsError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "denied\n\u{FEFF}\x07path",
            )),
        ),
        ("json", SystemOpsError::Json(json_err)),
    ];

    for (name, err) in dirty_variants {
        for loc in UiLocale::ALL {
            let (c_zh, c_en, f_zh, f_en) = BLUEZ_PAIR;
            let msg = format_safe_polkit_err(&err, c_zh, c_en, f_zh, f_en, loc);
            let (expected_prefix, sep) = match loc {
                UiLocale::ZhCn => (f_zh, "："),
                UiLocale::EnUs => (f_en, ": "),
            };
            let rest = msg
                .strip_prefix(&format!("{expected_prefix}{sep}"))
                .unwrap_or_else(|| panic!("{name} missing prefix+sep for {loc:?}: {msg:?}"));
            assert!(!rest.is_empty(), "{name} detail unexpectedly empty");
            assert_no_control_or_bidi(&msg, name);
            assert!(
                rest.chars().count() <= MAX_TOAST_ERR_CHARS,
                "{name} exceeded detail budget: {}",
                rest.chars().count()
            );
        }
    }

    // Specific canonical formatting checks for EN and ZH separators.
    let boom = SystemOpsError::CommandFailed("exit\n1\u{202E}\u{0007}boom".into());
    assert_eq!(
        format_safe_polkit_err(&boom, BLUEZ_PAIR.0, BLUEZ_PAIR.1, BLUEZ_PAIR.2, BLUEZ_PAIR.3, UiLocale::EnUs),
        "Failed updating BlueZ experimental setting: command failed: exit 1boom"
    );
    assert_eq!(
        format_safe_polkit_err(&boom, BLUEZ_PAIR.0, BLUEZ_PAIR.1, BLUEZ_PAIR.2, BLUEZ_PAIR.3, UiLocale::ZhCn),
        "更新蓝牙电量协议失败：command failed: exit 1boom"
    );

    // Oversized detail truncates strictly at MAX_TOAST_ERR_CHARS with trailing ellipsis.
    let huge = SystemOpsError::CommandFailed(format!("{}END", "a".repeat(MAX_TOAST_ERR_CHARS + 80)));
    let en_huge = format_safe_polkit_err(
        &huge,
        UDEV_PAIR.0,
        UDEV_PAIR.1,
        UDEV_PAIR.2,
        UDEV_PAIR.3,
        UiLocale::EnUs,
    );
    let detail = en_huge
        .strip_prefix(&format!("{}: ", UDEV_FAIL_EN))
        .unwrap_or_else(|| panic!("unexpected prefix: {en_huge:?}"));
    assert_eq!(detail.chars().count(), MAX_TOAST_ERR_CHARS);
    assert!(detail.ends_with('…'));
    assert!(!detail.contains("END"));

    // Empty detail string passed to Validation still yields clean, non-dangling sanitized text.
    let empty_val = SystemOpsError::Validation("\r\n\t\u{202E}\u{0007}".into());
    let zh_empty = format_safe_polkit_err(
        &empty_val,
        UDEV_PAIR.0,
        UDEV_PAIR.1,
        UDEV_PAIR.2,
        UDEV_PAIR.3,
        UiLocale::ZhCn,
    );
    assert_eq!(zh_empty, "安装外设权限规则失败：validation error:");
    assert_no_control_or_bidi(&zh_empty, "empty_validation");
}

#[test]
fn card_build_copy_helpers_pass_strict_en_zh_purity_and_distinctness() {
    for (name, func) in STATIC_COPY_HELPERS {
        let zh = func(UiLocale::ZhCn);
        let en = func(UiLocale::EnUs);
        assert_ne!(zh, en, "{name} ZH and EN strings must differ");

        for (loc, text) in [(UiLocale::ZhCn, zh), (UiLocale::EnUs, en)] {
            assert!(!text.is_empty(), "{name} empty for {loc:?}");
            assert_eq!(text.trim(), text, "{name} untrimmed for {loc:?}");
            assert_no_control_or_bidi(text, name);
            assert!(
                !text.contains("/home/"),
                "{name} leaked hardcoded home path: {text:?}"
            );
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "{name} failed purity for {loc:?}: {text:?}"
            );
        }
        // Determinism: repeated calls return identical text.
        assert_eq!(func(UiLocale::ZhCn), zh, "{name} non-deterministic ZH");
        assert_eq!(func(UiLocale::EnUs), en, "{name} non-deterministic EN");
    }

    // Dialog tuples: distinct EN vs ZH and distinct internal fields.
    for loc in UiLocale::ALL {
        assert_dialog_tuple_clean(loc, "udev_install_dialog_copy", udev_install_dialog_copy(loc));
        assert_dialog_tuple_clean(
            loc,
            "bluez_toggle_dialog_copy(true)",
            bluez_toggle_dialog_copy(true, loc),
        );
        assert_dialog_tuple_clean(
            loc,
            "bluez_toggle_dialog_copy(false)",
            bluez_toggle_dialog_copy(false, loc),
        );
        assert_ne!(
            bluez_toggle_dialog_copy(true, loc),
            bluez_toggle_dialog_copy(false, loc),
            "bluez dialog must differ between enable/disable for {loc:?}"
        );
        assert_ne!(
            bluez_toggle_success_toast(true, loc),
            bluez_toggle_success_toast(false, loc),
            "bluez success toast must differ between enable/disable for {loc:?}"
        );
        for desired in [true, false] {
            let toast = bluez_toggle_success_toast(desired, loc);
            assert_no_control_or_bidi(toast, "bluez_toggle_success_toast");
            assert_eq!(
                validate_single_language_copy(loc, toast),
                Ok(()),
                "bluez_toggle_success_toast({desired}) failed purity for {loc:?}: {toast:?}"
            );
        }
    }

    assert_ne!(
        udev_install_dialog_copy(UiLocale::ZhCn),
        udev_install_dialog_copy(UiLocale::EnUs)
    );
    assert_ne!(
        bluez_toggle_dialog_copy(true, UiLocale::ZhCn),
        bluez_toggle_dialog_copy(true, UiLocale::EnUs)
    );
    assert_ne!(
        bluez_toggle_dialog_copy(false, UiLocale::ZhCn),
        bluez_toggle_dialog_copy(false, UiLocale::EnUs)
    );

    // Static Polkit cancel/fail constants across both locales.
    for (name, zh, en) in [
        ("UDEV_CANCEL", UDEV_CANCEL_ZH, UDEV_CANCEL_EN),
        ("UDEV_FAIL", UDEV_FAIL_ZH, UDEV_FAIL_EN),
        ("BLUEZ_CANCEL", BLUEZ_CANCEL_ZH, BLUEZ_CANCEL_EN),
        ("BLUEZ_FAIL", BLUEZ_FAIL_ZH, BLUEZ_FAIL_EN),
    ] {
        assert_ne!(zh, en, "{name} ZH and EN must differ");
        assert_no_control_or_bidi(zh, name);
        assert_no_control_or_bidi(en, name);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, en), Ok(()));
    }
}

#[test]
fn trigger_refresh_slot_handles_dead_empty_live_replaced_and_cleared_slots() {
    // 1. Dead WeakRef after owner drop is a clean no-op.
    let dead_weak = {
        let slot: RefreshSlot = Rc::new(RefCell::new(None));
        Rc::downgrade(&slot)
    };
    trigger_refresh_slot(&dead_weak);

    // 2. Live slot containing None does not panic or invoke anything.
    let hits_a = Rc::new(Cell::new(0_u32));
    let hits_b = Rc::new(Cell::new(0_u32));
    let slot: RefreshSlot = Rc::new(RefCell::new(None));
    let weak = Rc::downgrade(&slot);
    trigger_refresh_slot(&weak);
    assert_eq!(hits_a.get(), 0);
    assert_eq!(hits_b.get(), 0);

    // 3. Populated slot invokes closure every time.
    {
        let c = Rc::clone(&hits_a);
        *slot.borrow_mut() = Some(Rc::new(move || c.set(c.get() + 1)));
    }
    trigger_refresh_slot(&weak);
    trigger_refresh_slot(&weak);
    assert_eq!(hits_a.get(), 2);

    // 4. Replacing closure routes subsequent calls exclusively to the new closure.
    {
        let c = Rc::clone(&hits_b);
        *slot.borrow_mut() = Some(Rc::new(move || c.set(c.get() + 10)));
    }
    trigger_refresh_slot(&weak);
    assert_eq!(hits_a.get(), 2);
    assert_eq!(hits_b.get(), 10);

    // 5. Clearing slot (mirroring card destroy) stops further invocations cleanly.
    *slot.borrow_mut() = None;
    trigger_refresh_slot(&weak);
    assert_eq!(hits_a.get(), 2);
    assert_eq!(hits_b.get(), 10);
}
