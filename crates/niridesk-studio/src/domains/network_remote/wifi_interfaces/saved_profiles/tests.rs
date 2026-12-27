//! Focused unit tests for `network_remote::wifi_interfaces::saved_profiles`.
//!
//! - **Owns**: Deterministic pure-Rust verification of `format.rs` constants, canonical 17
//!   Bidi/invisible-char stripping, C0/C1/Unicode whitespace handling, scalar-bounded ellipsis
//!   truncation, idempotence, fallback tagging (`is_real_name`), single-language copy purity via
//!   `validate_single_language_copy`, and all toast/heading/error formatter branches.
//! - **Does NOT own**: Live NetworkManager D-Bus integration, GTK widget layout (`row.rs`,
//!   `mod.rs`), or async action callbacks (`actions.rs`).
//! - **Safety & fault-isolation boundaries**: Pure offline tests with zero GTK display, zero
//!   `env::set_var`, zero filesystem side effects, and zero hardcoded host paths.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::format::{
    PROFILE_DEVICE_MAX_CHARS, PROFILE_ERROR_MAX_CHARS, PROFILE_NAME_MAX_CHARS,
    PROFILE_UUID_MAX_CHARS, ProfileActionErrorKind, format_autoconnect_toast,
    format_delete_heading, format_delete_toast, format_disconnect_heading,
    format_profile_device_display, format_profile_error, format_profile_name_display,
    format_profile_uuid_tooltip, format_toggle_toast, sanitize_profile_display_text,
};

type BoolToastFn = fn(&str, bool, UiLocale) -> String;
type SimpleFormatFn = fn(&str, UiLocale) -> String;
type ErrorCase = (ProfileActionErrorKind, UiLocale, &'static str, &'static str);

const ALL_LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];
const ALL_ERROR_KINDS: [ProfileActionErrorKind; 3] = [
    ProfileActionErrorKind::Autoconnect,
    ProfileActionErrorKind::Toggle,
    ProfileActionErrorKind::Delete,
];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars, sorted ascending.
const ALL_17_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control non-ASCII Unicode whitespace scalars (`is_whitespace() && !is_control() && !is_ascii()`),
/// sorted ascending. Paired with ASCII `' '` (`\u{0020}`), covers all 19 non-control Unicode WS chars.
const UNICODE_NON_ASCII_NON_CONTROL_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn c0_del_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

fn is_ws_control(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}')
}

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

fn assert_pure_single_language(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(to_design_locale(loc), text),
        Ok(()),
        "single-language purity check failed for ({loc:?}): {text:?}"
    );
}

#[test]
fn format_constants_and_canonical_tables_hold_invariants() {
    const { assert!(PROFILE_NAME_MAX_CHARS == 64) };
    const { assert!(PROFILE_UUID_MAX_CHARS == 64) };
    const { assert!(PROFILE_DEVICE_MAX_CHARS == 48) };
    const { assert!(PROFILE_ERROR_MAX_CHARS == 240) };
    const { assert!(PROFILE_DEVICE_MAX_CHARS < PROFILE_NAME_MAX_CHARS) };
    const { assert!(PROFILE_NAME_MAX_CHARS == PROFILE_UUID_MAX_CHARS) };
    const { assert!(PROFILE_NAME_MAX_CHARS < PROFILE_ERROR_MAX_CHARS) };
    const { assert!(ALL_LOCALES.len() == 2) };
    const { assert!(ALL_ERROR_KINDS.len() == 3) };
    const { assert!(ALL_17_INVISIBLE_CHARS.len() == 17) };
    const { assert!(chars_strictly_sorted(&ALL_17_INVISIBLE_CHARS)) };
    const { assert!(UNICODE_NON_ASCII_NON_CONTROL_WS.len() == 18) };
    const { assert!(chars_strictly_sorted(&UNICODE_NON_ASCII_NON_CONTROL_WS)) };
    for ws in UNICODE_NON_ASCII_NON_CONTROL_WS {
        assert!(ws.is_whitespace() && !ws.is_control() && !ws.is_ascii());
        assert!(!ALL_17_INVISIBLE_CHARS.contains(&ws));
    }
}

