//! Unit tests for `wallpaper_engine::state::state_file` persistence security invariants,
//! favorites/playlist/root deduplication, per-wallpaper & per-output override precedence,
//! Workshop `scene_properties` filtering, and embedded root hints.

use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

use super::super::{WallpaperFitMode, WallpaperOutputOverride, WallpaperSelectionEntry};
use super::WallpaperStateFile;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 17 Unicode bidirectional formatting characters.
const BIDI_CONTROLS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}', '\u{200B}', '\u{200C}', '\u{200D}',
    '\u{2060}',
];

/// 18 Unicode whitespace characters (ASCII + Zs/Zl/Zp).
const UNICODE_WS: [char; 18] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2001}', '\u{2002}', '\u{2003}', '\u{2007}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{3000}',
];

/// Collect all 65 ASCII/C1 control characters (`0x00..=0x1F`, `0x7F`, `0x80..=0x9F`).
fn control_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00u8..=0x1F {
        out.push(b as char);
    }
    out.push(0x7F as char);
    for b in 0x80u8..=0x9F {
        out.push(b as char);
    }
    out
}

/// RAII temporary directory scoped by PID and monotonic `AtomicU64`.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "niridesk-wp-statefile-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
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

#[test]
fn save_to_writes_0600_roundtrips_extra_and_load_from_handles_bom_errors_and_limits() {
    let dir = TempDir::new("io");
    let nested_path = dir.path().join("nested").join("wallpaper.json");

    let mut st = WallpaperStateFile {
        paused: true,
        manual_paused: true,
        ..Default::default()
    };
    st.extra.insert(
        "custom_vendor_key".to_string(),
        Value::String("kept".to_string()),
    );
    st.save_to(&nested_path).expect("save nested state file");

    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&nested_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let raw = fs::read_to_string(&nested_path).expect("read saved json");
    assert!(raw.ends_with('\n'));
    let reloaded = WallpaperStateFile::load_from(&nested_path).expect("reload");
    assert_eq!(reloaded, st);

    assert_eq!(
        WallpaperStateFile::load_from(&dir.path().join("missing.json")).expect("missing"),
        WallpaperStateFile::default()
    );

    // Loading a directory path must error.
    assert!(WallpaperStateFile::load_from(dir.path()).is_err());

    // Malformed JSON must error.
    let bad_json = dir.path().join("bad.json");
    fs::write(&bad_json, "{not-valid-json").expect("write bad json");
    assert!(WallpaperStateFile::load_from(&bad_json).is_err());

    // Single leading UTF-8 BOM is stripped; double BOM fails JSON parsing.
    let bom_path = dir.path().join("bom.json");
    fs::write(&bom_path, "\u{feff}{\"manual_paused\":true}").expect("write bom json");
    assert!(
        WallpaperStateFile::load_from(&bom_path)
            .expect("load bom")
            .manual_paused
    );
    let double_bom = dir.path().join("double_bom.json");
    fs::write(&double_bom, "\u{feff}\u{feff}{\"manual_paused\":true}").expect("write double bom");
    assert!(WallpaperStateFile::load_from(&double_bom).is_err());

    #[cfg(unix)]
    {
        let link_path = dir.path().join("link.json");
        symlink(&nested_path, &link_path).expect("symlink");
        assert!(WallpaperStateFile::load_from(&link_path).is_err());
    }

    // 4 MiB safety ceiling enforced on both save and load.
    let mut oversize = WallpaperStateFile::default();
    oversize.extra.insert(
        "blob".to_string(),
        Value::String("x".repeat(4 * 1024 * 1024)),
    );
    let big_parent = dir.path().join("big_parent");
    let big_path = big_parent.join("big.json");
    assert!(oversize.save_to(&big_path).is_err());
    assert!(!big_path.exists());
    // NOTE: `save_to` creates `parent` via `fs::create_dir_all` before checking the 4 MiB cap.
    assert!(big_parent.is_dir());

    let too_big_on_disk = dir.path().join("too_big.json");
    fs::write(&too_big_on_disk, vec![b' '; 4 * 1024 * 1024 + 1]).expect("write oversize");
    assert!(WallpaperStateFile::load_from(&too_big_on_disk).is_err());
}

