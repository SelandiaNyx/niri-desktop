//! Unit tests for `wallpaper_engine::state` fit-mode math, display sanitizers, models,
//! per-output overrides, playlist ops, scene properties, and bounded persistence.

use std::env;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::*;

static SEQ: AtomicU64 = AtomicU64::new(1);

const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{FEFF}',
    '\u{2060}',
];

const UNICODE_WS_CHARS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    (0u8..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u8..=0x9F)
        .map(char::from)
        .collect()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = env::temp_dir().join(format!(
            "niridesk-wp-state-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn fit_mode_parse_roundtrip_aliases_and_lwe_scaling() {
    for mode in WallpaperFitMode::ALL {
        assert_eq!(WallpaperFitMode::parse(mode.as_str()), mode);
        assert_eq!(
            WallpaperFitMode::parse(&format!("  {}  ", mode.as_str().to_ascii_uppercase())),
            mode
        );
    }

    for (raw, expected) in [
        ("", WallpaperFitMode::Auto),
        ("smart", WallpaperFitMode::Auto),
        ("adaptive", WallpaperFitMode::Auto),
        ("fill", WallpaperFitMode::Cover),
        ("crop", WallpaperFitMode::Cover),
        ("fit", WallpaperFitMode::Contain),
        ("letterbox", WallpaperFitMode::Contain),
        ("inside", WallpaperFitMode::Contain),
        ("fill-stretch", WallpaperFitMode::Stretch),
        ("fill_stretch", WallpaperFitMode::Stretch),
        ("distort", WallpaperFitMode::Stretch),
        ("original", WallpaperFitMode::Center),
        ("original_center", WallpaperFitMode::Center),
        ("none", WallpaperFitMode::Center),
        ("unscaled", WallpaperFitMode::Center),
        ("unknown-mode", WallpaperFitMode::Auto),
    ] {
        assert_eq!(WallpaperFitMode::parse(raw), expected, "raw={raw:?}");
    }

    assert_eq!(WallpaperFitMode::Auto.as_lwe_scaling(), "fill");
    assert_eq!(WallpaperFitMode::Cover.as_lwe_scaling(), "fill");
    assert_eq!(WallpaperFitMode::Contain.as_lwe_scaling(), "fit");
    assert_eq!(WallpaperFitMode::Center.as_lwe_scaling(), "fit");
    assert_eq!(WallpaperFitMode::Stretch.as_lwe_scaling(), "stretch");

    // Unicode whitespace trims cleanly; Bidi/control chars fall back safely to Auto.
    for ws in UNICODE_WS_CHARS {
        assert_eq!(
            WallpaperFitMode::parse(&format!("{ws}cover{ws}")),
            WallpaperFitMode::Cover
        );
    }
    for bidi in BIDI_CHARS {
        assert_eq!(
            WallpaperFitMode::parse(&format!("cover{bidi}")),
            WallpaperFitMode::Auto
        );
    }
    for ctrl in all_65_controls() {
        let parsed = WallpaperFitMode::parse(&format!("cover{ctrl}"));
        let expected = if ctrl.is_whitespace() {
            WallpaperFitMode::Cover
        } else {
            WallpaperFitMode::Auto
        };
        assert_eq!(parsed, expected, "ctrl U+{:04X}", ctrl as u32);
    }
}

#[test]
fn fit_mode_auto_resolution_threshold_draw_rect_and_alignment_work() {
    // 16:9 / 16:10 on 4K 16:9 -> Cover; portrait/square -> Contain; rotated portrait -> Cover.
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((2560, 1440)), Some((3840, 2160))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1920, 1200)), Some((3840, 2160))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((747, 1200)), Some((3840, 2160))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((703, 703)), Some((3840, 2160))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1080, 1920)), Some((2160, 3840))),
        WallpaperFitMode::Cover
    );

    // Exact 1.25 aspect-ratio mismatch boundary + zero / None / u32::MAX safety.
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1250, 1000)), Some((1000, 1000))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1251, 1000)), Some((1000, 1000))),
        WallpaperFitMode::Contain
    );
    for dims in [(None, Some((1920, 1080))), (Some((0, 1080)), Some((1920, 1080))), (Some((1920, 1080)), Some((1920, 0)))] {
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, dims.0, dims.1),
            WallpaperFitMode::Contain
        );
    }
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((u32::MAX, u32::MAX)), Some((1000, 1000))),
        WallpaperFitMode::Cover
    );
    // Explicit non-Auto modes always pass through unchanged.
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Stretch, None, Some((0, 0))),
        WallpaperFitMode::Stretch
    );

    // Cover top-aligned inside tall viewport.
    let cover_top = WallpaperDisplayPrefs {
        mode: "cover".to_string(),
        align_y: -1.0,
        ..Default::default()
    };
    let (x, y, dw, dh, eff) = compute_wallpaper_draw_rect(1920.0, 1080.0, 1000.0, 2000.0, &cover_top);
    assert_eq!(eff, WallpaperFitMode::Cover);
    assert!((dw - 1920.0).abs() < 0.1 && (dh - 3840.0).abs() < 0.1);
    assert!(x.abs() < 0.1 && y.abs() < 0.1);

    // Center mode: smaller image stays 1:1, larger image shrinks proportionally.
    let center = WallpaperDisplayPrefs {
        mode: "center".to_string(),
        ..Default::default()
    };
    let (cx, cy, cdw, cdh, ceff) = compute_wallpaper_draw_rect(1920.0, 1080.0, 640.0, 480.0, &center);
    assert_eq!(ceff, WallpaperFitMode::Center);
    assert!((cdw - 640.0).abs() < 0.1 && (cdh - 480.0).abs() < 0.1);
    assert!((cx - 640.0).abs() < 0.1 && (cy - 300.0).abs() < 0.1);
    let (_, _, big_w, big_h, _) = compute_wallpaper_draw_rect(1920.0, 1080.0, 3840.0, 2160.0, &center);
    assert!((big_w - 1920.0).abs() < 0.1 && (big_h - 1080.0).abs() < 0.1);

    // Stretch mode fills exact viewport scaled by clamped zoom.
    let stretch = WallpaperDisplayPrefs {
        mode: "stretch".to_string(),
        zoom: 10.0,
        ..Default::default()
    };
    let (_, _, sw, sh, seff) = compute_wallpaper_draw_rect(1000.0, 500.0, 300.0, 900.0, &stretch);
    assert_eq!(seff, WallpaperFitMode::Stretch);
    assert!((sw - 2500.0).abs() < 0.1 && (sh - 1250.0).abs() < 0.1);
}

