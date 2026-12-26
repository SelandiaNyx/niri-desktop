//! Unit tests for `org.freedesktop.Notifications` urgency normalization, markup/Bidi
//! sanitization, input/timeout bounds, and overflow-safe `image-data` validation.
//!
//! - **Owns**: Original verbatim regression tests plus targeted hardening tests.
//! - **Does NOT own**: Live session-bus integration tests (covered by `niridesk-ctl monkey`).
//! - **Safety**: Pure in-memory tests; never connects to host D-Bus or writes outside memory.

use std::collections::HashMap;

use zbus::wire::{Array, Structure};
use zbus::{OwnedVariant, Signature, Str, Variant};

use super::hints::{
    ImageDataMeta, check_hints_limits, has_image_data_hint, validate_image_data_hint,
};
use super::limits::{
    MAX_ACTION_FALLBACK_LABEL_CHARS, MAX_ACTION_KEY_CHARS, MAX_ACTION_LABEL_CHARS,
    MAX_ACTION_PAIRS, MAX_CATEGORY_CHARS, MAX_DESKTOP_ENTRY_CHARS, MAX_EXPIRE_TIMEOUT_MS,
    MAX_HINTS_ENTRIES, MAX_HINT_KEY_BYTES, MAX_IMAGE_DATA_BYTES, MAX_IMAGE_DIMENSION,
    MAX_RAW_ACTION_ELEMENTS, MAX_RAW_BODY_BYTES, MAX_RAW_HINT_STR_BYTES, MAX_SYNC_TAG_CHARS,
    MIN_EXPIRE_TIMEOUT_MS, clamp_expire_timeout_ms, truncate_str_to_bytes,
};
use super::sanitize::{
    sanitize_notification_single_line, sanitize_raw_wire_id, sanitize_single_line_text,
    validate_wire_key_exact,
};
use super::*;

#[test]
fn normalizes_urgency_hints_strictly_per_contract() {
    let empty = HashMap::new();
    assert_eq!(normalize_urgency_hint(&empty), 0, "missing -> Low 0");

    let make_map = |v: Variant<'static>| -> HashMap<String, OwnedVariant> {
        let mut m = HashMap::new();
        m.insert("urgency".to_string(), OwnedVariant::try_from(v).unwrap());
        m
    };

    assert_eq!(normalize_urgency_hint(&make_map(Variant::U8(0))), 0);
    assert_eq!(normalize_urgency_hint(&make_map(Variant::U8(1))), 1);
    assert_eq!(normalize_urgency_hint(&make_map(Variant::U8(2))), 2);
    assert_eq!(
        normalize_urgency_hint(&make_map(Variant::U8(3))),
        1,
        "byte 3 -> Normal 1"
    );
    assert_eq!(
        normalize_urgency_hint(&make_map(Variant::U8(255))),
        1,
        "byte 255 -> Normal 1"
    );

    // Wrong Variant types MUST normalize to Low 0 without panicking
    assert_eq!(normalize_urgency_hint(&make_map(Variant::Bool(true))), 0);
    assert_eq!(normalize_urgency_hint(&make_map(Variant::I32(2))), 0);
    assert_eq!(
        normalize_urgency_hint(&make_map(Variant::Str(Str::from_static("critical")))),
        0
    );
}

