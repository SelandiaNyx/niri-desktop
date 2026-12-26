//! Unit tests for `wallpaper_engine::state::state_file` persistence security invariants,
//! favorites/root deduplication, Workshop `scene_properties` filtering, and embedded root hints.

use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::WallpaperStateFile;

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = env::temp_dir().join(format!(
        "niridesk-wp-statefile-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn save_to_writes_0600_load_from_strips_bom_and_rejects_oversize_or_symlink() {
    let dir = unique_temp_dir("io");
    let path = dir.join("wallpaper.json");

    let st = WallpaperStateFile {
        paused: true,
        ..Default::default()
    };
    st.save_to(&path).unwrap();

    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    assert_eq!(
        WallpaperStateFile::load_from(&dir.join("missing.json")).unwrap(),
        WallpaperStateFile::default()
    );

    let bom_path = dir.join("bom.json");
    fs::write(&bom_path, "\u{feff}{\"manual_paused\":true}").unwrap();
    assert!(WallpaperStateFile::load_from(&bom_path).unwrap().manual_paused);

    #[cfg(unix)]
    {
        let link_path = dir.join("link.json");
        symlink(&path, &link_path).unwrap();
        assert!(WallpaperStateFile::load_from(&link_path).is_err());
    }

    let mut oversize = WallpaperStateFile::default();
    oversize.extra.insert(
        "blob".to_string(),
        Value::String("x".repeat(4 * 1024 * 1024)),
    );
    assert!(oversize.save_to(&dir.join("big.json")).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn favorites_and_roots_deduplicate_cleanly() {
    let mut st = WallpaperStateFile::default();
    assert!(st.toggle_favorite("/wp/431960/12345"));
    assert!(st.is_favorite("/wp/431960/12345"));
    assert!(st.is_favorite("12345"));
    assert!(!st.is_favorite(""));
    assert!(!st.toggle_favorite("/wp/431960/12345"));
    assert!(!st.is_favorite("12345"));

    let dir = unique_temp_dir("roots");
    assert!(st.add_root_path(&dir));
    assert!(!st.add_root_path(&dir));
    assert!(!st.add_root_path(Path::new("   ")));
    let saved = st.roots[0].clone();
    assert!(st.remove_root_path(&saved));
    assert!(!st.remove_root_path(&saved));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn scene_properties_crud_filters_invalid_keys_coerces_types_and_extracts_roots() {
    let mut st = WallpaperStateFile {
        assets: Some("/steam/steamapps/common/wallpaper_engine/assets".to_string()),
        ..Default::default()
    };
    let key = "/steam/steamapps/workshop/content/431960/999/";
    let trimmed = "/steam/steamapps/workshop/content/431960/999";

    st.set_scene_property(key, "speed", "1.5");
    st.set_scene_property(key, "bad=key", "x");
    st.set_scene_property(key, "bad\0key", "x");
    assert_eq!(
        st.scene_property_value(trimmed, "speed").as_deref(),
        Some("1.5")
    );

    let entry = st
        .extra
        .get_mut("scene_properties")
        .and_then(Value::as_object_mut)
        .and_then(|root| root.get_mut(trimmed))
        .and_then(Value::as_object_mut)
        .unwrap();
    entry.insert("enabled".to_string(), Value::Bool(true));
    entry.insert("muted".to_string(), Value::Bool(false));
    entry.insert("steps".to_string(), Value::Number(42.into()));
    entry.insert("ignored_null".to_string(), Value::Null);
    entry.insert("ignored_nul".to_string(), Value::String("a\0b".to_string()));

    assert_eq!(
        st.scene_properties_for(key),
        vec![
            ("enabled".to_string(), "1".to_string()),
            ("muted".to_string(), "0".to_string()),
            ("speed".to_string(), "1.5".to_string()),
            ("steps".to_string(), "42".to_string()),
        ]
    );

    assert_eq!(
        st.embedded_workshop_roots(),
        vec![
            PathBuf::from("/steam/steamapps/workshop/content/431960"),
            PathBuf::from("/steam/steamapps/common/wallpaper_engine/projects/myprojects"),
        ]
    );

    assert!(st.reset_scene_properties(key));
    assert!(!st.reset_scene_properties(trimmed));
}

#[test]
fn scene_props_reject_nul_and_embedded_roots_enforce_traversal_and_count_caps() {
    let mut st = WallpaperStateFile {
        assets: Some("relative/steamapps/common/wallpaper_engine/assets".to_string()),
        ..Default::default()
    };
    st.set_scene_property("/steam/workshop/content/431960/1", "bad_val", "a\0b");
    assert!(
        st.scene_property_value("/steam/workshop/content/431960/1", "bad_val")
            .is_none()
    );

    let mut sp = serde_json::Map::new();
    sp.insert(
        "/steam/../etc/workshop/content/431960/1".to_string(),
        Value::Object(serde_json::Map::new()),
    );
    sp.insert(
        "/steam/bad\x07/workshop/content/431960/2".to_string(),
        Value::Object(serde_json::Map::new()),
    );
    for i in 0..50 {
        sp.insert(
            format!("/mnt/lib{i}/steamapps/workshop/content/431960/1"),
            Value::Object(serde_json::Map::new()),
        );
    }
    st.extra.insert("scene_properties".to_string(), Value::Object(sp));
    let roots = st.embedded_workshop_roots();
    assert_eq!(roots.len(), 32);
    assert!(roots.iter().all(|r| r.is_absolute()));

    st.playlist.push_recent_history("/wp/bad\0key", 10);
    assert!(st.playlist.recent_history.is_empty());
    for i in 0..300 {
        st.playlist.push_recent_history(&format!("/wp/{i}.png"), 10_000);
    }
    assert_eq!(st.playlist.recent_history.len(), 256);
}