#[test]
fn display_prefs_hex_color_duration_and_non_finite_sanitizers_work() {
    let dirty = WallpaperDisplayPrefs {
        align_x: f64::NAN,
        align_y: f64::INFINITY,
        zoom: f64::NEG_INFINITY,
        duration: f64::NAN,
        ..Default::default()
    };
    assert_eq!(dirty.clamped_align_x(), 0.0);
    assert_eq!(dirty.clamped_align_y(), 0.0);
    assert_eq!(dirty.clamped_zoom(), 1.0);
    assert!((dirty.clamped_duration() - 0.6).abs() < 1e-6);

    let clamped = WallpaperDisplayPrefs {
        align_x: -5.0,
        align_y: 5.0,
        zoom: 0.1,
        duration: 99.0,
        ..Default::default()
    };
    assert_eq!(clamped.clamped_align_x(), -1.0);
    assert_eq!(clamped.clamped_align_y(), 1.0);
    assert_eq!(clamped.clamped_zoom(), 0.5);
    assert_eq!(clamped.clamped_duration(), 5.0);

    let neg_dur = WallpaperDisplayPrefs { duration: -0.01, ..Default::default() };
    assert!((neg_dur.clamped_duration() - 0.6).abs() < 1e-6);
    let zero_dur = WallpaperDisplayPrefs { duration: -0.0, ..Default::default() };
    assert_eq!(zero_dur.clamped_duration(), 0.0);

    for (raw, expected) in [
        ("#AABBCC", "#aabbcc"),
        ("112233", "#112233"),
        ("#FF445566", "#445566"),
        ("\u{3000}#ABCDEF\u{00A0}", "#abcdef"),
        ("#fff", "#0b0f14"),
        ("#12345", "#0b0f14"),
        ("#1234567", "#0b0f14"),
        ("#gggggg", "#0b0f14"),
        ("", "#0b0f14"),
        ("#112233\u{202E}", "#0b0f14"),
    ] {
        let p = WallpaperDisplayPrefs { bg_color: raw.to_string(), ..Default::default() };
        assert_eq!(p.sanitized_bg_hex(), expected, "raw={raw:?}");
    }
    let white = WallpaperDisplayPrefs { bg_color: "#FFFFFF".into(), ..Default::default() };
    assert_eq!(white.bg_rgb_f32(), (1.0, 1.0, 1.0));
    let black = WallpaperDisplayPrefs { bg_color: "#000000".into(), ..Default::default() };
    assert_eq!(black.bg_rgb_f32(), (0.0, 0.0, 0.0));

    for (vw, vh, mw, mh) in [
        (f64::NAN, 1080.0, 1920.0, 1080.0),
        (f64::INFINITY, f64::INFINITY, 1920.0, f64::NEG_INFINITY),
        (1e308, 1080.0, 1.0, 1e308),
        (0.0, -50.0, f64::MIN_POSITIVE, 0.0),
    ] {
        let (x, y, dw, dh, _) = compute_wallpaper_draw_rect(vw, vh, mw, mh, &dirty);
        assert!(x.is_finite() && y.is_finite() && dw.is_finite() && dh.is_finite());
        assert!(dw > 0.0 && dh > 0.0);
    }
}

