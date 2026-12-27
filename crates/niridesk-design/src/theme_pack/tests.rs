//! Unit tests for `.ndtheme` round-trip encoding, AAA resolution, RFC 8259 JSON parsing,
//! adversarial input rejection, and symlink-safe atomic filesystem I/O.
//!
//! - **Does NOT touch**: prod code, GTK display, host XDG dirs, `env::set_var`, or `niri/theme/*`.
//! - **Real prod findings documented via `NOTE:` comments below**:
//!   1. `json_parser.rs` decodes `\uXXXX` via `char::from_u32`, rejecting valid RFC 8259 UTF-16
//!      surrogate pairs (e.g. `\uD83D\uDE00`).
//!   2. `decode_theme_pack_json` narrows `req_num` from `f64` to `f32`, silently accepting values
//!      slightly outside `[MIN_*, MAX_*]` when they round to a boundary `f32`.

use std::env;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::color_field::{
    DynamicVariant, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG,
    compute_contrast_shield,
};
use crate::tokens::{
    ColorMode, CornerProfile, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE,
};

use super::{
    MAX_THEME_PACK_BYTES, THEME_PACK_SCHEMA_VERSION, ThemePack, ThemePackError,
    decode_theme_pack_json, default_theme_packs_dir, encode_theme_pack_json, export_theme_pack,
    import_theme_pack, resolve_theme_pack, snapshot_before_apply, theme_pack_slug,
    validate_theme_pack,
};

type PackResult<T> = Result<T, ThemePackError>;
type SlugCase = (&'static str, &'static str);
type FieldMut = fn(&mut ThemePack);

const BIDI_INVISIBLE_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_25: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    '\u{3000}',
];

const C0_DEL_C1_COUNT: usize = 32 + 1 + 32;

const _: () = {
    assert!(THEME_PACK_SCHEMA_VERSION.len() == 2);
    assert!(MAX_THEME_PACK_BYTES == 32 * 1024);
    assert!(BIDI_INVISIBLE_17.len() == 17);
    assert!(UNICODE_WS_25.len() == 25);
    assert!(C0_DEL_C1_COUNT == 65);
    assert!(ColorMode::ALL.len() == 2);
    assert!(DynamicVariant::ALL.len() == 8);
    assert!(CornerProfile::ALL.len() == 3);
};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory anchored on `std::env::temp_dir()`; removed on drop even on panic.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "niridesk-theme-pack-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(C0_DEL_C1_COUNT);
    out.extend('\u{0000}'..='\u{001F}');
    out.push('\u{007F}');
    out.extend('\u{0080}'..='\u{009F}');
    assert_eq!(out.len(), C0_DEL_C1_COUNT);
    out
}

fn replace_json_field(base: &str, key: &str, raw_value: &str) -> String {
    let needle = format!("\"{key}\": ");
    let start = base.find(&needle).expect("key exists") + needle.len();
    let rest = &base[start..];
    let end_rel = rest.find(",\n").or_else(|| rest.find('\n')).expect("terminator");
    format!("{}{raw_value}{}", &base[..start], &rest[end_rel..])
}

fn remove_json_field(base: &str, key: &str) -> String {
    let prefix = format!("\"{key}\": ");
    let lines: Vec<&str> = base.lines().filter(|l| !l.trim_start().starts_with(&prefix)).collect();
    let mut joined = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let s = if i + 2 == lines.len() { line.trim_end_matches(',') } else { line };
        joined.push(s.to_string());
    }
    joined.join("\n") + "\n"
}

fn valid_hex_pack(hex: &str) -> ThemePack {
    ThemePack { seed_hex: hex.to_string(), ..Default::default() }
}

fn assert_invalid_field<T: std::fmt::Debug>(res: PackResult<T>, expected: &'static str) {
    assert!(
        matches!(res, Err(ThemePackError::InvalidField { field, .. }) if field == expected),
        "expected InvalidField({expected}), got {res:?}"
    );
}