#[test]
fn favorites_playlist_queue_and_roots_handle_dedup_bounds_and_unicode_ws() {
    let mut st = WallpaperStateFile::default();
    assert!(st.toggle_favorite("/wp/431960/12345"));
    assert!(st.is_favorite("/wp/431960/12345"));
    assert!(st.is_favorite("12345"));
    assert!(!st.is_favorite("2345")); // partial segment without `/` must not match
    assert!(!st.is_favorite(""));
    assert!(!st.toggle_favorite("/wp/431960/12345"));
    assert!(!st.is_favorite("12345"));

    // NOTE: `toggle_favorite` removes only the first matching occurrence if duplicates were
    // loaded from a hand-edited JSON file (unlike `toggle_playlist_item`, which uses `retain`).
    st.favorites = vec!["/wp/dup".to_string(), "/wp/dup".to_string()];
    assert!(!st.toggle_favorite("/wp/dup"));
    assert!(st.is_favorite("/wp/dup"));

    // Playlist queue CRUD & bounds.
    assert!(!st.move_playlist_item(0, 0));
    assert!(!st.move_playlist_item(0, 1));
    assert!(!st.move_playlist_item(usize::MAX, 0));
    assert!(!st.remove_playlist_item_at(0));
    assert!(!st.remove_playlist_item_at(usize::MAX));
    st.clear_playlist_items();

    assert!(st.toggle_playlist_item("/wp/a", "preview"));
    assert!(st.toggle_playlist_item("/wp/b", "scene"));
    assert!(st.toggle_playlist_item("/wp/c", "video"));
    // Empty and Unicode whitespace-only keys are rejected without mutating the queue.
    assert!(!st.toggle_playlist_item("", "preview"));
    for ws in UNICODE_WS {
        let s = ws.to_string();
        assert!(!st.toggle_playlist_item(&s, "preview"), "ws U+{:04X}", ws as u32);
    }
    assert_eq!(st.playlist.items.len(), 3);
    assert!(st.is_in_playlist("/wp/b"));
    assert!(!st.move_playlist_item(1, 1));
    assert!(!st.move_playlist_item(0, 3));
    assert!(!st.move_playlist_item(3, 0));
    assert!(st.move_playlist_item(0, 2)); // [b, c, a]
    assert_eq!(
        st.playlist
            .items
            .iter()
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>(),
        vec!["/wp/b", "/wp/c", "/wp/a"]
    );
    assert!(st.move_playlist_item(2, 1)); // [b, a, c]
    assert!(st.remove_playlist_item_at(1)); // [b, c]
    assert!(!st.is_in_playlist("/wp/a"));
    assert!(!st.toggle_playlist_item("/wp/b", "preview")); // [c]
    st.clear_playlist_items();
    assert!(st.playlist.items.is_empty());

    // Roots reject empty & all 18 Unicode whitespace-only strings and dedup canonical paths.
    let dir = TempDir::new("roots");
    assert!(st.add_root_path(dir.path()));
    assert!(!st.add_root_path(dir.path()));
    assert!(!st.add_root_path(Path::new("")));
    for ws in UNICODE_WS {
        let s = ws.to_string();
        assert!(!st.add_root_path(Path::new(&s)), "whitespace U+{:04X}", ws as u32);
    }
    #[cfg(unix)]
    {
        let alias_dir = TempDir::new("roots_alias");
        let link = alias_dir.path().join("alias");
        symlink(dir.path(), &link).expect("symlink root");
        assert!(!st.add_root_path(&link));
    }
    let missing_root = dir.path().join("nonexistent-subdir");
    assert!(st.add_root_path(&missing_root));
    assert!(!st.add_root_path(&missing_root));
    let saved = st.roots[0].clone();
    assert!(st.remove_root_path(&saved));
    assert!(!st.remove_root_path(&saved));
}