#[test]
fn sanitizes_broken_pango_markup_bidi_nul_and_10kb_cjk_emoji_cleanly() {
    assert_eq!(sanitize_notification_text("", 256), "");
    assert_eq!(
        sanitize_notification_text("<b>Hello &amp; World</b>", 256),
        "Hello & World"
    );
    assert_eq!(
        sanitize_notification_text("Line 1<br/>Line 2", 256),
        "Line 1\nLine 2"
    );

    // Unclosed broken Pango/XML tags from Monkey Stage 3
    let toxic =
        "<b>unclosed<&<span foreground='bad'>空间猫娘通知洪泛测试🧪👨‍👩‍👧‍👦\u{202e}<script>x</script></i>";
    let clean = sanitize_notification_text(toxic, 256);
    assert!(clean.contains("空间猫娘通知洪泛测试"));
    assert!(!clean.contains('\u{202e}'), "bidi override must be stripped");
    assert!(!clean.contains("<b>"));
    assert!(!clean.contains("<script>"));

    let unterminated = "<markup attr=\"unterminated>broken &amp; &unknown; entity</bad>";
    let clean2 = sanitize_notification_text(unterminated, 256);
    assert!(clean2.contains("broken & &unknown; entity"));

    // Odd action array safety
    let actions = parse_dbus_actions(&[
        "default".to_string(),
        "打开 &amp; <b>查看</b>".to_string(),
        "orphan_trailing_key".to_string(),
    ]);
    assert_eq!(
        actions,
        vec![("default".to_string(), "打开 & 查看".to_string())]
    );
}

#[test]
fn sanitizes_whitespace_first_bidi_ellipsis_and_bounds_actions_and_timeout() {
    // `\r`, `\n`, `\t`, and non-control whitespace collapse to spaces BEFORE `is_control()`
    // and Bidi format chars (including U+061C and isolates) are stripped.
    assert_eq!(
        sanitize_single_line_text("  alpha\r\nbeta\t\u{00a0}gamma\u{061c}\u{2066}\u{202e}!  ", 64),
        "alpha beta gamma!"
    );
    assert_eq!(
        sanitize_notification_single_line("<b>Hi</b>\r\nthere\t\u{202e}world", 256, 64),
        "Hi there world"
    );
    // Multi-line body still separates `\r` tokens instead of smashing them together.
    assert_eq!(
        sanitize_notification_text("foo\rbar\tbaz\u{00a0}qux\r\nnext", 64),
        "foo bar baz qux\nnext"
    );
    // Truncation trims trailing space immediately before '…'.
    assert_eq!(sanitize_single_line_text("hello world foo", 7), "hello…");
    assert_eq!(sanitize_notification_text("hello world foo", 7), "hello…");
    // Trailing whitespace alone must not trigger spurious ellipsis.
    assert_eq!(sanitize_notification_text("hello   ", 5), "hello");

    // Raw action slice cap: Bidi/control-tainted keys are rejected verbatim (never rewritten),
    // while clean wire keys preserve exact spelling (incl. internal spaces and raw chars).
    let mut flood_actions = Vec::new();
    flood_actions.push("k\u{202e}bad".to_string());
    flood_actions.push("Rejected".to_string());
    for i in 0..(MAX_RAW_ACTION_ELEMENTS + 10) {
        flood_actions.push(format!("k {i}&raw"));
        flood_actions.push(format!("L\t{i}\u{061c}"));
    }
    let parsed = parse_dbus_actions(&flood_actions);
    assert_eq!(parsed.len(), 6);
    assert_eq!(parsed[0], ("k 0&raw".to_string(), "L 0".to_string()));

    // Timeout clamping preserves -1/0 semantics and clamps positive outliers.
    assert_eq!(clamp_expire_timeout_ms(i32::MIN), -1);
    assert_eq!(clamp_expire_timeout_ms(-500), -1);
    assert_eq!(clamp_expire_timeout_ms(0), 0);
    assert_eq!(clamp_expire_timeout_ms(10), 1_500);
    assert_eq!(clamp_expire_timeout_ms(5_000), 5_000);
    assert_eq!(clamp_expire_timeout_ms(i32::MAX), 15_000);
}

fn make_image_hint(
    width: i32,
    height: i32,
    rowstride: i32,
    has_alpha: bool,
    bps: i32,
    channels: i32,
    bytes: &[u8],
) -> HashMap<String, OwnedVariant> {
    let mut arr = Array::new(&Signature::U8);
    for &b in bytes {
        arr.append(Variant::U8(b)).unwrap();
    }
    let st = Structure::builder()
        .add_field(width)
        .add_field(height)
        .add_field(rowstride)
        .add_field(has_alpha)
        .add_field(bps)
        .add_field(channels)
        .append_field(Variant::Array(arr))
        .build()
        .unwrap();
    let mut m = HashMap::new();
    m.insert(
        "image-data".to_string(),
        OwnedVariant::try_from(Variant::Structure(st)).unwrap(),
    );
    m
}

