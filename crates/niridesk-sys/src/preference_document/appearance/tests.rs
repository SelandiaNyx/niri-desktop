//! Synthetic appearance roots only. No daemon, GPU or account settings.
use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use serde_json::json;
use std::fs;

#[test]
fn only_explicit_deltas_change_and_undo_restores_exact_bytes() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.join("appearance.json");
    let text = "{\r\n \"future\":1e999, \"icon_theme\" : \"manual\", \"opacity\":0.900,\r\n \"rail_show_telemetry\":true }";
    fs::write(&path, text).unwrap();
    let original = AppearanceDocument::open_in(&dir).unwrap();
    let before = original.values().clone();
    let mut next = before.clone();
    next.rail_show_telemetry = false;
    next.audio_overamp = true;
    let saved = original.save_projection(&before, &next).unwrap();
    assert_ne!(original.revision(), saved.revision());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        text.replace("true", "false")
    );
    assert_eq!(saved.values().icon_theme.as_deref(), Some("manual"));
    assert!(!saved.values().audio_overamp);
    let reload = AppearanceDocument::open_in(&dir).unwrap();
    assert_eq!(reload.revision(), saved.revision());
    assert_eq!(reload.undo_preview().unwrap(), &before);
    reload.undo().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), text);
    assert!(saved.undo().is_err());
    assert!(original.check_current().is_err());
}

#[test]
fn refuse_conflicting_edits_and_cross_group_undo_preserving_prior_receipts() {
    let root = SocketWorkspace::new().unwrap();
    let dir = root.join("state/niridesk");
    let original = AppearanceDocument::open_in(&dir).unwrap();
    assert!(!dir.exists());
    let yes = json!(true);
    let no = json!(false);
    let saved = original
        .compare_fields(&[("reduced_motion", &no, &yes)])
        .unwrap();
    let noop = saved
        .compare_fields(&[("reduced_motion", &no, &yes)])
        .unwrap();
    assert_eq!(noop.revision(), saved.revision());
    assert!(noop.undo_preview().is_some());
    let other = saved
        .compare_fields(&[("audio_overamp", &no, &yes)])
        .unwrap();
    assert!(other.undo_preview().is_none());
    assert!(other.undo().is_err());
    assert!(saved.undo().is_err());
    assert!(
        saved
            .compare_fields(&[("reduced_motion", &yes, &no)])
            .is_err()
    );
    let current = AppearanceDocument::open_in(&dir).unwrap();
    assert_eq!(other.revision(), current.revision());
    assert!(current.values().audio_overamp && current.values().reduced_motion);
}

#[test]
fn invalid_keys_and_stale_inputs_never_create_history() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.join("appearance.json");
    let text = r#"{"preset":"manual","font_scale":1.25}"#;
    fs::write(&path, text).unwrap();
    let current = AppearanceDocument::open_in(&dir).unwrap();
    let old = json!("manual");
    let value = json!("other");
    for changes in [
        vec![("future", &old, &value)],
        vec![("preset", &old, &value), ("preset", &old, &value)],
        vec![("preset", &json!("stale"), &value)],
        vec![("preset", &old, &json!("bad\nname"))],
        vec![("font_scale", &json!(1.25), &json!(1.5))],
        vec![("icon_theme", &Value::Null, &json!("../bad"))],
    ] {
        assert!(current.compare_fields(&changes).is_err());
    }
    for hidden in ['\u{200b}', '\u{2060}', '\u{feff}', '\u{202d}', '\u{061c}'] {
        let next = json!(format!("pa{hidden}lette"));
        assert!(current.compare_fields(&[("preset", &old, &next)]).is_err());
        assert!(!verify_strings(&json!(["warm", next])));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    assert!(!dir.join("preference-history").exists());
    let tmp = dir.join("replacement");
    fs::write(&tmp, text).unwrap();
    fs::rename(tmp, path).unwrap();
    let later = AppearanceDocument::open_in(&dir).unwrap();
    assert_ne!(current.revision(), later.revision());
    assert!(current.compare_fields(&[]).is_err());
}

#[test]
fn font_and_icon_edits_keep_palette_and_support_undo() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join("appearance.json");
    let text = r#"{"preset":"manual","icon_theme":"Ocean","font":"San Serif","font_size":11.25}"#;
    fs::write(&path, text).unwrap();
    let doc = AppearanceDocument::open_in(&root).unwrap();
    let mut next = doc.values().clone();
    next.font = "Noto Sans CJK SC".into();
    next.font_size = 12.;
    next.icon_theme = Some("Ocean-Bright".into());
    let after = doc.save_projection(doc.values(), &next).unwrap();
    assert_eq!(after.values(), &next);
    assert_eq!(after.undo_preview(), Some(doc.values()));
    after.undo().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), text);
}

#[test]
fn solar_and_legacy_shortcuts_only_patch_reviewed_keys() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.join("appearance.json");
    let original = r##"{"color_mode" : "dark","font_scale":1.15,"opacity":0.9200,
"dynamic_seeds":["#001122","#445566"],"extension":{"value":1e2000}}"##;
    fs::write(&path, original).unwrap();
    let doc = AppearanceDocument::open_in(&dir).unwrap();
    let light = doc
        .compare_fields(&[("color_mode", &json!("dark"), &json!("light"))])
        .unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        original.replace("\"dark\"", "\"light\"")
    );
    let mut next = light.values().clone();
    next.mono_size = 48.;
    next.font_scale = 1.2;
    let fonts = light.save_projection(light.values(), &next).unwrap();
    assert_eq!(fonts.values(), &next);
    assert!(
        doc.compare_fields(&[("color_mode", &json!("dark"), &json!("light"))])
            .is_err()
    );
    let restored = fonts.undo().unwrap();
    assert_eq!(restored.values(), light.values());
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        original.replace("\"dark\"", "\"light\"")
    );
}

#[test]
fn field_undo_requires_all_and_only_the_reviewed_visual_keys() {
    let dir = SocketWorkspace::new().unwrap();
    let first = AppearanceDocument::open_in(&dir).unwrap();
    let initial = first.values();
    let mut next = initial.clone();
    next.font = "Demo Sans".to_owned();
    next.font_size = 17.0;
    let saved = first.save_projection(initial, &next).unwrap();
    assert_eq!(saved.undo_fields(&["font", "font_size"]), Some(initial));
    for keys in [
        &[][..],
        &["font"],
        &["icon_theme"],
        &["audio_overamp", "font", "font_size"],
        &["unknown", "font", "font_size"],
    ] {
        assert_eq!(saved.undo_fields(keys), None);
    }
    let mut mixed = next.clone();
    mixed.font = "Other Sans".to_owned();
    mixed.reduced_motion = !next.reduced_motion;
    let saved = saved.save_projection(&next, &mixed).unwrap();
    assert!(saved.undo_fields(&["font", "font_size"]).is_none());
    assert!(saved.undo_fields(&["reduced_motion"]).is_none());
    assert_eq!(saved.undo_preview(), Some(&next));
}