#[test]
fn sanitize_profile_display_text_strips_all_17_bidi_and_c0_c1_whitespace_first() {
    let noise = invisible_string();
    let dirty = format!("  Office\r\n\t{noise}\u{0007}VPN\u{00A0}\u{3000}5G  ");
    let clean = sanitize_profile_display_text(&dirty, PROFILE_NAME_MAX_CHARS);
    assert_eq!(clean, "Office VPN 5G");

    for ch in ALL_17_INVISIBLE_CHARS {
        assert!(!clean.contains(ch), "bidi char {ch:?} leaked");
        assert_eq!(sanitize_profile_display_text(&format!("x{ch}y"), 16), "xy");
        assert_eq!(sanitize_profile_display_text(&ch.to_string(), 16), "");
    }

    let mut control_count = 0_usize;
    for ch in c0_del_c1_controls() {
        control_count += 1;
        let expected = if is_ws_control(ch) { "a b" } else { "ab" };
        assert_eq!(
            sanitize_profile_display_text(&format!("a{ch}b"), 16),
            expected,
            "control {ch:?} handled incorrectly"
        );
    }
    assert_eq!(control_count, 65);

    for ws in UNICODE_NON_ASCII_NON_CONTROL_WS
        .iter()
        .copied()
        .chain(std::iter::once('\u{0020}'))
    {
        assert_eq!(
            sanitize_profile_display_text(&format!("{ws}home{ws}{ws}wifi{ws}"), 32),
            "home wifi",
            "unicode whitespace {ws:?} failed to collapse"
        );
    }
}

#[test]
fn sanitize_profile_display_text_truncation_boundaries_and_idempotence() {
    assert_eq!(sanitize_profile_display_text("", 32), "");
    assert_eq!(sanitize_profile_display_text("abc", 0), "");
    assert_eq!(sanitize_profile_display_text(" \u{202E}\n\t\u{FEFF}\u{3000} ", 32), "");
    assert_eq!(sanitize_profile_display_text("a", 1), "a");
    assert_eq!(sanitize_profile_display_text("a\u{200B} ", 1), "a");
    assert_eq!(sanitize_profile_display_text("ab", 1), "…");
    assert_eq!(sanitize_profile_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_profile_display_text("🦀a", 1), "…");
    assert_eq!(sanitize_profile_display_text("hello   world", 7), "hello…");
    assert_eq!(sanitize_profile_display_text("hello   world", 6), "hello…");
    assert_eq!(sanitize_profile_display_text("hello   world", 8), "hello w…");
    assert_eq!(sanitize_profile_display_text("hello   world", 11), "hello world");
    assert_eq!(sanitize_profile_display_text("hello   world", 10), "hello wor…");
    assert_eq!(sanitize_profile_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_profile_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_profile_display_text("🦀é你a", 3), "🦀é…");

    let over = "x".repeat(90);
    let samples = [
        "  Office\u{202E}\r\nVPN  ",
        "你好 世界\u{200B}网络",
        "🦀-mesh\u{2066}\t\u{0085}node",
        " \u{FEFF}\x07\x1b ",
        over.as_str(),
    ];
    for max_chars in [0, 1, 2, 7, PROFILE_DEVICE_MAX_CHARS, PROFILE_NAME_MAX_CHARS] {
        for sample in samples {
            let once = sanitize_profile_display_text(sample, max_chars);
            let twice = sanitize_profile_display_text(&once, max_chars);
            assert_eq!(once, twice, "not idempotent for max={max_chars}, sample={sample:?}");
            assert!(once.chars().count() <= max_chars);
            assert!(!once.ends_with(" …"));
        }
    }
}