#[test]
fn engine_audio_and_playlist_recent_history_enforce_bounds() {
    assert_eq!(WallpaperAudioConfig { muted: false, volume: 0 }.clamped_volume(), 0);
    assert_eq!(WallpaperAudioConfig { muted: false, volume: 100 }.clamped_volume(), 100);
    assert_eq!(WallpaperAudioConfig { muted: false, volume: 255 }.clamped_volume(), 100);

    for (speed, expected) in [
        (0.01, 0.25),
        (0.25, 0.25),
        (2.0, 2.0),
        (4.0, 4.0),
        (99.0, 4.0),
        (0.0, 1.0),
        (-1.5, 1.0),
        (f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
    ] {
        assert_eq!(WallpaperEnginePrefs { speed, ..Default::default() }.clamped_speed(), expected);
    }

    assert_eq!(WallpaperEnginePrefs { layer: " BACKGROUND ".into(), ..Default::default() }.sanitized_layer(), "background");
    assert_eq!(WallpaperEnginePrefs { layer: "overlay".into(), ..Default::default() }.sanitized_layer(), "bottom");

    for (raw, expected) in [
        ("no", "no"),
        ("OFF", "no"),
        ("false", "no"),
        ("vaapi", "vaapi"),
        ("vaapi-copy", "vaapi-copy"),
        ("nvdec-copy", "nvdec-copy"),
        ("unknown", "auto"),
    ] {
        assert_eq!(WallpaperEnginePrefs { hwdec: raw.into(), ..Default::default() }.sanitized_hwdec(), expected);
    }

    let mut pl = WallpaperPlaylistConfig { enabled: true, trigger: "finished".into(), ..Default::default() };
    assert!(pl.is_finite_playback());
    pl.push_recent_history("wp/a", 0);
    pl.push_recent_history("   \u{3000}", 10);
    pl.push_recent_history("wp/bad\0key", 10);
    assert!(pl.recent_history.is_empty());

    pl.push_recent_history("wp/a", 3);
    pl.push_recent_history("wp/a", 3); // consecutive dup dropped
    pl.push_recent_history("wp/b", 3);
    pl.push_recent_history("wp/a", 3); // non-consecutive dup kept
    pl.push_recent_history("wp/c", 3);
    assert_eq!(pl.recent_history, vec!["wp/b", "wp/a", "wp/c"]);

    // Overflow cap clamps safely to MAX_RECENT_HISTORY_ENTRIES (256).
    for i in 0..300 {
        pl.push_recent_history(&format!("wp/{i}"), usize::MAX);
    }
    assert_eq!(pl.recent_history.len(), 256);
    assert_eq!(pl.recent_history.first().map(String::as_str), Some("wp/44"));
    assert_eq!(pl.recent_history.last().map(String::as_str), Some("wp/299"));
}

#[test]
fn per_output_precedence_pruning_and_invalid_connector_guards_work() {
    let legacy_json = r#"{"selection":{"path":"/wp/global.png","mode":"preview"},"display":{"mode":"cover"}}"#;
    let mut st: WallpaperStateFile = serde_json::from_str(legacy_json).unwrap();
    assert!(st.outputs.is_empty());
    assert_eq!(
        st.effective_selection_for_output(Some("eDP-1")).map(|s| s.path.as_str()),
        Some("/wp/global.png")
    );

    // Invalid connector names (`""`, whitespace, `"all"`) are ignored.
    for bad in ["", "  \u{3000}", "all", "ALL"] {
        st.set_output_fit_mode(bad, Some(WallpaperFitMode::Center));
        st.set_output_wallpaper(
            bad,
            Some(WallpaperSelectionEntry { path: "/wp/x.png".into(), mode: "preview".into(), fallback: None }),
        );
        assert!(st.output_override(bad).is_none());
    }
    assert!(!st.clear_output_override(""));
    assert!(!st.clear_output_override("DP-99"));

    // Precedence: global < per-wallpaper < per-output.
    st.set_per_wallpaper_alignment("/wp/global.png", Some(WallpaperFitMode::Stretch));
    st.set_output_fit_mode("HDMI-A-1", Some(WallpaperFitMode::Contain));
    st.set_output_wallpaper(
        "HDMI-A-1",
        Some(WallpaperSelectionEntry { path: "/wp/secondary.mp4".into(), mode: "live".into(), fallback: None }),
    );
    assert_eq!(
        st.effective_selection_for_output(Some("HDMI-A-1")).map(|s| s.path.as_str()),
        Some("/wp/secondary.mp4")
    );
    assert_eq!(
        st.effective_display_for_output(Some("/wp/global.png"), Some("HDMI-A-1")).fit_mode(),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        st.effective_display_for_output(Some("/wp/global.png"), Some("eDP-1")).fit_mode(),
        WallpaperFitMode::Stretch
    );

    // Clearing fields prunes empty entries cleanly.
    st.set_output_wallpaper("HDMI-A-1", None);
    assert!(st.output_override("HDMI-A-1").is_some());
    st.set_output_fit_mode("HDMI-A-1", None);
    assert!(st.output_override("HDMI-A-1").is_none());

    // Per-wallpaper alignment preserves sibling shader/color properties and clears cleanly.
    st.extra.insert(
        "wallpaper_properties".into(),
        json!({ "/wp/global.png": { "brightness": 0.8, "alignment": "stretch" } }),
    );
    st.set_per_wallpaper_alignment("/wp/global.png", None);
    assert_eq!(st.per_wallpaper_alignment("/wp/global.png"), None);
    assert_eq!(
        st.extra["wallpaper_properties"]["/wp/global.png"]["brightness"],
        json!(0.8)
    );

    // Corrupt output override with non-finite/negative fields reports is_empty() == true.
    let corrupt_ov = WallpaperOutputOverride {
        align_x: Some(f64::NAN),
        align_y: Some(f64::INFINITY),
        zoom: Some(-1.0),
        ..Default::default()
    };
    assert!(corrupt_ov.is_empty());
}

#[test]
fn persistence_bom_symlink_rejection_private_mode_favorites_and_roots() {
    let dir = TempDir::new("persist");
    let state_path = dir.path().join("nested/wallpaper.json");

    // Missing file returns default cleanly.
    assert_eq!(WallpaperStateFile::load_from(&state_path).unwrap(), WallpaperStateFile::default());

    // Save creates parent dirs with 0o600 permissions and preserves outputs + unknown keys.
    let mut st = WallpaperStateFile::default();
    st.set_output_fit_mode("DP-2", Some(WallpaperFitMode::Center));
    st.extra.insert("custom_vendor_key".into(), json!({"keep": true}));
    st.save_to(&state_path).unwrap();
    let mode = fs::metadata(&state_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "state file must be private 0o600");
    let reloaded = WallpaperStateFile::load_from(&state_path).unwrap();
    assert_eq!(reloaded.output_override("DP-2").and_then(|o| o.parsed_fit_mode()), Some(WallpaperFitMode::Center));
    assert_eq!(reloaded.extra.get("custom_vendor_key"), Some(&json!({"keep": true})));

    // UTF-8 BOM prefix strips cleanly on load.
    let bom_path = dir.path().join("bom.json");
    let mut bom_bytes = "\u{feff}".as_bytes().to_vec();
    bom_bytes.extend_from_slice(br#"{"paused":true}"#);
    fs::write(&bom_path, bom_bytes).unwrap();
    assert!(WallpaperStateFile::load_from(&bom_path).unwrap().paused);

    // Symlink target is rejected strictly by load_from.
    let link_path = dir.path().join("link.json");
    symlink(&state_path, &link_path).unwrap();
    assert!(WallpaperStateFile::load_from(&link_path).is_err());

    // Corrupt JSON returns Err.
    let bad_path = dir.path().join("bad.json");
    fs::write(&bad_path, "{not-valid-json").unwrap();
    assert!(WallpaperStateFile::load_from(&bad_path).is_err());

    // Favorites, playlist ops, and roots deduplication.
    assert!(st.toggle_favorite("/wp/42"));
    assert!(st.is_favorite("/wp/42"));
    assert!(st.is_favorite("42"));
    assert!(!st.is_favorite(""));
    assert!(!st.toggle_favorite("/wp/42"));

    assert!(st.toggle_playlist_item("/wp/a.png", "preview"));
    assert!(st.toggle_playlist_item("/wp/b.mp4", "live"));
    assert!(st.toggle_playlist_item("/wp/c.png", "preview"));
    assert!(st.is_in_playlist("/wp/b.mp4"));
    assert!(st.move_playlist_item(2, 0));
    assert_eq!(
        st.playlist.items.iter().map(|i| i.path.as_str()).collect::<Vec<_>>(),
        vec!["/wp/c.png", "/wp/a.png", "/wp/b.mp4"]
    );
    assert!(!st.move_playlist_item(0, 0));
    assert!(!st.move_playlist_item(0, 99));
    assert!(st.remove_playlist_item_at(1));
    assert!(!st.remove_playlist_item_at(99));
    st.clear_playlist_items();
    assert!(st.playlist.items.is_empty());

    assert!(!st.add_root_path(Path::new("   ")));
    assert!(st.add_root_path(dir.path()));
    assert!(!st.add_root_path(dir.path())); // deduplicated
    let added = st.roots[0].clone();
    assert!(st.remove_root_path(&added));
    assert!(!st.remove_root_path(&added));
}

#[test]
fn scene_properties_and_embedded_workshop_roots_enforce_safety_bounds() {
    let mut st = WallpaperStateFile::default();
    let wp_key = "/steam/steamapps/workshop/content/431960/12345/";

    st.set_scene_property(wp_key, "z_key", "val");
    st.set_scene_property(wp_key, "a_key", "1");
    st.set_scene_property(wp_key, "bad=key", "x");
    st.set_scene_property(wp_key, "nul\0key", "x");
    st.set_scene_property(wp_key, "nul_val", "a\0b");
    st.set_scene_property("", "k", "v");

    // Trailing slash trimmed; sorted output excludes `=` and `\0`.
    assert_eq!(
        st.scene_properties_for("/steam/steamapps/workshop/content/431960/12345"),
        vec![("a_key".into(), "1".into()), ("z_key".into(), "val".into())]
    );
    assert_eq!(st.scene_property_value(wp_key, "a_key").as_deref(), Some("1"));
    assert_eq!(st.scene_property_value(wp_key, "bad=key"), None);

    // `set_scene_property` rejects `=`, all C0/DEL/C1 controls, and the 17 Bidi/invisible chars.
    st.set_scene_property(wp_key, "ctl_val", "a\nb\u{202E}");
    assert_eq!(st.scene_property_value(wp_key, "ctl_val"), None);
    for ch in all_65_controls() {
        st.set_scene_property(wp_key, &format!("k{ch}"), "v");
        st.set_scene_property(wp_key, "v_ctrl", &format!("a{ch}b"));
        assert_eq!(st.scene_property_value(wp_key, &format!("k{ch}")), None);
        assert_eq!(st.scene_property_value(wp_key, "v_ctrl"), None);
    }
    for ch in BIDI_CHARS {
        st.set_scene_property(wp_key, &format!("bk{ch}"), "v");
        st.set_scene_property(wp_key, "v_bidi", &format!("a{ch}b"));
        assert_eq!(st.scene_property_value(wp_key, &format!("bk{ch}")), None);
        assert_eq!(st.scene_property_value(wp_key, "v_bidi"), None);
    }
    st.set_scene_property(&format!("{wp_key}\u{202E}"), "k_bidi_wp", "v");
    assert_eq!(st.scene_property_value(&format!("{wp_key}\u{202E}"), "k_bidi_wp"), None);

    assert!(st.reset_scene_properties(wp_key));
    assert!(!st.reset_scene_properties(wp_key));
    assert!(st.scene_properties_for(wp_key).is_empty());

    // Embedded workshop roots reject traversal, relative paths, control bytes, and cap at 32.
    st.assets = Some("/lib/steamapps/common/wallpaper_engine/assets".into());
    let mut wp_props = serde_json::Map::new();
    wp_props.insert("relative/workshop/content/431960/1".into(), json!({}));
    wp_props.insert("/bad/../workshop/content/431960/2".into(), json!({}));
    wp_props.insert("/bad\n/workshop/content/431960/3".into(), json!({}));
    for i in 0..40 {
        wp_props.insert(format!("/lib{i}/workshop/content/431960/999"), json!({}));
    }
    st.extra.insert("wallpaper_properties".into(), serde_json::Value::Object(wp_props));
    let roots = st.embedded_workshop_roots();
    assert_eq!(roots.len(), 32);
    assert!(roots.iter().all(|p| p.is_absolute()));
}
