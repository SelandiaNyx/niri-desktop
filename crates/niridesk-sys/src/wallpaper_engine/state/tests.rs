//! Unit tests for `wallpaper_engine::state` fit-mode math, per-output overrides, and playlist ops.

use std::env;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

#[test]
fn fit_mode_auto_resolution_draw_rect_and_per_wallpaper_alignment_work() {
    // 16:9 / 16:10 on 4K 16:9 -> Cover (full-bleed)
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((2560, 1440)),
            Some((3840, 2160))
        ),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((1920, 1200)),
            Some((3840, 2160))
        ),
        WallpaperFitMode::Cover
    );
    // Portrait (747x1200) and square (703x703) on 4K 16:9 -> Contain (never cropped!)
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((747, 1200)),
            Some((3840, 2160))
        ),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((703, 703)),
            Some((3840, 2160))
        ),
        WallpaperFitMode::Contain
    );
    // Portrait (1080x1920) on rotated vertical monitor (2160x3840) -> Cover!
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((1080, 1920)),
            Some((2160, 3840))
        ),
        WallpaperFitMode::Cover
    );

    let cover_top = WallpaperDisplayPrefs {
        mode: "cover".to_string(),
        align_y: -1.0,
        ..Default::default()
    };
    let (x, y, dw, dh, eff) =
        compute_wallpaper_draw_rect(1920.0, 1080.0, 1000.0, 2000.0, &cover_top);
    assert_eq!(eff, WallpaperFitMode::Cover);
    assert!((dw - 1920.0).abs() < 0.1 && (dh - 3840.0).abs() < 0.1);
    assert!(x.abs() < 0.1 && y.abs() < 0.1);

    let mut st = WallpaperStateFile::default();
    st.display.mode = "auto".to_string();
    st.set_per_wallpaper_alignment("/wp/portrait.mp4", Some(WallpaperFitMode::Cover));
    assert_eq!(
        st.effective_display_for(Some("/wp/portrait.mp4"))
            .fit_mode(),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        st.effective_display_for(Some("/wp/other.mp4")).fit_mode(),
        WallpaperFitMode::Auto
    );
    st.set_per_wallpaper_alignment("/wp/portrait.mp4", None);
    assert_eq!(st.per_wallpaper_alignment("/wp/portrait.mp4"), None);
}

#[test]
fn per_output_overrides_playlist_reorder_and_legacy_json_roundtrip_work() {
    // Legacy JSON missing `outputs` deserializes cleanly.
    let legacy_json = r#"{"selection":{"path":"/wp/global.png","mode":"preview"},"display":{"mode":"cover"}}"#;
    let mut st: WallpaperStateFile = serde_json::from_str(legacy_json).unwrap();
    assert!(st.outputs.is_empty());
    assert_eq!(
        st.effective_selection_for_output(Some("eDP-1"))
            .map(|s| s.path.as_str()),
        Some("/wp/global.png")
    );

    // Per-output assignment & fit override take precedence over global & per-wallpaper.
    st.set_per_wallpaper_alignment("/wp/global.png", Some(WallpaperFitMode::Stretch));
    st.set_output_fit_mode("HDMI-A-1", Some(WallpaperFitMode::Contain));
    st.set_output_wallpaper(
        "HDMI-A-1",
        Some(WallpaperSelectionEntry {
            path: "/wp/secondary.mp4".to_string(),
            mode: "live".to_string(),
            fallback: None,
        }),
    );
    assert_eq!(
        st.effective_selection_for_output(Some("HDMI-A-1"))
            .map(|s| s.path.as_str()),
        Some("/wp/secondary.mp4")
    );
    assert_eq!(
        st.effective_display_for_output(Some("/wp/global.png"), Some("HDMI-A-1"))
            .fit_mode(),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        st.effective_display_for_output(Some("/wp/global.png"), Some("eDP-1"))
            .fit_mode(),
        WallpaperFitMode::Stretch
    );

    // Clearing fields prunes empty entries cleanly.
    st.set_output_wallpaper("HDMI-A-1", None);
    assert!(st.output_override("HDMI-A-1").is_some());
    st.set_output_fit_mode("HDMI-A-1", None);
    assert!(st.output_override("HDMI-A-1").is_none());

    // Save/load round-trip preserves `outputs`.
    st.set_output_fit_mode("DP-2", Some(WallpaperFitMode::Center));
    let tmp = env::temp_dir().join(format!(
        "niridesk-wp-state-test-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    st.save_to(&tmp).unwrap();
    let reloaded = WallpaperStateFile::load_from(&tmp).unwrap();
    assert_eq!(
        reloaded
            .output_override("DP-2")
            .and_then(|o| o.parsed_fit_mode()),
        Some(WallpaperFitMode::Center)
    );
    let _ = fs::remove_file(&tmp);

    // Playlist reorder and removal helpers.
    st.toggle_playlist_item("/wp/a.png", "preview");
    st.toggle_playlist_item("/wp/b.mp4", "live");
    st.toggle_playlist_item("/wp/c.png", "preview");
    assert!(st.move_playlist_item(2, 0));
    assert_eq!(
        st.playlist
            .items
            .iter()
            .map(|i| i.path.as_str())
            .collect::<Vec<_>>(),
        vec!["/wp/c.png", "/wp/a.png", "/wp/b.mp4"]
    );
    assert!(!st.move_playlist_item(0, 0));
    assert!(!st.move_playlist_item(0, 99));
    assert!(st.remove_playlist_item_at(1));
    assert_eq!(st.playlist.items.len(), 2);
    st.clear_playlist_items();
    assert!(st.playlist.items.is_empty());
}