#[test]
fn format_profile_name_display_tags_real_names_and_handles_all_fallbacks() {
    let raw_name = "  Lab\u{202E}\tEth\u{0085}01  ";
    let (display_name, is_real) = format_profile_name_display(raw_name, UiLocale::EnUs);
    assert_eq!(display_name, "Lab Eth 01");
    assert!(is_real);
    // Callers must retain the untouched raw string for NetworkManager D-Bus APIs.
    assert_eq!(raw_name, "  Lab\u{202E}\tEth\u{0085}01  ");

    // Exact boundary: 64 scalars stay intact, 65 truncate with ellipsis, 64 + trailing noise stays intact.
    let exact = "n".repeat(PROFILE_NAME_MAX_CHARS);
    let (exact_disp, exact_real) = format_profile_name_display(&exact, UiLocale::EnUs);
    assert!(exact_real);
    assert_eq!(exact_disp, exact);

    let exact_noisy = format!("{exact}  \u{200B}\r\n\x07");
    let (exact_noisy_disp, exact_noisy_real) =
        format_profile_name_display(&exact_noisy, UiLocale::ZhCn);
    assert!(exact_noisy_real);
    assert_eq!(exact_noisy_disp, exact);

    let over_cjk = "家".repeat(PROFILE_NAME_MAX_CHARS + 1);
    let (over_disp, over_real) = format_profile_name_display(&over_cjk, UiLocale::ZhCn);
    assert!(over_real);
    assert_eq!(over_disp.chars().count(), PROFILE_NAME_MAX_CHARS);
    assert!(over_disp.ends_with('…'));

    let empty_inputs = [
        String::new(),
        "   \t\r\n\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000} ".to_string(),
        invisible_string(),
        "\x00\x07\x1b\x7f\u{009F}".to_string(),
    ];
    for raw in &empty_inputs {
        for loc in ALL_LOCALES {
            let (fallback, is_real_fb) = format_profile_name_display(raw, loc);
            assert!(!is_real_fb, "noise input {raw:?} must not be marked real");
            let expected = if loc.is_zh() { "未命名配置" } else { "Unnamed Profile" };
            assert_eq!(fallback, expected);
            assert_pure_single_language(loc, &fallback);
        }
    }

    // Full canonical sweep: standalone invisible/control/non-ASCII WS falls back to localized placeholder.
    for ch in ALL_17_INVISIBLE_CHARS
        .iter()
        .copied()
        .chain(c0_del_c1_controls())
        .chain(UNICODE_NON_ASCII_NON_CONTROL_WS.iter().copied())
    {
        let single = ch.to_string();
        for loc in ALL_LOCALES {
            let (fallback, is_real_fb) = format_profile_name_display(&single, loc);
            assert!(!is_real_fb, "standalone {ch:?} must trigger fallback");
            assert_pure_single_language(loc, &fallback);
        }
    }

    // Exact 63/64/65 scalar boundary with multi-byte emoji.
    let emoji_63 = "📶".repeat(PROFILE_NAME_MAX_CHARS - 1);
    let emoji_64 = "📶".repeat(PROFILE_NAME_MAX_CHARS);
    let emoji_65 = "📶".repeat(PROFILE_NAME_MAX_CHARS + 1);
    assert_eq!(format_profile_name_display(&emoji_63, UiLocale::EnUs), (emoji_63, true));
    assert_eq!(format_profile_name_display(&emoji_64, UiLocale::EnUs), (emoji_64, true));
    let (e65_disp, e65_real) = format_profile_name_display(&emoji_65, UiLocale::EnUs);
    assert!(e65_real);
    assert_eq!(e65_disp.chars().count(), PROFILE_NAME_MAX_CHARS);
    assert!(e65_disp.ends_with('…'));
}