#[test]
fn validates_image_data_dimensions_with_checked_math_and_checks_hint_limits() {
    // Valid 2x2 RGBA image (rowstride = 8, data = 16 bytes)
    let valid = make_image_hint(2, 2, 8, true, 8, 4, &[0_u8; 16]);
    assert_eq!(
        validate_image_data_hint(&valid),
        Some(ImageDataMeta {
            width: 2,
            height: 2,
            rowstride: 8,
            has_alpha: true,
            bits_per_sample: 8,
            channels: 4,
            data_len: 16,
        })
    );
    assert!(check_hints_limits(&valid).is_ok());

    // Overflowing dimensions, oversized dimensions, negative values, bad stride/bps/channels, short buffer.
    let dim_overflow = make_image_hint(i32::MAX, i32::MAX, i32::MAX, true, 8, 4, &[0_u8; 4]);
    let over_max_dim = make_image_hint(
        (MAX_IMAGE_DIMENSION + 1) as i32,
        1,
        ((MAX_IMAGE_DIMENSION + 1) * 4) as i32,
        true,
        8,
        4,
        &[0_u8; 4],
    );
    let negative_dim = make_image_hint(-2, 2, 8, true, 8, 4, &[0_u8; 16]);
    let bad_bps = make_image_hint(2, 2, 8, true, 16, 4, &[0_u8; 16]);
    let bad_channels = make_image_hint(2, 2, 8, false, 8, 4, &[0_u8; 16]);
    let short_stride = make_image_hint(2, 2, 7, true, 8, 4, &[0_u8; 16]);
    let short_buf = make_image_hint(2, 2, 8, true, 8, 4, &[0_u8; 15]);
    for bad in [
        dim_overflow,
        over_max_dim,
        negative_dim,
        bad_bps,
        bad_channels,
        short_stride,
        short_buf,
    ] {
        assert_eq!(validate_image_data_hint(&bad), None);
    }

    // Hint map cardinality cap & key length cap.
    let mut too_many = HashMap::new();
    for i in 0..=MAX_HINTS_ENTRIES {
        too_many.insert(
            format!("h{i}"),
            OwnedVariant::try_from(Variant::U8(1)).unwrap(),
        );
    }
    assert!(check_hints_limits(&too_many).is_err());

    let mut long_key = HashMap::new();
    long_key.insert(
        "k".repeat(MAX_HINT_KEY_BYTES + 1),
        OwnedVariant::try_from(Variant::U8(1)).unwrap(),
    );
    assert!(check_hints_limits(&long_key).is_err());
    // Valid 2x2 RGBA image with padded rowstride and omitted trailing padding on the last row.
    let padded_last_row = make_image_hint(2, 2, 12, true, 8, 4, &[0_u8; 20]);
    assert_eq!(
        validate_image_data_hint(&padded_last_row),
        Some(ImageDataMeta {
            width: 2,
            height: 2,
            rowstride: 12,
            has_alpha: true,
            bits_per_sample: 8,
            channels: 4,
            data_len: 20,
        })
    );
    const { assert!(MAX_IMAGE_DATA_BYTES >= 20) };
}

#[test]
fn canonical_17_bidi_chars_are_stripped_and_rejected_in_wire_keys() {
    let all_17 = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let input = format!("safe{all_17}text&#x200d;");
    assert_eq!(sanitize_notification_text(&input, 64), "safetext");
    assert_eq!(sanitize_single_line_text(&input, 64), "safetext&#x200d;");
    for ch in all_17.chars() {
        let key = format!("k{ch}v");
        let parsed = parse_dbus_actions(&[key, "Open".to_string()]);
        assert!(parsed.is_empty(), "wire key containing U+{:04X} must be rejected", ch as u32);
    }
}

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