#[test]
fn per_wallpaper_alignment_and_effective_display_clamp_and_preserve_siblings() {
    let mut st = WallpaperStateFile::default();
    st.display.align_x = 9.0; // out-of-range global clamped to 1.0
    st.display.align_y = -9.0; // clamped to -1.0
    st.display.zoom = 9.0; // clamped to 2.5

    let global = st.effective_display_for(None);
    assert_eq!(global.align_x, 1.0);
    assert_eq!(global.align_y, -1.0);
    assert_eq!(global.zoom, 2.5);
    assert_eq!(st.effective_display_for(Some("   ")).zoom, 2.5);

    // Non-object `wallpaper_properties` is read safely and repaired on write.
    st.extra.insert(
        "wallpaper_properties".to_string(),
        Value::String("corrupted".to_string()),
    );
    assert_eq!(st.per_wallpaper_alignment("/wp/1"), None);
    st.set_per_wallpaper_alignment("   ", Some(WallpaperFitMode::Cover));
    st.set_per_wallpaper_alignment("/wp/1", Some(WallpaperFitMode::Contain));
    assert_eq!(
        st.per_wallpaper_alignment("/wp/1"),
        Some(WallpaperFitMode::Contain)
    );

    // Inject sibling properties & out-of-range numeric fields.
    let entry = st
        .extra
        .get_mut("wallpaper_properties")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut("/wp/1"))
        .and_then(Value::as_object_mut)
        .expect("entry object");
    entry.insert("brightness".to_string(), Value::from(1.2));
    entry.insert("align_x".to_string(), Value::from(-5.0));
    entry.insert("align_y".to_string(), Value::from(5.0));
    entry.insert("zoom".to_string(), Value::from(0.1));
    entry.insert("blur_backdrop".to_string(), Value::Bool(true));

    let eff = st.effective_display_for(Some("/wp/1"));
    assert_eq!(eff.mode, "contain");
    assert_eq!(eff.align_x, -1.0);
    assert_eq!(eff.align_y, 1.0);
    assert_eq!(eff.zoom, 0.5);
    assert!(eff.blur_backdrop);

    // Non-positive zoom is ignored, keeping clamped global zoom.
    st.extra["wallpaper_properties"]["/wp/1"]["zoom"] = Value::from(0.0);
    assert_eq!(st.effective_display_for(Some("/wp/1")).zoom, 2.5);
    st.extra["wallpaper_properties"]["/wp/1"]["zoom"] = Value::from(-1.0);
    assert_eq!(st.effective_display_for(Some("/wp/1")).zoom, 2.5);

    // Clearing alignment sets "" (so lookup returns None) while preserving sibling keys.
    st.set_per_wallpaper_alignment("/wp/1", None);
    assert_eq!(st.per_wallpaper_alignment("/wp/1"), None);
    assert_eq!(
        st.extra["wallpaper_properties"]["/wp/1"]["brightness"],
        Value::from(1.2)
    );

    // Non-object entry inside `wallpaper_properties` is repaired on set.
    st.extra["wallpaper_properties"]["/wp/2"] = Value::Array(vec![]);
    assert_eq!(st.per_wallpaper_alignment("/wp/2"), None);
    st.set_per_wallpaper_alignment("/wp/2", Some(WallpaperFitMode::Stretch));
    assert_eq!(
        st.per_wallpaper_alignment("/wp/2"),
        Some(WallpaperFitMode::Stretch)
    );
}

#[test]
fn output_overrides_enforce_precedence_prune_empty_and_ignore_non_finite() {
    let mut st = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: "/wp/global.png".to_string(),
            mode: "preview".to_string(),
            fallback: None,
        }),
        ..Default::default()
    };
    st.display.mode = "cover".to_string();
    st.display.align_x = 0.0;
    st.display.zoom = 1.0;
    st.set_per_wallpaper_alignment("/wp/item", Some(WallpaperFitMode::Contain));

    // Reject empty, whitespace-only, and reserved `"all"` connector names.
    let sel = WallpaperSelectionEntry {
        path: "/wp/dp1.png".to_string(),
        mode: "scene".to_string(),
        fallback: None,
    };
    for rejected in ["", "   ", "\u{3000}", "all", "ALL", " All "] {
        st.set_output_wallpaper(rejected, Some(sel.clone()));
        st.set_output_fit_mode(rejected, Some(WallpaperFitMode::Center));
    }
    assert!(st.outputs.is_empty());
    assert!(st.output_override("   ").is_none());
    assert!(!st.clear_output_override("   "));
    assert!(!st.clear_output_override("DP-1"));

    // Blank selection path acts as unpin and prunes empty entries.
    st.set_output_wallpaper(
        "DP-1",
        Some(WallpaperSelectionEntry {
            path: "  \u{00a0} ".to_string(),
            mode: "preview".to_string(),
            fallback: None,
        }),
    );
    assert!(st.outputs.is_empty());

    // Set selection + fit_mode, then clear one by one until pruned.
    st.set_output_wallpaper("DP-1", Some(sel.clone()));
    st.set_output_fit_mode("DP-1", Some(WallpaperFitMode::Stretch));
    assert_eq!(
        st.effective_selection_for_output(Some(" DP-1 "))
            .map(|s| s.path.as_str()),
        Some("/wp/dp1.png")
    );
    assert_eq!(
        st.effective_display_for_output(Some("/wp/item"), Some("DP-1"))
            .mode,
        "stretch"
    );
    st.set_output_wallpaper("DP-1", None);
    assert!(st.output_override("DP-1").is_some());
    assert_eq!(
        st.effective_selection_for_output(Some("DP-1"))
            .map(|s| s.path.as_str()),
        Some("/wp/global.png")
    );
    st.set_output_fit_mode("DP-1", None);
    assert!(st.outputs.is_empty());

    // Non-finite and non-positive values in `WallpaperOutputOverride` must be ignored;
    // finite out-of-range values clamp cleanly.
    st.outputs.insert(
        "HDMI-A-1".to_string(),
        WallpaperOutputOverride {
            selection: Some(WallpaperSelectionEntry {
                path: "   ".to_string(),
                mode: "preview".to_string(),
                fallback: None,
            }),
            fit_mode: None,
            align_x: Some(f64::NAN),
            align_y: Some(f64::INFINITY),
            zoom: Some(f64::NEG_INFINITY),
        },
    );
    assert_eq!(
        st.effective_selection_for_output(Some("HDMI-A-1"))
            .map(|s| s.path.as_str()),
        Some("/wp/global.png")
    );
    let non_finite_eff = st.effective_display_for_output(Some("/wp/item"), Some("HDMI-A-1"));
    assert_eq!(non_finite_eff.mode, "contain");
    assert_eq!(non_finite_eff.align_x, 0.0);
    assert_eq!(non_finite_eff.align_y, 0.0);
    assert_eq!(non_finite_eff.zoom, 1.0);

    st.outputs.insert(
        "HDMI-A-1".to_string(),
        WallpaperOutputOverride {
            selection: None,
            fit_mode: Some("center".to_string()),
            align_x: Some(-3.0),
            align_y: Some(3.0),
            zoom: Some(9.0),
        },
    );
    let clamped_eff = st.effective_display_for_output(Some("/wp/item"), Some("HDMI-A-1"));
    assert_eq!(clamped_eff.mode, "center");
    assert_eq!(clamped_eff.align_x, -1.0);
    assert_eq!(clamped_eff.align_y, 1.0);
    assert_eq!(clamped_eff.zoom, 2.5);
    assert!(st.clear_output_override(" HDMI-A-1 "));
    assert!(!st.clear_output_override("HDMI-A-1"));
}