#[test]
fn format_profile_device_and_uuid_enforce_bounds_and_strip_hostiles() {
    let raw_uuid = "12345678-1234-1234-1234-1234567890ab";
    assert_eq!(format_profile_uuid_tooltip(raw_uuid), raw_uuid);
    assert_eq!(format_profile_uuid_tooltip(""), "");
    assert_eq!(format_profile_uuid_tooltip(&invisible_string()), "");

    let dirty_uuid = format!("  {raw_uuid}\u{202E}\n{}", "f".repeat(40));
    let safe_uuid = format_profile_uuid_tooltip(&dirty_uuid);
    assert!(!safe_uuid.contains('\u{202E}'));
    assert!(!safe_uuid.contains('\n'));
    assert_eq!(safe_uuid.chars().count(), PROFILE_UUID_MAX_CHARS);
    assert!(safe_uuid.ends_with('…'));

    let exact_uuid = "u".repeat(PROFILE_UUID_MAX_CHARS);
    assert_eq!(format_profile_uuid_tooltip(&exact_uuid), exact_uuid);
    assert_eq!(
        format_profile_uuid_tooltip(&format!("{}x", "u".repeat(PROFILE_UUID_MAX_CHARS))).chars().count(),
        PROFILE_UUID_MAX_CHARS
    );

    let dirty_dev = format!("  wlan0\u{2066}\t\u{0085}{}", "9".repeat(60));
    let safe_dev = format_profile_device_display(&dirty_dev);
    assert!(safe_dev.starts_with("wlan0 "));
    assert!(!safe_dev.contains('\u{2066}'));
    assert!(!safe_dev.contains('\u{0085}'));
    assert_eq!(safe_dev.chars().count(), PROFILE_DEVICE_MAX_CHARS);
    assert!(safe_dev.ends_with('…'));

    let exact_dev = "d".repeat(PROFILE_DEVICE_MAX_CHARS);
    assert_eq!(format_profile_device_display(&exact_dev), exact_dev);
    assert_eq!(format_profile_device_display(&format!(" {exact_dev}\u{200B} ")), exact_dev);
    assert_eq!(format_profile_device_display(&format!(" {invisible} ", invisible = invisible_string())), "");

    // Full canonical sweep across device & UUID formatters (17 Bidi + 65 controls + 18 non-ASCII WS).
    for ch in ALL_17_INVISIBLE_CHARS
        .iter()
        .copied()
        .chain(c0_del_c1_controls())
        .chain(UNICODE_NON_ASCII_NON_CONTROL_WS.iter().copied())
    {
        let single = ch.to_string();
        assert_eq!(format_profile_device_display(&single), "");
        assert_eq!(format_profile_uuid_tooltip(&single), "");
        let wrapped = format!("eth0{ch}1");
        let expected = if is_ws_control(ch) || ch.is_whitespace() { "eth0 1" } else { "eth01" };
        assert_eq!(format_profile_device_display(&wrapped), expected);
        assert_eq!(format_profile_uuid_tooltip(&wrapped), expected);
    }

    // Exact 47/48/49 boundary on device display and 63/64/65 on UUID tooltip.
    let dev_47 = "e".repeat(PROFILE_DEVICE_MAX_CHARS - 1);
    let dev_49 = "e".repeat(PROFILE_DEVICE_MAX_CHARS + 1);
    assert_eq!(format_profile_device_display(&dev_47), dev_47);
    let dev_49_out = format_profile_device_display(&dev_49);
    assert_eq!(dev_49_out.chars().count(), PROFILE_DEVICE_MAX_CHARS);
    assert!(dev_49_out.ends_with('…'));

    let uuid_63 = "u".repeat(PROFILE_UUID_MAX_CHARS - 1);
    assert_eq!(format_profile_uuid_tooltip(&uuid_63), uuid_63);
}