#[test]
fn truncation_boundaries_zero_one_exact_and_over_for_single_and_multiline() {
    // max_chars == 0 always yields empty output.
    assert_eq!(sanitize_single_line_text("", 0), "");
    assert_eq!(sanitize_single_line_text("hello", 0), "");
    assert_eq!(sanitize_single_line_text("你好", 0), "");
    assert_eq!(sanitize_notification_text("<b>hello</b>", 0), "");
    assert_eq!(sanitize_notification_single_line("<b>hello</b>", 64, 0), "");
    assert_eq!(sanitize_notification_single_line("<b>hello</b>", 0, 16), "");

    // max_chars == 1 preserves single visible scalar or collapses multi-scalar text to '…'.
    assert_eq!(sanitize_single_line_text("", 1), "");
    assert_eq!(sanitize_single_line_text("   ", 1), "");
    assert_eq!(sanitize_single_line_text("a", 1), "a");
    assert_eq!(sanitize_single_line_text("  a  ", 1), "a");
    assert_eq!(sanitize_single_line_text("\u{202E}a\u{2069}", 1), "a");
    assert_eq!(sanitize_single_line_text("ab", 1), "…");
    assert_eq!(sanitize_single_line_text("a b", 1), "…");
    assert_eq!(sanitize_single_line_text("中", 1), "中");
    assert_eq!(sanitize_single_line_text("中文", 1), "…");

    assert_eq!(sanitize_notification_text("   ", 1), "");
    assert_eq!(sanitize_notification_text("<b>a</b>", 1), "a");
    assert_eq!(sanitize_notification_text("  a  ", 1), "a");
    assert_eq!(sanitize_notification_text("a<br/>", 1), "a");
    assert_eq!(sanitize_notification_text("a\n   ", 1), "a");
    assert_eq!(sanitize_notification_text("<b>ab</b>", 1), "…");
    assert_eq!(sanitize_notification_single_line("<b>a</b>", 64, 1), "a");
    assert_eq!(sanitize_notification_single_line("<b>ab</b>", 64, 1), "…");

    // Exact fit vs over-by-1 across ASCII, CJK, stripped Bidi/control, and pending whitespace.
    assert_eq!(sanitize_single_line_text("hello", 5), "hello");
    assert_eq!(sanitize_single_line_text("  hello  ", 5), "hello");
    assert_eq!(sanitize_single_line_text("a\u{202E}b\u{0085}c", 3), "abc");
    assert_eq!(sanitize_single_line_text("hello!", 5), "hell…");
    assert_eq!(sanitize_single_line_text("你好", 2), "你好");
    assert_eq!(sanitize_single_line_text("你好世界", 3), "你好…");
    assert_eq!(sanitize_single_line_text("a b c", 3), "a…");
    assert_eq!(sanitize_single_line_text("ab c", 3), "ab…");

    assert_eq!(sanitize_notification_text("hello", 5), "hello");
    assert_eq!(sanitize_notification_text("a<br/>b", 3), "a\nb");
    assert_eq!(sanitize_notification_text("a<br/>b", 2), "a…");
    assert_eq!(sanitize_notification_text("a &amp; b", 5), "a & b");
    assert_eq!(sanitize_notification_text("a &amp; b", 4), "a &…");
    assert_eq!(sanitize_notification_text("a b", 2), "a…");
    assert_eq!(sanitize_notification_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_notification_text("你好世界", 3), "你好…");
    // Trailing newline immediately before '…' is trimmed cleanly.
    assert_eq!(sanitize_notification_text("a\nbc", 3), "a…");
    assert_eq!(sanitize_notification_text("ab\nc", 3), "ab…");
    assert_eq!(sanitize_notification_text("ab\nc", 4), "ab\nc");
    assert_eq!(
        sanitize_notification_single_line("<b>a</b><br/><b>b</b>", 64, 3),
        "a b"
    );

    // UTF-8 safe raw byte truncation.
    assert_eq!(truncate_str_to_bytes("abc", 0), "");
    assert_eq!(truncate_str_to_bytes("abc", 3), "abc");
    assert_eq!(truncate_str_to_bytes("abc", 10), "abc");
    assert_eq!(truncate_str_to_bytes("éé", 3), "é");
    assert_eq!(truncate_str_to_bytes("中", 2), "");
    assert_eq!(truncate_str_to_bytes("中", 3), "中");
}