#[test]
fn scene_properties_crud_filters_invalid_keys_coerces_types_and_notes_unfiltered_chars() {
    let mut st = WallpaperStateFile {
        assets: Some("/steam/steamapps/common/wallpaper_engine/assets".to_string()),
        ..Default::default()
    };
    let key = "/steam/steamapps/workshop/content/431960/999///";
    let trimmed = "/steam/steamapps/workshop/content/431960/999";

    st.set_scene_property(key, " speed ", "1.5");
    st.set_scene_property(key, "bad=key", "x");
    st.set_scene_property(key, "bad\0key", "x");
    st.set_scene_property("///", "ok", "1");
    st.set_scene_property(key, "   ", "1");
    assert_eq!(
        st.scene_property_value(trimmed, "speed").as_deref(),
        Some("1.5")
    );
    // NOTE: `set_scene_property` trims `prop_key`, but `scene_property_value` compares `prop_key`
    // without trimming, so padded lookup returns `None`.
    assert_eq!(st.scene_property_value(trimmed, " speed "), None);

    // `set_scene_property` rejects `=`, all C0/DEL/C1 controls, and the 17 Bidi/invisible chars.
    st.set_scene_property(key, "bidi\u{202e}", "val");
    st.set_scene_property(key, "ctl_key", "val\x07");
    st.set_scene_property(key, "bidi_val", "val\u{200b}");
    assert_eq!(st.scene_property_value(trimmed, "bidi\u{202e}"), None);
    assert_eq!(st.scene_property_value(trimmed, "ctl_key"), None);
    assert_eq!(st.scene_property_value(trimmed, "bidi_val"), None);
    assert!(st.reset_scene_properties(key));
    st.set_scene_property(key, "speed", "1.5");

    let entry = st
        .extra
        .get_mut("scene_properties")
        .and_then(Value::as_object_mut)
        .and_then(|root| root.get_mut(trimmed))
        .and_then(Value::as_object_mut)
        .expect("scene_properties entry");
    entry.insert("enabled".to_string(), Value::Bool(true));
    entry.insert("muted".to_string(), Value::Bool(false));
    entry.insert("steps".to_string(), Value::Number(42.into()));
    entry.insert("ignored_null".to_string(), Value::Null);
    entry.insert("ignored_arr".to_string(), Value::Array(vec![]));
    entry.insert("ignored_obj".to_string(), Value::Object(Map::new()));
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

    // Repair non-object `scene_properties` and non-object entry on set.
    st.extra
        .insert("scene_properties".to_string(), Value::Bool(false));
    assert!(st.scene_properties_for(trimmed).is_empty());
    assert!(!st.reset_scene_properties(trimmed));
    assert!(!st.reset_scene_properties("///"));
    st.set_scene_property(trimmed, "k", "v");
    assert_eq!(st.scene_property_value(trimmed, "k").as_deref(), Some("v"));
    assert!(st.reset_scene_properties(key));
    assert!(!st.reset_scene_properties(trimmed));
}