#[test]
fn toasts_and_headings_cover_all_states_and_preserve_single_language_purity() {
    let bool_formatters: [BoolToastFn; 2] = [format_autoconnect_toast, format_toggle_toast];
    let simple_formatters: [SimpleFormatFn; 3] = [
        format_delete_toast,
        format_disconnect_heading,
        format_delete_heading,
    ];

    for loc in ALL_LOCALES {
        let name = if loc.is_zh() { "家用网络" } else { "Home Wi-Fi" };
        let open_q = if loc.is_zh() { '“' } else { '"' };
        let close_q = if loc.is_zh() { '”' } else { '"' };
        let quoted = format!("{open_q}{name}{close_q}");

        for formatter in bool_formatters {
            let on = formatter(name, true, loc);
            let off = formatter(name, false, loc);
            assert_ne!(on, off);
            assert!(on.contains(&quoted), "missing quoted name in {on:?}");
            assert!(off.contains(&quoted), "missing quoted name in {off:?}");
            assert!(!on.contains('\n') && !off.contains('\n'));
            assert_pure_single_language(loc, &on);
            assert_pure_single_language(loc, &off);
        }

        let mut seen = Vec::new();
        for formatter in simple_formatters {
            let out = formatter(name, loc);
            assert!(out.contains(&quoted), "missing quoted name in {out:?}");
            assert!(!out.contains('\n'));
            assert_pure_single_language(loc, &out);
            assert!(!seen.contains(&out), "duplicate formatter output: {out:?}");
            seen.push(out);
        }

        // Compose with `format_profile_name_display` fallback for hostile invisible-only names.
        let (fallback, is_real) = format_profile_name_display(&invisible_string(), loc);
        assert!(!is_real);
        for formatter in bool_formatters {
            assert_pure_single_language(loc, &formatter(&fallback, true, loc));
            assert_pure_single_language(loc, &formatter(&fallback, false, loc));
        }
        for formatter in simple_formatters {
            assert_pure_single_language(loc, &formatter(&fallback, loc));
        }
    }

    // Exact copy matrix assertions for every toast and heading.
    assert_eq!(format_autoconnect_toast("家用网络", true, UiLocale::ZhCn), "已为“家用网络”开启自动连接。");
    assert_eq!(format_autoconnect_toast("家用网络", false, UiLocale::ZhCn), "已关闭“家用网络”的自动连接。");
    assert_eq!(format_autoconnect_toast("Home", true, UiLocale::EnUs), "Enabled autoconnect for \"Home\".");
    assert_eq!(format_autoconnect_toast("Home", false, UiLocale::EnUs), "Disabled autoconnect for \"Home\".");
    assert_eq!(format_toggle_toast("家用网络", true, UiLocale::ZhCn), "已连接网络配置“家用网络”。");
    assert_eq!(format_toggle_toast("家用网络", false, UiLocale::ZhCn), "已断开网络配置“家用网络”。");
    assert_eq!(format_toggle_toast("Home", true, UiLocale::EnUs), "Connected \"Home\".");
    assert_eq!(format_toggle_toast("Home", false, UiLocale::EnUs), "Disconnected \"Home\".");
    assert_eq!(format_delete_toast("家用网络", UiLocale::ZhCn), "已删除网络配置“家用网络”。");
    assert_eq!(format_delete_toast("Home", UiLocale::EnUs), "Deleted profile \"Home\".");
    assert_eq!(format_disconnect_heading("家用网络", UiLocale::ZhCn), "断开网络配置“家用网络”？");
    assert_eq!(format_disconnect_heading("Home", UiLocale::EnUs), "Disconnect Profile \"Home\"?");
    assert_eq!(format_delete_heading("家用网络", UiLocale::ZhCn), "删除网络配置“家用网络”？");
    assert_eq!(format_delete_heading("Home", UiLocale::EnUs), "Delete Saved Profile \"Home\"?");

    // Empty display name stays non-panicking and valid.
    assert_eq!(format_delete_toast("", UiLocale::EnUs), "Deleted profile \"\".");
    assert_eq!(format_delete_heading("", UiLocale::ZhCn), "删除网络配置“”？");

    // NOTE: prod contract caveat: `format_*_toast` / `format_*_heading` interpolate `display_name`
    // verbatim without re-sanitizing internally; safety depends on callers running
    // `format_profile_name_display` / `actions.rs::sanitize_display_name` first.
    let raw_bidi = "a\u{202E}b";
    assert!(format_delete_toast(raw_bidi, UiLocale::EnUs).contains('\u{202E}'));
}