#[test]
fn control_chars_including_c0_del_c1_vt_ff_nel_and_whitespace_only_collapse() {
    // Non-control whitespace plus CR/LF/TAB collapse to spaces; VT/FF/NEL, C0, DEL, and C1
    // satisfy `char::is_control()` and are stripped by `notifications_dbus::sanitize`.
    assert_eq!(
        sanitize_single_line_text("a\tb\rc\nd\u{00A0}e\u{2003}f\u{3000}g", 64),
        "a b c d e f g"
    );
    assert_eq!(
        sanitize_single_line_text(
            "a\x00b\x07c\x0Bd\x0Ce\x1Bf\x7Fg\u{0080}h\u{0085}i\u{009B}j\u{009F}k",
            64
        ),
        "abcdefghijk"
    );
    assert_eq!(
        sanitize_notification_text(
            "a\x00b\x07c\x0Bd\x0Ce\x1Bf\x7Fg\u{0080}h\u{0085}i\u{009B}j\u{009F}k\tl\u{00A0}m\r\nn",
            64
        ),
        "abcdefghijk l m\nn"
    );
    assert_eq!(
        sanitize_notification_single_line("  a\x0B\x0C\u{0085}b\tc  ", 64, 32),
        "ab c"
    );

    // Individual canonical 17 Bidi chars are stripped across all sanitizers and rejected in keys.
    for ch in CANONICAL_17_BIDI {
        let s = format!("x{ch}y");
        assert_eq!(sanitize_single_line_text(&s, 16), "xy", "U+{:04X}", ch as u32);
        assert_eq!(sanitize_notification_text(&s, 16), "xy", "U+{:04X}", ch as u32);
        assert_eq!(sanitize_raw_wire_id(&s, 64, 16), "xy", "U+{:04X}", ch as u32);
        assert_eq!(validate_wire_key_exact(&s, 16), None, "U+{:04X}", ch as u32);
    }

    // Non-Bidi neighbors are preserved.
    assert_eq!(
        sanitize_single_line_text("a\u{061B}\u{2010}b", 16),
        "a\u{061B}\u{2010}b"
    );

    // Whitespace/control/Bidi-only payloads collapse to empty string.
    let mut only_noise = String::from("  \r\n\t\u{00A0}\u{2003}\u{3000}\x00\x07\x0B\x0C\x1B\x7F\u{0080}\u{0085}\u{009B}\u{009F}");
    only_noise.extend(CANONICAL_17_BIDI);
    assert_eq!(sanitize_single_line_text(&only_noise, 64), "");
    assert_eq!(sanitize_notification_text(&only_noise, 64), "");
    assert_eq!(sanitize_notification_single_line(&only_noise, 256, 64), "");
}

