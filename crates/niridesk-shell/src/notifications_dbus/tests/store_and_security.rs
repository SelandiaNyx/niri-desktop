//! Unit tests for `org.freedesktop.Notifications` urgency normalization, hint map limits,
//! canonical Bidi/control-char security rejection, and overflow-safe `image-data` validation.
//!
//! - **Owns**: Verbatim hint-limit, security-sanitization, and `image-data` regression tests.
//! - **Does NOT own**: Markup/entity parsing, truncation, or action-array bounds
//!   (`parsing_and_actions`).
//! - **Safety**: Pure in-memory tests; never connects to host D-Bus or writes outside memory.

use std::collections::HashMap;

use zbus::wire::{Array, Structure};
use zbus::{OwnedVariant, Signature, Str, Variant};

use super::super::hints::{
    ImageDataMeta, check_hints_limits, has_image_data_hint, validate_image_data_hint,
};
use super::super::limits::{
    MAX_CATEGORY_CHARS, MAX_DESKTOP_ENTRY_CHARS, MAX_EXPIRE_TIMEOUT_MS, MAX_HINTS_ENTRIES,
    MAX_HINT_KEY_BYTES, MAX_IMAGE_DATA_BYTES, MAX_IMAGE_DIMENSION, MAX_RAW_HINT_STR_BYTES,
    MAX_SYNC_TAG_CHARS, MIN_EXPIRE_TIMEOUT_MS, clamp_expire_timeout_ms,
};
use super::super::sanitize::{
    sanitize_notification_single_line, sanitize_raw_wire_id, sanitize_single_line_text,
    validate_wire_key_exact,
};
use super::super::{
    extract_category_hint, extract_desktop_entry_hint, extract_sync_tag, normalize_urgency_hint,
    parse_dbus_actions, sanitize_notification_text,
};
use super::{CANONICAL_17_BIDI, make_image_hint};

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

#[test]
fn hints_and_image_data_malformed_and_priority_edges() {
    let str_var = |s: &str| OwnedVariant::try_from(Variant::from(s.to_string())).unwrap();
    let empty: HashMap<String, OwnedVariant> = HashMap::new();
    // Non-U8 numeric/float variants and wrong-case key normalize to Low (0).
    for v in [Variant::U16(2), Variant::U64(2), Variant::I16(2), Variant::F64(2.0)] {
        let mut m = HashMap::new();
        m.insert("urgency".to_string(), OwnedVariant::try_from(v).unwrap());
        assert_eq!(normalize_urgency_hint(&m), 0);
    }
    let mut wrong_case = HashMap::new();
    wrong_case.insert("Urgency".to_string(), OwnedVariant::try_from(Variant::U8(2)).unwrap());
    assert_eq!(normalize_urgency_hint(&wrong_case), 0);
    // Sync tag & desktop-entry priority, fallbacks, and empty defaults.
    assert_eq!((extract_sync_tag(&empty), extract_category_hint(&empty), extract_desktop_entry_hint(&empty)), (None, String::new(), String::new()));
    let mut sync = HashMap::new();
    sync.insert("x-canonical-private-synchronous".to_string(), OwnedVariant::try_from(Variant::U8(1)).unwrap());
    sync.insert("synchronous".to_string(), str_var(&"s".repeat(MAX_RAW_HINT_STR_BYTES + 1)));
    sync.insert("x-dunst-stack-tag".to_string(), str_var("\tstack\n"));
    assert_eq!(extract_sync_tag(&sync), Some("stack".to_string()));
    sync.insert("x-canonical-private-synchronous".to_string(), str_var("top"));
    assert_eq!(extract_sync_tag(&sync), Some("top".to_string()));
    let mut de = HashMap::new();
    de.insert("desktop-entry".to_string(), OwnedVariant::try_from(Variant::U8(7)).unwrap());
    de.insert("desktop_entry".to_string(), str_var("fallback.app"));
    assert_eq!(extract_desktop_entry_hint(&de), "fallback.app");
    de.insert("desktop-entry".to_string(), str_var("primary.app"));
    assert_eq!(extract_desktop_entry_hint(&de), "primary.app");
    // Malformed `image-data` masks valid `image_data` (no alias fallback once key is present).
    let mut masked = HashMap::new();
    masked.insert("image-data".to_string(), str_var("not-a-struct"));
    let valid_alias_val = make_image_hint(1, 1, 4, true, 8, 4, &[0_u8; 4]).remove("image-data").unwrap();
    masked.insert("image_data".to_string(), valid_alias_val);
    assert!(has_image_data_hint(&masked));
    assert_eq!(validate_image_data_hint(&masked), None);
    masked.remove("image-data");
    assert!(validate_image_data_hint(&masked).is_some());
    // Exact MAX_IMAGE_DIMENSION edges and extra trailing bytes within MAX_IMAGE_DATA_BYTES.
    let stride = (MAX_IMAGE_DIMENSION * 4) as i32;
    let buf = vec![0_u8; (MAX_IMAGE_DIMENSION * 4) as usize];
    let wide = make_image_hint(MAX_IMAGE_DIMENSION as i32, 1, stride, true, 8, 4, &buf);
    let tall = make_image_hint(1, MAX_IMAGE_DIMENSION as i32, 4, true, 8, 4, &buf);
    let extra = make_image_hint(1, 1, 4, true, 8, 4, &[0_u8; 8]);
    assert_eq!(validate_image_data_hint(&wide).map(|m| (m.width, m.height)), Some((MAX_IMAGE_DIMENSION, 1)));
    assert_eq!(validate_image_data_hint(&tall).map(|m| (m.width, m.height)), Some((1, MAX_IMAGE_DIMENSION)));
    assert_eq!(validate_image_data_hint(&extra).map(|m| m.data_len), Some(8));
    // 8-field struct, wrong field type (u32 width), negative/overflowing ints, height > max.
    let st_8 = Structure::builder()
        .add_field(1_i32).add_field(1_i32).add_field(4_i32).add_field(true)
        .add_field(8_i32).add_field(4_i32)
        .append_field(Variant::Array(Array::new(&Signature::U8))).add_field(0_i32)
        .build().unwrap();
    let st_u32 = Structure::builder()
        .append_field(Variant::U32(1)).add_field(1_i32).add_field(4_i32).add_field(true)
        .add_field(8_i32).add_field(4_i32)
        .append_field(Variant::Array(Array::new(&Signature::U8)))
        .build().unwrap();
    for bad_st in [st_8, st_u32] {
        let mut m = HashMap::new();
        m.insert("image-data".to_string(), OwnedVariant::try_from(Variant::Structure(bad_st)).unwrap());
        assert_eq!(validate_image_data_hint(&m), None);
    }
    for bad in [
        make_image_hint(1, (MAX_IMAGE_DIMENSION + 1) as i32, 4, true, 8, 4, &[0_u8; 4]),
        make_image_hint(1, -2, 4, true, 8, 4, &[0_u8; 4]),
        make_image_hint(1, 1, -4, true, 8, 4, &[0_u8; 4]),
        make_image_hint(1, 1, 4, true, 8, -4, &[0_u8; 4]),
        make_image_hint(i32::MIN, 1, 4, true, 8, 4, &[0_u8; 4]),
        make_image_hint(1, 1, 4, true, 256, 4, &[0_u8; 4]),
        make_image_hint(1, 1, 4, true, 8, 256, &[0_u8; 4]),
        make_image_hint(1, 2, i32::MAX, true, 8, 4, &[0_u8; 4]),
    ] {
        assert_eq!(validate_image_data_hint(&bad), None);
    }
}