#[test]
fn format_profile_error_covers_all_kinds_bounds_sanitization_and_empty_behavior() {
    let cases: [ErrorCase; 6] = [
        (ProfileActionErrorKind::Autoconnect, UiLocale::ZhCn, "权限不足", "修改自动连接失败：权限不足"),
        (ProfileActionErrorKind::Toggle, UiLocale::ZhCn, "连接超时", "切换连接状态失败：连接超时"),
        (ProfileActionErrorKind::Delete, UiLocale::ZhCn, "配置正忙", "删除网络配置失败：配置正忙"),
        (ProfileActionErrorKind::Autoconnect, UiLocale::EnUs, "denied", "Failed updating autoconnect: denied"),
        (ProfileActionErrorKind::Toggle, UiLocale::EnUs, "timeout", "Failed toggling connection: timeout"),
        (ProfileActionErrorKind::Delete, UiLocale::EnUs, "busy", "Failed deleting profile: busy"),
    ];
    for (kind, loc, err, expected) in cases {
        let actual = format_profile_error(err, kind, loc);
        assert_eq!(actual, expected);
        assert_pure_single_language(loc, &actual);
    }

    // Trait sanity check: Debug/Clone/Copy/PartialEq/Eq on ProfileActionErrorKind.
    for (i, a) in ALL_ERROR_KINDS.iter().copied().enumerate() {
        let copied = a;
        let cloned = a;
        assert_eq!(copied, cloned);
        assert!(!format!("{a:?}").is_empty());
        for (j, b) in ALL_ERROR_KINDS.iter().copied().enumerate() {
            assert_eq!(a == b, i == j);
        }
    }

    // Hostile Bidi/control/newline/whitespace input is sanitized for every kind & locale.
    let noise = invisible_string();
    for kind in ALL_ERROR_KINDS {
        for loc in ALL_LOCALES {
            let reason = if loc.is_zh() { "原因" } else { "reason" };
            let hostile = format!("  {noise}\r\n\t\x00\x1b\u{0085}{reason}\x07  ");
            let out = format_profile_error(&hostile, kind, loc);
            for ch in ALL_17_INVISIBLE_CHARS {
                assert!(!out.contains(ch));
            }
            assert!(!out.contains('\n') && !out.contains('\r') && !out.contains('\x1b'));
            assert!(out.ends_with(reason));
            assert_pure_single_language(loc, &out);
        }
    }

    // Exact 240-scalar error stays intact; 241+ truncates with ellipsis.
    let exact = "e".repeat(PROFILE_ERROR_MAX_CHARS);
    let exact_en = format_profile_error(&exact, ProfileActionErrorKind::Toggle, UiLocale::EnUs);
    assert!(exact_en.ends_with(&exact));
    assert!(!exact_en.contains('…'));

    let over_cjk = "错".repeat(PROFILE_ERROR_MAX_CHARS + 30);
    let over_zh = format_profile_error(&over_cjk, ProfileActionErrorKind::Delete, UiLocale::ZhCn);
    let body = over_zh
        .strip_prefix("删除网络配置失败：")
        .expect("zh delete error prefix");
    assert_eq!(body.chars().count(), PROFILE_ERROR_MAX_CHARS);
    assert!(body.ends_with('…'));
    assert_pure_single_language(UiLocale::ZhCn, &over_zh);

    // Full canonical sweep across all error kinds and locales: standalone noise omits separator.
    for ch in ALL_17_INVISIBLE_CHARS
        .iter()
        .copied()
        .chain(c0_del_c1_controls())
        .chain(UNICODE_NON_ASCII_NON_CONTROL_WS.iter().copied())
    {
        let single = ch.to_string();
        for kind in ALL_ERROR_KINDS {
            for loc in ALL_LOCALES {
                let out = format_profile_error(&single, kind, loc);
                assert!(!out.contains('：') && !out.contains(':'), "unexpected separator for {ch:?}: {out:?}");
                assert_pure_single_language(loc, &out);
            }
        }
    }

    // Exact 239/240/241 boundary with emoji scalar (4-byte UTF-8) + purity for empty error strings.
    let err_239 = "⚠".repeat(PROFILE_ERROR_MAX_CHARS - 1);
    let err_241 = "⚠".repeat(PROFILE_ERROR_MAX_CHARS + 1);
    let out_239 = format_profile_error(&err_239, ProfileActionErrorKind::Autoconnect, UiLocale::EnUs);
    assert!(out_239.ends_with(&err_239) && !out_239.contains('…'));
    let out_241 = format_profile_error(&err_241, ProfileActionErrorKind::Autoconnect, UiLocale::EnUs);
    let body_241 = out_241
        .strip_prefix("Failed updating autoconnect: ")
        .expect("en autoconnect error prefix");
    assert_eq!(body_241.chars().count(), PROFILE_ERROR_MAX_CHARS);
    assert!(body_241.ends_with('…'));

    // Empty/invisible-only sanitized error details omit the trailing `：` / `: ` separator
    // (matching `snapshots_card/helpers.rs::format_reload_warning_suffix`).
    let invisible_only = format!(" {} \r\n\x07 ", invisible_string());
    assert_eq!(
        format_profile_error(&invisible_only, ProfileActionErrorKind::Autoconnect, UiLocale::ZhCn),
        "修改自动连接失败"
    );
    assert_eq!(
        format_profile_error(&invisible_only, ProfileActionErrorKind::Autoconnect, UiLocale::EnUs),
        "Failed updating autoconnect"
    );
    assert_eq!(
        format_profile_error("", ProfileActionErrorKind::Toggle, UiLocale::ZhCn),
        "切换连接状态失败"
    );
    assert_eq!(
        format_profile_error("", ProfileActionErrorKind::Toggle, UiLocale::EnUs),
        "Failed toggling connection"
    );
    assert_eq!(
        format_profile_error("", ProfileActionErrorKind::Delete, UiLocale::ZhCn),
        "删除网络配置失败"
    );
    assert_eq!(
        format_profile_error("", ProfileActionErrorKind::Delete, UiLocale::EnUs),
        "Failed deleting profile"
    );
    for kind in ALL_ERROR_KINDS {
        for loc in ALL_LOCALES {
            assert_pure_single_language(loc, &format_profile_error("", kind, loc));
        }
    }
}