#[test]
fn markup_tag_tail_caps_entity_limits_and_numeric_control_entities() {
    // `<br>` variants and newline priority over spaces.
    assert_eq!(sanitize_notification_text("<br/>leading", 64), "leading");
    assert_eq!(sanitize_notification_text("a <br> b", 64), "a\nb");
    assert_eq!(sanitize_notification_text("a <BR class=\"x\"> b", 64), "a\nb");
    assert_eq!(sanitize_notification_text("a\r\r\nb", 64), "a\nb");
    assert_eq!(sanitize_notification_text("1 < 2 and <3", 64), "1 < 2 and <3");

    // Unclosed tag tail is sanitized and capped at 256 consumed inner bytes ("x " + 254 'a's).
    assert_eq!(
        sanitize_notification_text("ok <span attr='x' foo\tbar\u{202E}\x07", 64),
        "ok attr='x' foo bar"
    );
    let huge_unclosed = format!("<x {}", "a".repeat(300));
    let tail_out = sanitize_notification_text(&huge_unclosed, 512);
    assert_eq!(tail_out.len(), 254);
    assert!(tail_out.chars().all(|c| c == 'a'));

    // Named and numeric XML entities (incl. control/Bidi stripping, surrogate rejection, 10-byte cap).
    assert_eq!(
        sanitize_notification_text("a&lt;&gt;&quot;&apos;&amp;&nbsp;b", 64),
        "a<>\"'& b"
    );
    assert_eq!(
        sanitize_notification_text("a&#x00;&#x0b;&#x0c;&#x85;&#x9b;&#x202e;b", 64),
        "ab"
    );
    assert_eq!(sanitize_notification_text("a&#x0a;b&#x09;c&#13;d", 64), "a\nb c d");
    assert_eq!(sanitize_notification_text("a&#xD800;b", 64), "a&#xD800;b");
    assert_eq!(sanitize_notification_text("a&#x00000020;b", 64), "a b");
    assert_eq!(
        sanitize_notification_text("a&#x000000020;b", 64),
        "a&#x000000020;b"
    );

    // Pre-sanitization raw body cap.
    let huge_body = "a".repeat(MAX_RAW_BODY_BYTES + 128);
    assert_eq!(
        sanitize_notification_text(&huge_body, MAX_RAW_BODY_BYTES + 200).len(),
        MAX_RAW_BODY_BYTES
    );
}

#[test]
fn action_key_label_and_fallback_limits_plus_wire_id_bounds() {
    // Exact wire key validation bounds and forbidden controls.
    let exact_key = "k".repeat(MAX_ACTION_KEY_CHARS);
    assert_eq!(
        validate_wire_key_exact(&format!("  {exact_key}  "), MAX_ACTION_KEY_CHARS),
        Some(exact_key.clone())
    );
    assert_eq!(
        validate_wire_key_exact(&"k".repeat(MAX_ACTION_KEY_CHARS + 1), MAX_ACTION_KEY_CHARS),
        None
    );
    assert_eq!(
        validate_wire_key_exact(&format!("{}x ", " ".repeat(MAX_RAW_HINT_STR_BYTES)), 16),
        None
    );
    assert_eq!(validate_wire_key_exact("   ", 16), None);
    assert_eq!(validate_wire_key_exact("ok", 0), None);
    for ctrl in ['\0', '\x07', '\x0B', '\x0C', '\x1B', '\x7F', '\u{0085}', '\u{009B}', '\r', '\n', '\t'] {
        assert_eq!(
            validate_wire_key_exact(&format!("a{ctrl}b"), 16),
            None,
            "wire key control U+{:04X} must be rejected",
            ctrl as u32
        );
    }

    // Empty/noise display label falls back to bounded key; oversized label truncates with '…'.
    let long_key = "x".repeat(MAX_ACTION_FALLBACK_LABEL_CHARS + 10);
    let long_label = "L".repeat(MAX_ACTION_LABEL_CHARS + 10);
    let mut actions = vec![
        long_key.clone(),
        "\u{202E}\x07\u{0085}   ".to_string(),
        "open".to_string(),
        long_label,
    ];
    for i in 0..MAX_ACTION_PAIRS {
        actions.push(format!("k{i}"));
        actions.push(format!("v{i}"));
    }
    let parsed = parse_dbus_actions(&actions);
    assert_eq!(parsed.len(), MAX_ACTION_PAIRS);
    assert_eq!(parsed[0].0, long_key);
    assert_eq!(parsed[0].1.chars().count(), MAX_ACTION_FALLBACK_LABEL_CHARS);
    assert!(parsed[0].1.ends_with('…'));
    assert_eq!(parsed[1].0, "open");
    assert_eq!(parsed[1].1.chars().count(), MAX_ACTION_LABEL_CHARS);
    assert!(parsed[1].1.ends_with('…'));

    // Raw wire ID sanitization preserves `<>&` and spaces, strips controls/Bidi, never adds '…'.
    assert_eq!(sanitize_raw_wire_id("", 64, 16), "");
    assert_eq!(sanitize_raw_wire_id("app", 64, 0), "");
    assert_eq!(
        sanitize_raw_wire_id("my <app>&\x07\x0B\x0C\u{0085}\u{202E}id", 64, 64),
        "my <app>&id"
    );
    let raw_id_capped = sanitize_raw_wire_id("abcdefghij", 64, 5);
    assert_eq!(raw_id_capped, "abcde");
    assert!(!raw_id_capped.ends_with('…'));
}

