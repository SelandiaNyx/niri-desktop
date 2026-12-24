//! Unit tests for `.ndtheme` round-trip encoding, AAA resolution, adversarial input rejection,
//! and symlink-safe atomic I/O.

use std::env;
use std::fs;

use crate::color_field::{DynamicVariant, compute_contrast_shield};
use crate::tokens::{ColorMode, CornerProfile};

use super::{
    MAX_THEME_PACK_BYTES, ThemePack, ThemePackError, decode_theme_pack_json,
    encode_theme_pack_json, export_theme_pack, import_theme_pack, resolve_theme_pack,
    snapshot_before_apply, theme_pack_slug, validate_theme_pack,
};

#[test]
fn theme_pack_roundtrip_and_slug_and_resolve_aaa() {
    let pack = ThemePack {
        schema_version: "v1".to_string(),
        name: "Aurora Cyan / Night".to_string(),
        author: "NiriDesk".to_string(),
        mode: ColorMode::Dark,
        dynamic_variant: DynamicVariant::Expressive,
        seed_hex: "#39C5BB".to_string(),
        optical_frost_ring: true,
        corner_profile: CornerProfile::ArchitecturalCrisp,
        glass_opacity: 0.85,
        font_scale: 1.05,
        hue_nudge_deg: Some(12.5),
        chroma_scale: Some(1.15),
    };
    let json = encode_theme_pack_json(&pack).expect("encode ok");
    let decoded = decode_theme_pack_json(&json).expect("decode ok");
    assert_eq!(decoded.seed_hex, "#39c5bb");
    assert_eq!(decoded.mode, ColorMode::Dark);
    assert_eq!(decoded.dynamic_variant, DynamicVariant::Expressive);
    assert_eq!(decoded.corner_profile, CornerProfile::ArchitecturalCrisp);
    assert_eq!(decoded.hue_nudge_deg, Some(12.5));
    assert_eq!(decoded.chroma_scale, Some(1.15));

    let resolved = resolve_theme_pack(&decoded).expect("resolve ok");
    assert!(compute_contrast_shield(&resolved).all_pass_aaa);
    assert_eq!(theme_pack_slug("Aurora Cyan / Night"), "aurora-cyan-night");
    assert_eq!(theme_pack_slug("../../../etc"), "etc");
    assert_eq!(theme_pack_slug("中文主题"), "custom-theme");
}

#[test]
fn theme_pack_rejects_adversarial_inputs_and_symlinks() {
    let mut bad = ThemePack {
        seed_hex: "#12zz56".to_string(),
        ..Default::default()
    };
    assert!(matches!(
        validate_theme_pack(&bad),
        Err(ThemePackError::InvalidColor(_))
    ));

    bad = ThemePack::default();
    bad.glass_opacity = f32::NAN;
    assert!(matches!(
        validate_theme_pack(&bad),
        Err(ThemePackError::InvalidField {
            field: "glass_opacity",
            ..
        })
    ));

    bad = ThemePack::default();
    bad.font_scale = 2.0;
    assert!(matches!(
        validate_theme_pack(&bad),
        Err(ThemePackError::InvalidField {
            field: "font_scale",
            ..
        })
    ));

    bad = ThemePack::default();
    bad.hue_nudge_deg = Some(45.0);
    assert!(matches!(
        validate_theme_pack(&bad),
        Err(ThemePackError::InvalidField {
            field: "hue_nudge_deg",
            ..
        })
    ));

    bad = ThemePack::default();
    bad.chroma_scale = Some(0.2);
    assert!(matches!(
        validate_theme_pack(&bad),
        Err(ThemePackError::InvalidField {
            field: "chroma_scale",
            ..
        })
    ));

    bad = ThemePack::default();
    bad.name = "Bad\nName".to_string();
    assert!(matches!(
        validate_theme_pack(&bad),
        Err(ThemePackError::InvalidField { field: "name", .. })
    ));

    bad = ThemePack::default();
    bad.schema_version = "v99".to_string();
    assert!(matches!(
        validate_theme_pack(&bad),
        Err(ThemePackError::UnsupportedSchema(_))
    ));

    let huge = " ".repeat(MAX_THEME_PACK_BYTES + 1);
    assert!(matches!(
        decode_theme_pack_json(&huge),
        Err(ThemePackError::Oversized { .. })
    ));

    let nan_json = encode_theme_pack_json(&ThemePack::default())
        .unwrap()
        .replace("0.850", "NaN")
        .replace("0.880", "NaN");
    assert!(decode_theme_pack_json(&nan_json).is_err());

    // Symlink rejection + snapshot backup test.
    let dir = env::temp_dir().join(format!(
        "niridesk-theme-pack-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let real = dir.join("real.ndtheme");
    let link = dir.join("link.ndtheme");
    export_theme_pack(&ThemePack::default(), &real).unwrap();
    assert!(import_theme_pack(&real).is_ok());

    let snap = snapshot_before_apply(&dir, &ThemePack::default()).unwrap();
    assert!(snap.is_file());

    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(matches!(
        import_theme_pack(&link),
        Err(ThemePackError::SymlinkRejected(_))
    ));
    assert!(matches!(
        export_theme_pack(&ThemePack::default(), &link),
        Err(ThemePackError::SymlinkRejected(_))
    ));
    let _ = fs::remove_dir_all(&dir);
}