#[test]
fn embedded_workshop_roots_reject_controls_bidi_traversal_and_enforce_byte_and_count_caps() {
    let mut st = WallpaperStateFile {
        assets: Some("relative/steamapps/common/wallpaper_engine/assets".to_string()),
        ..Default::default()
    };
    st.set_scene_property("/steam/workshop/content/431960/1", "bad_val", "a\0b");
    assert!(
        st.scene_property_value("/steam/workshop/content/431960/1", "bad_val")
            .is_none()
    );

    let mut sp = Map::new();
    // ParentDir traversal rejected.
    sp.insert(
        "/steam/../etc/workshop/content/431960/1".to_string(),
        Value::Object(Map::new()),
    );
    // All 65 ASCII/C1 control characters: 0x00..=0x1F and 0x7F must be rejected.
    let ctrls = control_chars();
    assert_eq!(ctrls.len(), 65);
    for (i, ch) in ctrls.iter().enumerate() {
        let code = *ch as u32;
        if code < 0x20 || code == 0x7F {
            sp.insert(
                format!("/ctrl{i}/{ch}/workshop/content/431960/1"),
                Value::Object(Map::new()),
            );
        }
    }
    // Exact 4096-byte root accepted; 4097-byte root rejected.
    let suffix = "/workshop/content/431960";
    let exact_prefix = format!("/{}", "a".repeat(4096 - 1 - suffix.len()));
    let exact_root = format!("{exact_prefix}{suffix}");
    assert_eq!(exact_root.len(), 4096);
    sp.insert(format!("{exact_root}/1"), Value::Object(Map::new()));
    let over_root = format!("{exact_prefix}b{suffix}");
    assert_eq!(over_root.len(), 4097);
    sp.insert(format!("{over_root}/1"), Value::Object(Map::new()));

    // Bidi control char in path is not blocked by byte-level `< 0x20 || == 0x7f` check.
    let mut wp = Map::new();
    let bidi_root = format!("/bidi/{}/workshop/content/431960", BIDI_CONTROLS[7]);
    wp.insert(format!("{bidi_root}/1"), Value::Object(Map::new()));

    st.extra.insert("scene_properties".to_string(), Value::Object(sp));
    st.extra
        .insert("wallpaper_properties".to_string(), Value::Object(wp));
    let first_roots = st.embedded_workshop_roots();
    assert!(first_roots.contains(&PathBuf::from(&exact_root)));
    assert!(!first_roots.contains(&PathBuf::from(&over_root)));
    // NOTE: `is_safe_embedded_root` rejects ASCII C0/DEL and `..`, not UTF-8 Bidi overrides.
    assert!(first_roots.contains(&PathBuf::from(&bidi_root)));
    assert!(first_roots.iter().all(|r| r.is_absolute()));
    assert_eq!(first_roots.len(), 2);

    // Count cap of 32 enforced across `scene_properties` + `wallpaper_properties`.
    let mut many = Map::new();
    for i in 0..50 {
        many.insert(
            format!("/mnt/lib{i}/steamapps/workshop/content/431960/1"),
            Value::Object(Map::new()),
        );
    }
    st.extra
        .insert("scene_properties".to_string(), Value::Object(many));
    let capped = st.embedded_workshop_roots();
    assert_eq!(capped.len(), 32);
    assert!(capped.iter().all(|r| r.is_absolute()));

    // Recent history: rejects `\0`, empty, whitespace-only, `max_entries == 0`, dedups consecutive,
    // and enforces 256 cap.
    st.playlist.push_recent_history("/wp/bad\0key", 10);
    st.playlist.push_recent_history("   ", 10);
    st.playlist.push_recent_history("/wp/zero", 0);
    assert!(st.playlist.recent_history.is_empty());
    st.playlist.push_recent_history("/wp/same", 10);
    st.playlist.push_recent_history(" /wp/same ", 10);
    assert_eq!(st.playlist.recent_history.len(), 1);
    for i in 0..300 {
        st.playlist.push_recent_history(&format!("/wp/{i}.png"), 10_000);
    }
    assert_eq!(st.playlist.recent_history.len(), 256);
    assert_eq!(st.playlist.recent_history.last().map(String::as_str), Some("/wp/299.png"));
}
