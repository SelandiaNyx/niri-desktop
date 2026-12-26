//! Unit tests for `org.freedesktop.Notifications` urgency normalization, markup/Bidi
//! sanitization, input/timeout bounds, and overflow-safe `image-data` validation.
//!
//! - **Owns**: Original verbatim regression tests plus targeted hardening tests.
//! - **Does NOT own**: Live session-bus integration tests (covered by `niridesk-ctl monkey`).
//! - **Safety**: Pure in-memory tests; never connects to host D-Bus or writes outside memory.

use std::collections::HashMap;

use zbus::wire::{Array, Structure};
use zbus::{OwnedVariant, Signature, Str, Variant};

use super::hints::{ImageDataMeta, check_hints_limits, validate_image_data_hint};
use super::limits::{
    MAX_HINTS_ENTRIES, MAX_HINT_KEY_BYTES, MAX_IMAGE_DATA_BYTES, MAX_IMAGE_DIMENSION,
    MAX_RAW_ACTION_ELEMENTS, clamp_expire_timeout_ms,
};
use super::sanitize::{sanitize_notification_single_line, sanitize_single_line_text};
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