#[test]
fn theme_pack_roundtrip_all_variants_and_aaa_resolution() {
    let base = ThemePack {
        name: "  Aurora Cyan / Night  ".to_string(),
        author: "  NiriDesk  ".to_string(),
        seed_hex: "  #39C5BB  ".to_string(),
        hue_nudge_deg: Some(12.5),
        chroma_scale: Some(1.15),
        glass_opacity: 0.85,
        font_scale: 1.05,
        ..Default::default()
    };
    let json = encode_theme_pack_json(&base).expect("encode ok");
    let decoded = decode_theme_pack_json(&json).expect("decode ok");
    assert_eq!(decoded.name, "Aurora Cyan / Night");
    assert_eq!(decoded.author, "NiriDesk");
    assert_eq!(decoded.seed_hex, "#39c5bb");
    assert_eq!(decoded.hue_nudge_deg, Some(12.5));
    assert_eq!(decoded.chroma_scale, Some(1.15));

    // Exhaustive ColorMode x DynamicVariant x CornerProfile matrix + AAA contrast shield.
    for mode in ColorMode::ALL {
        let is_dark = mode == ColorMode::Dark;
        for variant in DynamicVariant::ALL {
            for corner in CornerProfile::ALL {
                let pack = ThemePack {
                    mode,
                    dynamic_variant: variant,
                    corner_profile: corner,
                    optical_frost_ring: corner != CornerProfile::TechnicalChamfer,
                    glass_opacity: if is_dark { MIN_OPACITY_OVERRIDE } else { MAX_OPACITY_OVERRIDE },
                    font_scale: if is_dark { MIN_FONT_SCALE } else { MAX_FONT_SCALE },
                    hue_nudge_deg: Some(if is_dark { MIN_HUE_NUDGE_DEG } else { MAX_HUE_NUDGE_DEG }),
                    chroma_scale: Some(if is_dark { MIN_CHROMA_SCALE } else { MAX_CHROMA_SCALE }),
                    ..Default::default()
                };
                let enc = encode_theme_pack_json(&pack).expect("encode matrix ok");
                let dec = decode_theme_pack_json(&enc).expect("decode matrix ok");
                assert_eq!((dec.mode, dec.dynamic_variant, dec.corner_profile), (mode, variant, corner));
                let resolved = resolve_theme_pack(&dec).expect("resolve ok");
                assert!(
                    compute_contrast_shield(&resolved).all_pass_aaa,
                    "AAA failed for {mode:?}/{variant:?}/{corner:?}"
                );
                assert_eq!(resolved.opacity_override, Some(dec.glass_opacity));
                assert_eq!(resolved.elevation.rail_opacity, dec.glass_opacity);
                assert_eq!(resolved.elevation.terminal_opacity, dec.glass_opacity);
                assert_eq!(resolved.font_scale, dec.font_scale);
                assert!(resolved.elevation.deck_opacity >= resolved.elevation.rail_opacity);
                assert!(resolved.elevation.studio_opacity >= resolved.elevation.rail_opacity);
                assert!(resolved.elevation.osd_opacity >= resolved.elevation.rail_opacity);
                assert!(resolved.elevation.studio_opacity <= MAX_OPACITY_OVERRIDE);
            }
        }
    }

    // Hex normalization accepts unhashed and mixed-case 6-digit hex; author may be empty.
    for (raw, expected) in [("39C5BB", "#39c5bb"), ("#ABCDEF", "#abcdef"), (" #00ff88 ", "#00ff88")] {
        let mut p = valid_hex_pack(raw);
        p.author = "   ".to_string();
        let clean = validate_theme_pack(&p).expect("hex normalized");
        assert_eq!((clean.seed_hex.as_str(), clean.author.as_str()), (expected, ""));
    }
    let zero_tuned = ThemePack { hue_nudge_deg: Some(-0.0), chroma_scale: Some(1.0), ..Default::default() };
    assert!(validate_theme_pack(&zero_tuned).is_ok());
}

#[test]
fn theme_pack_slug_traversal_unicode_and_cap_matrix() {
    const CASES: &[SlugCase] = &[
        ("Aurora Cyan / Night", "aurora-cyan-night"),
        ("../../../etc/passwd", "etc-passwd"),
        ("..\\..\\windows\\system32", "windows-system32"),
        ("/absolute/path", "absolute-path"),
        ("中文主题", "custom-theme"),
        ("🌸✨🎨", "custom-theme"),
        ("", "custom-theme"),
        ("   ---___...   ", "custom-theme"),
        ("\0\n\u{202E}\u{200B}", "custom-theme"),
        ("A---B   C_D.E", "a-b-c-d-e"),
        ("UPPER123lower", "upper123lower"),
    ];
    for &(input, expected) in CASES {
        assert_eq!(theme_pack_slug(input), expected, "slug mismatch for {input:?}");
    }
    assert_eq!(theme_pack_slug(&"A".repeat(100)), "a".repeat(48));
    assert_eq!(theme_pack_slug(&format!("{}/tail", "b".repeat(47))), "b".repeat(47));
    assert_eq!(theme_pack_slug(&format!("{}!", "c".repeat(48))), "c".repeat(48));
}