#[test]
fn hint_limits_priority_fallbacks_and_image_data_edge_cases() {
    let str_var = |s: &str| OwnedVariant::try_from(Variant::from(s.to_string())).unwrap();

    // Exact hint map cardinality and UTF-8 byte key length boundaries.
    let empty: HashMap<String, OwnedVariant> = HashMap::new();
    assert!(check_hints_limits(&empty).is_ok());

    let mut exact_entries = HashMap::new();
    for i in 0..MAX_HINTS_ENTRIES {
        exact_entries.insert(format!("h{i}"), OwnedVariant::try_from(Variant::U8(1)).unwrap());
    }
    assert!(check_hints_limits(&exact_entries).is_ok());
    exact_entries.insert("overflow".to_string(), OwnedVariant::try_from(Variant::U8(1)).unwrap());
    assert!(matches!(
        check_hints_limits(&exact_entries),
        Err(zbus::fdo::Error::LimitsExceeded(_))
    ));

    let mut exact_key_bytes = HashMap::new();
    exact_key_bytes.insert(
        "k".repeat(MAX_HINT_KEY_BYTES),
        OwnedVariant::try_from(Variant::U8(1)).unwrap(),
    );
    assert!(check_hints_limits(&exact_key_bytes).is_ok());

    let mut utf8_long_key = HashMap::new();
    utf8_long_key.insert(
        "é".repeat(MAX_HINT_KEY_BYTES / 2 + 1), // 65 chars == 130 bytes > 128
        OwnedVariant::try_from(Variant::U8(1)).unwrap(),
    );
    assert!(matches!(
        check_hints_limits(&utf8_long_key),
        Err(zbus::fdo::Error::InvalidArgs(_))
    ));

    // Sync tag priority and fallback past tainted/oversized/non-Str entries.
    let mut sync_hints = HashMap::new();
    sync_hints.insert(
        "x-canonical-private-synchronous".to_string(),
        str_var("bad\u{202E}tag"),
    );
    sync_hints.insert(
        "synchronous".to_string(),
        str_var(&"s".repeat(MAX_SYNC_TAG_CHARS + 1)),
    );
    let exact_sync = "t".repeat(MAX_SYNC_TAG_CHARS);
    sync_hints.insert("x-dunst-stack-tag".to_string(), str_var(&exact_sync));
    assert_eq!(extract_sync_tag(&sync_hints), Some(exact_sync));

    sync_hints.insert("synchronous".to_string(), str_var("  mid tag  "));
    assert_eq!(extract_sync_tag(&sync_hints), Some("mid tag".to_string()));

    // Category and desktop-entry hint extraction + fallback.
    let mut meta_hints = HashMap::new();
    meta_hints.insert(
        "category".to_string(),
        str_var(&format!("a<>&\u{202E}{}", "c".repeat(MAX_CATEGORY_CHARS))),
    );
    let cat = extract_category_hint(&meta_hints);
    assert_eq!(cat.chars().count(), MAX_CATEGORY_CHARS);
    assert!(cat.starts_with("a<>&c"));
    assert!(!cat.ends_with('…'));

    meta_hints.insert("category".to_string(), OwnedVariant::try_from(Variant::U8(9)).unwrap());
    assert_eq!(extract_category_hint(&meta_hints), "");

    meta_hints.insert("desktop-entry".to_string(), str_var("\u{202E}\x07\u{0085}"));
    let exact_de = "d".repeat(MAX_DESKTOP_ENTRY_CHARS + 5);
    meta_hints.insert("desktop_entry".to_string(), str_var(&exact_de));
    assert_eq!(extract_desktop_entry_hint(&meta_hints).len(), MAX_DESKTOP_ENTRY_CHARS);

    // Image hint presence, alias keys, priority, malformed structures, and O(1) byte-cap rejection.
    assert!(!has_image_data_hint(&empty));
    let mut rgb_icon = make_image_hint(1, 1, 3, false, 8, 3, &[1_u8, 2, 3]);
    let icon_val = rgb_icon.remove("image-data").unwrap();
    rgb_icon.insert("icon_data".to_string(), icon_val);
    assert!(has_image_data_hint(&rgb_icon));
    assert_eq!(
        validate_image_data_hint(&rgb_icon),
        Some(ImageDataMeta {
            width: 1,
            height: 1,
            rowstride: 3,
            has_alpha: false,
            bits_per_sample: 8,
            channels: 3,
            data_len: 3,
        })
    );

    let mut wrong_sig_map = HashMap::new();
    let bad_st = Structure::builder()
        .add_field(1_i32)
        .add_field(1_i32)
        .add_field(4_i32)
        .add_field(true)
        .add_field(8_i32)
        .add_field(4_i32)
        .append_field(Variant::Array(Array::new(&Signature::Variant)))
        .build()
        .unwrap();
    wrong_sig_map.insert(
        "image_data".to_string(),
        OwnedVariant::try_from(Variant::Structure(bad_st)).unwrap(),
    );
    assert_eq!(validate_image_data_hint(&wrong_sig_map), None);

    let mut short_struct_map = HashMap::new();
    let short_st = Structure::builder()
        .add_field(1_i32)
        .add_field(1_i32)
        .add_field(4_i32)
        .add_field(true)
        .add_field(8_i32)
        .add_field(4_i32)
        .build()
        .unwrap();
    short_struct_map.insert(
        "image-data".to_string(),
        OwnedVariant::try_from(Variant::Structure(short_st)).unwrap(),
    );
    assert_eq!(validate_image_data_hint(&short_struct_map), None);

    for bad in [
        make_image_hint(0, 1, 4, true, 8, 4, &[0_u8; 4]),
        make_image_hint(1, 0, 4, true, 8, 4, &[0_u8; 4]),
        make_image_hint(1, 1, 4, true, 8, 3, &[0_u8; 4]),
        make_image_hint(1, 1, 4, true, 0, 4, &[0_u8; 4]),
        make_image_hint(1, 1, 4, true, -8, 4, &[0_u8; 4]),
        make_image_hint(1, 2, MAX_IMAGE_DATA_BYTES as i32, true, 8, 4, &[0_u8; 4]),
        make_image_hint(1, 1, (MAX_IMAGE_DATA_BYTES + 1) as i32, true, 8, 4, &[0_u8; 4]),
    ] {
        assert_eq!(validate_image_data_hint(&bad), None);
    }

    // Timeout boundary checks.
    assert_eq!(clamp_expire_timeout_ms(-1), -1);
    assert_eq!(clamp_expire_timeout_ms(1), MIN_EXPIRE_TIMEOUT_MS);
    assert_eq!(clamp_expire_timeout_ms(MIN_EXPIRE_TIMEOUT_MS - 1), MIN_EXPIRE_TIMEOUT_MS);
    assert_eq!(clamp_expire_timeout_ms(MIN_EXPIRE_TIMEOUT_MS), MIN_EXPIRE_TIMEOUT_MS);
    assert_eq!(clamp_expire_timeout_ms(MAX_EXPIRE_TIMEOUT_MS), MAX_EXPIRE_TIMEOUT_MS);
    assert_eq!(clamp_expire_timeout_ms(MAX_EXPIRE_TIMEOUT_MS + 1), MAX_EXPIRE_TIMEOUT_MS);
}