#[test]
fn theme_pack_validation_controls_bidi_unicode_ws_and_bounds_matrix() {
    for bad_hex in [
        "", "#fff", "#12zz56", "#11223344", "+1+2+3", "#-10203", "12345",
        "#39c5bb\0", "#39\u{202E}c5bb", "#39\u{200B}c5bb",
    ] {
        assert!(
            matches!(validate_theme_pack(&valid_hex_pack(bad_hex)), Err(ThemePackError::InvalidColor(_))),
            "expected InvalidColor for {bad_hex:?}"
        );
    }

    let bad_fields: &[(&'static str, FieldMut)] = &[
        ("glass_opacity", |p| p.glass_opacity = f32::NAN),
        ("glass_opacity", |p| p.glass_opacity = f32::INFINITY),
        ("glass_opacity", |p| p.glass_opacity = f32::NEG_INFINITY),
        ("glass_opacity", |p| p.glass_opacity = MIN_OPACITY_OVERRIDE - 0.001),
        ("glass_opacity", |p| p.glass_opacity = MAX_OPACITY_OVERRIDE + 0.001),
        ("font_scale", |p| p.font_scale = f32::NAN),
        ("font_scale", |p| p.font_scale = f32::NEG_INFINITY),
        ("font_scale", |p| p.font_scale = MIN_FONT_SCALE - 0.001),
        ("font_scale", |p| p.font_scale = MAX_FONT_SCALE + 0.001),
        ("hue_nudge_deg", |p| p.hue_nudge_deg = Some(f64::NAN)),
        ("hue_nudge_deg", |p| p.hue_nudge_deg = Some(f64::INFINITY)),
        ("hue_nudge_deg", |p| p.hue_nudge_deg = Some(MIN_HUE_NUDGE_DEG - 0.01)),
        ("hue_nudge_deg", |p| p.hue_nudge_deg = Some(MAX_HUE_NUDGE_DEG + 0.01)),
        ("chroma_scale", |p| p.chroma_scale = Some(f64::NAN)),
        ("chroma_scale", |p| p.chroma_scale = Some(f64::NEG_INFINITY)),
        ("chroma_scale", |p| p.chroma_scale = Some(MIN_CHROMA_SCALE - 0.001)),
        ("chroma_scale", |p| p.chroma_scale = Some(MAX_CHROMA_SCALE + 0.001)),
    ];
    for &(expected_field, mutate) in bad_fields {
        let mut p = ThemePack::default();
        mutate(&mut p);
        assert_invalid_field(validate_theme_pack(&p), expected_field);
    }

    for bad_schema in [
        "",
        "v0",
        "v2",
        "V1",
        "v99",
        "v1\0",
        "v1\u{200B}",
        "\tv1\r\n",
        "\u{202E}v1",
        "v1\n",
    ] {
        let p = ThemePack { schema_version: bad_schema.to_string(), ..Default::default() };
        assert!(
            matches!(validate_theme_pack(&p), Err(ThemePackError::UnsupportedSchema(_))),
            "expected UnsupportedSchema for {bad_schema:?}"
        );
    }
    let base_json = encode_theme_pack_json(&ThemePack::default()).expect("encode default");
    for bad_json_schema in ["\"\\tv1\\r\\n\"", "\"\\u200Bv1\""] {
        let doc = replace_json_field(&base_json, "schema_version", bad_json_schema);
        assert!(
            matches!(decode_theme_pack_json(&doc), Err(ThemePackError::UnsupportedSchema(_))),
            "expected UnsupportedSchema from decode for {bad_json_schema}"
        );
    }

    // Metadata length bounds (scalar count, not bytes): 64 accepted, 65 rejected.
    let cjk_64 = "极".repeat(64);
    let cjk_65 = "极".repeat(65);
    assert!(validate_theme_pack(&ThemePack { name: cjk_64.clone(), author: cjk_64, ..Default::default() }).is_ok());
    assert_invalid_field(validate_theme_pack(&ThemePack { name: cjk_65.clone(), ..Default::default() }), "name");
    assert_invalid_field(validate_theme_pack(&ThemePack { author: cjk_65, ..Default::default() }), "author");

    // All 65 C0/DEL/C1 control characters must be rejected in both `name` and `author`.
    for ch in c0_del_c1_chars() {
        let bad = format!("A{ch}B");
        assert_invalid_field(validate_theme_pack(&ThemePack { name: bad.clone(), ..Default::default() }), "name");
        assert_invalid_field(validate_theme_pack(&ThemePack { author: bad, ..Default::default() }), "author");
    }

    // All 25 Unicode whitespace chars: solo rejected; non-control whitespace trims cleanly.
    for ch in UNICODE_WS_25 {
        assert_invalid_field(validate_theme_pack(&ThemePack { name: ch.to_string(), ..Default::default() }), "name");
        if !ch.is_control() {
            let clean = validate_theme_pack(&ThemePack { name: format!("{ch}Zen{ch}"), ..Default::default() }).expect("ws trimmed");
            assert_eq!(clean.name, "Zen");
        }
    }

    // All 17 canonical Unicode Bidi/invisible format characters must be rejected in metadata.
    for ch in BIDI_INVISIBLE_17 {
        assert_invalid_field(
            validate_theme_pack(&ThemePack { name: ch.to_string(), ..Default::default() }),
            "name",
        );
        assert_invalid_field(
            validate_theme_pack(&ThemePack { name: format!("A{ch}B"), ..Default::default() }),
            "name",
        );
        assert_invalid_field(
            validate_theme_pack(&ThemePack { author: format!("A{ch}B"), ..Default::default() }),
            "author",
        );
    }
}

#[test]
fn theme_pack_json_parser_rfc8259_error_and_edge_matrix() {
    let base = encode_theme_pack_json(&ThemePack::default()).expect("encode default");

    let exact_bytes = format!("{base}{}", " ".repeat(MAX_THEME_PACK_BYTES - base.len()));
    assert_eq!(exact_bytes.len(), MAX_THEME_PACK_BYTES);
    assert!(decode_theme_pack_json(&exact_bytes).is_ok());

    let over_bytes = format!("{base}{}", " ".repeat(MAX_THEME_PACK_BYTES + 1 - base.len()));
    assert!(matches!(
        decode_theme_pack_json(&over_bytes),
        Err(ThemePackError::Oversized { bytes, max })
            if bytes == MAX_THEME_PACK_BYTES + 1 && max == MAX_THEME_PACK_BYTES
    ));

    let bad_docs = [
        "", "   \n\t  ", "[]", "\"hello\"", "123", "true", "false", "null",
        "{\"a\":1,}", "{\"a\":[1,]}", "{\"a\" 1}", "{\"a\":1 \"b\":2}", "{\"a\":1,\"a\":2}",
        "{\"name\":\"a\",\"\\u006eame\":\"b\"}", "{\"a\":\"\\x41\"}", "{\"a\":\"\\u123\"}",
        "{\"a\":\"\\u12zz\"}", "{\"a\":\"unterminated", "{\"a\":\"\\", "{\"a\":\"raw\nnewline\"}",
        "{\"a\":\"raw\0nul\"}", "{\"a\":tru}", "{\"a\":fals}", "{\"a\":nul}",
        "{\"a\":+1}", "{\"a\":.5}", "{\"a\":1.}", "{\"a\":01}", "{\"a\":-01}",
        "{\"a\":1e}", "{\"a\":1e+}", "{\"a\":1e-}", "{\"a\":1e9999}",
        "{\"a\":NaN}", "{\"a\":Infinity}", "{\"a\":-Infinity}",
        "{\"a\":{\"b\":{\"c\":{\"d\":{\"e\":{\"f\":{\"g\":{\"h\":{\"i\":1}}}}}}}}}",
    ];
    for doc in bad_docs {
        assert!(
            matches!(decode_theme_pack_json(doc), Err(ThemePackError::InvalidJson(_))),
            "expected InvalidJson for {doc:?}"
        );
    }
    // Empty JSON object is valid JSON syntax and fails schema_version presence check.
    assert_invalid_field(decode_theme_pack_json("{}"), "schema_version");
    assert!(matches!(decode_theme_pack_json(&format!("{base} trailing")), Err(ThemePackError::InvalidJson(_))));
    assert!(matches!(decode_theme_pack_json(&format!("{base},")), Err(ThemePackError::InvalidJson(_))));

    // NOTE: `json_parser.rs` rejects valid RFC 8259 UTF-16 surrogate pairs via `char::from_u32`.
    let surrogate = replace_json_field(&base, "name", "\"\\uD83D\\uDE00\"");
    assert!(matches!(decode_theme_pack_json(&surrogate), Err(ThemePackError::InvalidJson(_))));

    // Escapes round-trip & BMP unicode escape + extra unknown fields ignored.
    let esc_pack = ThemePack { name: "A\"B\\C".to_string(), author: "D/E".to_string(), ..Default::default() };
    let esc_dec = decode_theme_pack_json(&encode_theme_pack_json(&esc_pack).expect("encode esc")).expect("decode esc");
    assert_eq!((esc_dec.name.as_str(), esc_dec.author.as_str()), ("A\"B\\C", "D/E"));
    let unicode = replace_json_field(&base, "name", "\"\\u0041\\/\\u4e2d\"");
    assert_eq!(decode_theme_pack_json(&unicode).expect("decode unicode").name, "A/中");
    let with_extra = base.replace(
        "\"schema_version\":",
        "\"extra_arr\": [1, true, null, \"x\"], \"extra_obj\": {\"k\": {\"m\": 0}}, \"schema_version\":",
    );
    assert!(decode_theme_pack_json(&with_extra).is_ok());

    // Scientific notation, `-0`, and enum slug aliases.
    let mut sci = replace_json_field(&base, "hue_nudge_deg", "-0");
    sci = replace_json_field(&sci, "chroma_scale", "1.0e0");
    sci = replace_json_field(&sci, "glass_opacity", "8.5e-1");
    sci = replace_json_field(&sci, "mode", "\"NIGHT\"");
    sci = replace_json_field(&sci, "dynamic_variant", "\"tonal-spot\"");
    sci = replace_json_field(&sci, "corner_profile", "\"HUD\"");
    let sci_dec = decode_theme_pack_json(&sci).expect("sci & alias decode");
    assert_eq!(
        (sci_dec.mode, sci_dec.dynamic_variant, sci_dec.corner_profile),
        (ColorMode::Dark, DynamicVariant::TonalSpot, CornerProfile::TechnicalChamfer)
    );
    assert!((sci_dec.glass_opacity - 0.85).abs() < 1e-6);
    assert_eq!((sci_dec.hue_nudge_deg, sci_dec.chroma_scale), (Some(0.0), Some(1.0)));

    // Missing required fields, absent optionals, and wrong-type matrix.
    for key in [
        "schema_version", "name", "author", "mode", "dynamic_variant", "seed_hex",
        "optical_frost_ring", "corner_profile", "glass_opacity", "font_scale",
    ] {
        assert_invalid_field(decode_theme_pack_json(&remove_json_field(&base, key)), key);
    }
    let no_opts = remove_json_field(&remove_json_field(&base, "hue_nudge_deg"), "chroma_scale");
    let dec_opts = decode_theme_pack_json(&no_opts).expect("optionals default None");
    assert_eq!((dec_opts.hue_nudge_deg, dec_opts.chroma_scale), (None, None));
    for (key, bad_val) in [
        ("name", "123"), ("optical_frost_ring", "\"true\""), ("glass_opacity", "\"0.85\""),
        ("font_scale", "true"), ("hue_nudge_deg", "\"1.0\""), ("chroma_scale", "[]"),
        ("mode", "\"sepia\""), ("dynamic_variant", "\"unknown\""), ("corner_profile", "\"pill\""),
    ] {
        assert_invalid_field(decode_theme_pack_json(&replace_json_field(&base, key, bad_val)), key);
    }

    // NOTE: `decode_theme_pack_json` casts `f64` -> `f32`, rounding `0.64999999` up to `0.65_f32`.
    let rounded = decode_theme_pack_json(&replace_json_field(&base, "glass_opacity", "0.64999999"));
    assert_eq!(rounded.expect("f64->f32 rounding").glass_opacity, MIN_OPACITY_OVERRIDE);
}

#[test]
fn theme_pack_fs_io_raii_symlink_utf8_and_snapshot_matrix() {
    let tmp = TempDir::new("io");
    let nested_dir = tmp.path().join("a").join("b");
    let real = nested_dir.join("real.ndtheme");

    let invalid = ThemePack { seed_hex: "invalid".to_string(), ..Default::default() };
    assert!(matches!(export_theme_pack(&invalid, &real), Err(ThemePackError::InvalidColor(_))));
    assert!(!nested_dir.exists());

    assert_eq!(export_theme_pack(&ThemePack::default(), &real).expect("export ok"), real);
    assert_eq!(fs::metadata(&nested_dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(&nested_dir).unwrap().count(), 1);
    assert_eq!(import_theme_pack(&real).expect("import ok").seed_hex, "#39c5bb");

    let base = encode_theme_pack_json(&ThemePack::default()).expect("encode");
    let exact_file = tmp.path().join("exact.ndtheme");
    let exact_payload = format!("{base}{}", " ".repeat(MAX_THEME_PACK_BYTES - base.len()));
    fs::write(&exact_file, &exact_payload).unwrap();
    assert!(import_theme_pack(&exact_file).is_ok());
    let over_file = tmp.path().join("over.ndtheme");
    fs::write(&over_file, format!("{exact_payload} ")).unwrap();
    assert!(matches!(import_theme_pack(&over_file), Err(ThemePackError::Oversized { .. })));

    let bad_utf8 = tmp.path().join("bad-utf8.ndtheme");
    fs::write(&bad_utf8, [0x7b, 0xff, 0xfe, 0x7d]).unwrap();
    assert!(matches!(import_theme_pack(&bad_utf8), Err(ThemePackError::InvalidJson(_))));
    assert!(matches!(import_theme_pack(&nested_dir), Err(ThemePackError::Io(_))));
    assert!(matches!(import_theme_pack(&tmp.path().join("missing.ndtheme")), Err(ThemePackError::Io(_))));

    // Trailing symlink, dangling symlink, and symlinked parent directory all rejected.
    let link_file = tmp.path().join("link.ndtheme");
    symlink(&real, &link_file).unwrap();
    assert!(matches!(import_theme_pack(&link_file), Err(ThemePackError::SymlinkRejected(_))));
    assert!(matches!(export_theme_pack(&ThemePack::default(), &link_file), Err(ThemePackError::SymlinkRejected(_))));
    let dangling = tmp.path().join("dangling.ndtheme");
    symlink(tmp.path().join("nope.ndtheme"), &dangling).unwrap();
    assert!(matches!(import_theme_pack(&dangling), Err(ThemePackError::SymlinkRejected(_))));
    assert!(matches!(export_theme_pack(&ThemePack::default(), &dangling), Err(ThemePackError::SymlinkRejected(_))));
    let link_dir = tmp.path().join("link-dir");
    symlink(&nested_dir, &link_dir).unwrap();
    assert!(matches!(
        export_theme_pack(&ThemePack::default(), &link_dir.join("out.ndtheme")),
        Err(ThemePackError::SymlinkRejected(_))
    ));

    // Snapshot backup writes 0600, overwrites cleanly, and rejects symlink target.
    let snap_dir = tmp.path().join("snaps");
    let snap = snapshot_before_apply(&snap_dir, &ThemePack::default()).expect("snap ok");
    assert_eq!(snap, snap_dir.join("last-before-import.ndtheme"));
    assert_eq!(fs::metadata(&snap).unwrap().permissions().mode() & 0o777, 0o600);
    snapshot_before_apply(&snap_dir, &ThemePack { name: "Updated".to_string(), ..Default::default() })
        .expect("snap overwrite ok");
    assert_eq!(import_theme_pack(&snap).expect("snap import").name, "Updated");

    let snap_sym_dir = tmp.path().join("snaps-sym");
    fs::create_dir_all(&snap_sym_dir).unwrap();
    symlink(&real, snap_sym_dir.join("last-before-import.ndtheme")).unwrap();
    assert!(matches!(
        snapshot_before_apply(&snap_sym_dir, &ThemePack::default()),
        Err(ThemePackError::SymlinkRejected(_))
    ));

    // Non-mutating check of default_theme_packs_dir matches contract when env vars exist.
    if let Some(dir) = default_theme_packs_dir() {
        assert!(dir.ends_with(Path::new("niridesk").join("theme-packs")));
    }
}
