//! Unit tests for `wallpaper_engine::policies` filtering, occlusion, smart mute, and scheduling.

use std::collections::HashMap;
use std::path::PathBuf;

use niridesk_ipc::PerfMode;

use crate::audio::SinkInputInfo;
use crate::niri::{NiriLiveState, NiriLogicalOutput, NiriOutput, NiriWindow, NiriWindowLayout, NiriWorkspace};

use super::super::scanner::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
};
use super::super::state::{
    WallpaperPlaylistConfig, WallpaperRatingFilter, WallpaperSelectionEntry, WallpaperStateFile,
};
use super::*;

#[test]
fn smart_occlusion_and_smart_audio_mute_decisions_are_accurate() {
    let mut outputs = HashMap::new();
    outputs.insert(
        "DP-6".to_string(),
        NiriOutput {
            name: "DP-6".to_string(),
            make: "LG".to_string(),
            model: "4K".to_string(),
            serial: None,
            physical_size: None,
            modes: vec![],
            current_mode: Some(0),
            is_custom_mode: false,
            vrr_supported: true,
            vrr_enabled: true,
            logical: Some(NiriLogicalOutput {
                x: 0,
                y: 0,
                width: 3072,
                height: 1728,
                scale: 1.25,
                transform: "normal".to_string(),
            }),
        },
    );

    let mut live = NiriLiveState {
        connected: true,
        workspaces: vec![NiriWorkspace {
            id: 1,
            idx: 1,
            name: None,
            output: Some("DP-6".to_string()),
            is_urgent: false,
            is_active: true,
            is_focused: true,
            active_window_id: Some(10),
        }],
        ..NiriLiveState::default()
    };

    // Half-width window (1500x1680 on 3072x1728) -> NOT occluded
    live.windows.insert(
        10,
        NiriWindow {
            id: 10,
            title: Some("Terminal".to_string()),
            app_id: Some("Alacritty".to_string()),
            pid: Some(500),
            workspace_id: Some(1),
            is_focused: true,
            is_floating: false,
            is_urgent: false,
            layout: NiriWindowLayout {
                pos_in_scrolling_layout: Some([1, 1]),
                tile_size: [1500.0, 1680.0],
                window_size: [1500, 1680],
                tile_pos_in_workspace_view: None,
                window_offset_in_tile: [0.0, 0.0],
            },
            focus_timestamp: None,
        },
    );
    assert!(!compute_output_occlusion(&live, &outputs, Some("DP-6")));

    // Maximized / Fullscreen window (3000x1680 on 3072x1728) -> OCCLUDED!
    live.windows.get_mut(&10).unwrap().layout.tile_size = [3000.0, 1680.0];
    assert!(compute_output_occlusion(&live, &outputs, Some("DP-6")));

    // Opening Niri Overview reveals backdrop -> NOT occluded!
    live.overview_open = true;
    assert!(!compute_output_occlusion(&live, &outputs, Some("DP-6")));

    let wp_stream = SinkInputInfo {
        index: 1,
        sink_index: 0,
        app_name: "mpvpaper".to_string(),
        binary_name: Some("mpvpaper".to_string()),
        media_name: None,
        icon_name: None,
        pid: Some(777),
        volume_percent: 80,
        muted: false,
        corked: false,
    };
    assert!(!is_wallpaper_sink_input(&wp_stream, None));
    assert!(!is_wallpaper_sink_input(&wp_stream, Some(778)));
    assert!(should_auto_mute_wallpaper(
        false,
        true,
        PerfMode::Balanced,
        true,
        std::slice::from_ref(&wp_stream),
        Some(778),
    ));
    assert!(!should_auto_mute_wallpaper(
        false,
        true,
        PerfMode::Balanced,
        true,
        std::slice::from_ref(&wp_stream),
        Some(777),
    ));

    let browser_stream = SinkInputInfo {
        index: 2,
        sink_index: 0,
        app_name: "Firefox".to_string(),
        binary_name: Some("firefox".to_string()),
        media_name: Some("Video".to_string()),
        icon_name: None,
        pid: Some(888),
        volume_percent: 100,
        muted: false,
        corked: false,
    };
    assert!(should_auto_mute_wallpaper(
        false,
        true,
        PerfMode::Balanced,
        true,
        &[wp_stream.clone(), browser_stream],
        Some(777),
    ));

    assert!(should_auto_mute_wallpaper(
        false,
        true,
        PerfMode::Gaming,
        true,
        &[wp_stream],
        Some(777),
    ));
}

#[test]
fn occlusion_ignores_non_finite_tile_sizes() {
    let mut outputs = HashMap::new();
    outputs.insert(
        "DP-1".to_string(),
        NiriOutput {
            name: "DP-1".to_string(),
            make: "Test".to_string(),
            model: "4K".to_string(),
            serial: None,
            physical_size: None,
            modes: vec![],
            current_mode: Some(0),
            is_custom_mode: false,
            vrr_supported: false,
            vrr_enabled: false,
            logical: Some(NiriLogicalOutput {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
                scale: 1.0,
                transform: "normal".to_string(),
            }),
        },
    );
    let mut live = NiriLiveState {
        connected: true,
        workspaces: vec![NiriWorkspace {
            id: 1,
            idx: 1,
            name: None,
            output: Some("DP-1".to_string()),
            is_urgent: false,
            is_active: true,
            is_focused: true,
            active_window_id: Some(1),
        }],
        ..NiriLiveState::default()
    };
    live.windows.insert(
        1,
        NiriWindow {
            id: 1,
            title: Some("Glitch".to_string()),
            app_id: Some("app".to_string()),
            pid: Some(1),
            workspace_id: Some(1),
            is_focused: true,
            is_floating: false,
            is_urgent: false,
            layout: NiriWindowLayout {
                pos_in_scrolling_layout: Some([1, 1]),
                tile_size: [f64::INFINITY, f64::NAN],
                window_size: [1000, 800],
                tile_pos_in_workspace_view: None,
                window_offset_in_tile: [0.0, 0.0],
            },
            focus_timestamp: None,
        },
    );
    assert!(!compute_output_occlusion(&live, &outputs, Some("DP-1")));
}

#[test]
fn rating_filter_and_playlist_intervals_and_shuffle_anti_repeat_work() {
    let local_item = WallpaperItem {
        id: "local1".to_string(),
        workshop_id: None,
        title: "My Local BG".to_string(),
        kind: WallpaperKind::Image,
        source: WallpaperSource::Local,
        canonical_key: "/home/u/Pictures/bg.png".to_string(),
        project_dir: None,
        media_path: PathBuf::from("/home/u/Pictures/bg.png"),
        preview_path: Some(PathBuf::from("/home/u/Pictures/bg.png")),
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((3840, 2160)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".to_string(),
        favorite: false,
        file_size_bytes: 1024,
        modified_unix_secs: 0,
    };
    let mature_only = WallpaperRatingFilter {
        everyone: false,
        questionable: false,
        mature: true,
        unrated: false,
    };
    assert!(WallpaperLibraryFilter::default().matches(&local_item, &mature_only));
    assert!(
        WallpaperLibraryFilter {
            source: Some(WallpaperSource::Local),
            ..Default::default()
        }
        .matches(&local_item, &mature_only)
    );
    assert!(
        !WallpaperLibraryFilter {
            source: Some(WallpaperSource::SteamWorkshop),
            ..Default::default()
        }
        .matches(&local_item, &mature_only)
    );

    assert_eq!(PlaylistInterval::Min5.duration_ms(), 300_000);
    assert_eq!(PlaylistInterval::Min15.duration_ms(), 900_000);
    assert_eq!(PlaylistInterval::Min30.duration_ms(), 1_800_000);
    assert_eq!(PlaylistInterval::Hour1.duration_ms(), 3_600_000);

    assert_eq!(
        PlaylistTrigger::from_legacy("finished"),
        PlaylistTrigger::Finished
    );
    assert_eq!(
        PlaylistTrigger::from_legacy("eof"),
        PlaylistTrigger::Finished
    );
    assert_eq!(PlaylistTrigger::from_legacy("timer"), PlaylistTrigger::Timer);
    assert_eq!(PlaylistTrigger::from_legacy(""), PlaylistTrigger::Timer);
    assert_eq!(PlaylistTrigger::Finished.as_legacy_str(), "finished");
    assert_eq!(PlaylistTrigger::Timer.as_legacy_str(), "timer");

    let mut cfg = WallpaperPlaylistConfig::default();
    assert!(!cfg.is_finite_playback());
    cfg.enabled = true;
    cfg.trigger = "timer".to_string();
    assert!(!cfg.is_finite_playback());
    cfg.trigger = "finished".to_string();
    assert!(cfg.is_finite_playback());

    let items: Vec<WallpaperItem> = (0..6)
        .map(|i| WallpaperItem {
            id: format!("id-{i}"),
            workshop_id: None,
            title: format!("Item {i}"),
            kind: WallpaperKind::Image,
            source: WallpaperSource::Local,
            canonical_key: format!("/tmp/wp-{i}.png"),
            project_dir: None,
            media_path: PathBuf::from(format!("/tmp/wp-{i}.png")),
            preview_path: None,
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 100,
            modified_unix_secs: 0,
        })
        .collect();

    let mut state = WallpaperStateFile::default();
    state.playlist.enabled = true;
    state.playlist.order = "shuffle".to_string();
    let mut sched = PlaylistScheduler::new();
    sched.rng_state = 0x1234_5678_9ABC_DEF1;

    let filter = WallpaperLibraryFilter::default();
    let mut drawn: Vec<String> = Vec::with_capacity(20);
    for _ in 0..20 {
        let next = sched
            .select_next_wallpaper(&state, &items, &filter)
            .unwrap();
        state.selection = Some(WallpaperSelectionEntry {
            path: next.canonical_key.clone(),
            mode: "preview".into(),
            fallback: None,
        });
        drawn.push(next.canonical_key.clone());
    }

    for i in 1..drawn.len() {
        assert_ne!(drawn[i], drawn[i - 1], "consecutive repeat at {i}");
        if i >= 2 {
            assert_ne!(drawn[i], drawn[i - 2], "A->B->A repeat at {i}");
        }
    }
}

#[test]
fn scheduler_anti_repeat_resolves_media_path_selection_and_guards_zero_rng() {
    let items = vec![
        WallpaperItem {
            id: "ws-1".to_string(),
            workshop_id: Some("1001".to_string()),
            title: "One".to_string(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::SteamWorkshop,
            canonical_key: "workshop:1001".to_string(),
            project_dir: None,
            media_path: PathBuf::from("/media/ws/1001/video.mp4"),
            preview_path: None,
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 1024,
            modified_unix_secs: 0,
        },
        WallpaperItem {
            id: "ws-2".to_string(),
            workshop_id: Some("1002".to_string()),
            title: "Two".to_string(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::SteamWorkshop,
            canonical_key: "workshop:1002".to_string(),
            project_dir: None,
            media_path: PathBuf::from("/media/ws/1002/video.mp4"),
            preview_path: None,
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 1024,
            modified_unix_secs: 0,
        },
    ];

    let mut state = WallpaperStateFile::default();
    state.playlist.enabled = true;
    state.playlist.order = "shuffle".to_string();
    state.playlist.anti_repeat = true;
    state.selection = Some(WallpaperSelectionEntry {
        path: "/media/ws/1001/video.mp4".to_string(),
        mode: "live".into(),
        fallback: None,
    });

    let mut sched = PlaylistScheduler::new();
    let filter = WallpaperLibraryFilter::default();
    for _ in 0..10 {
        let picked = sched
            .select_next_wallpaper(&state, &items, &filter)
            .unwrap();
        assert_eq!(picked.canonical_key, "workshop:1002");
    }

    // Zero RNG state must never lock up under `anti_repeat = false`.
    state.playlist.anti_repeat = false;
    sched.rng_state = 0;
    let picked = sched
        .select_next_wallpaper(&state, &items, &filter)
        .unwrap();
    assert_eq!(picked.canonical_key, "workshop:1002");
    assert_ne!(sched.rng_state, 0);
}

#[test]
fn sink_input_pid_match_ignores_init_pid_one() {
    let init_stream = SinkInputInfo {
        index: 9,
        sink_index: 0,
        app_name: "System".to_string(),
        binary_name: Some("systemd".to_string()),
        media_name: None,
        icon_name: None,
        pid: Some(1),
        volume_percent: 100,
        muted: false,
        corked: false,
    };
    assert!(!is_wallpaper_sink_input(&init_stream, Some(1)));
}

#[test]
fn filter_wallpaper_items_strips_all_17_bidi_and_invisible_chars_from_query() {
    const ALL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    let items = vec![
        WallpaperItem {
            id: "ws-neon".to_string(),
            workshop_id: Some("420099".to_string()),
            title: "Neon City".to_string(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::SteamWorkshop,
            canonical_key: "workshop:420099".to_string(),
            project_dir: None,
            media_path: PathBuf::from("/media/ws/420099/video.mp4"),
            preview_path: None,
            tags: vec!["Cyberpunk".to_string()],
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 1024,
            modified_unix_secs: 0,
        },
        WallpaperItem {
            id: "loc-forest".to_string(),
            workshop_id: None,
            title: "Misty Forest".to_string(),
            kind: WallpaperKind::Image,
            source: WallpaperSource::Local,
            canonical_key: "/home/u/Pictures/forest.png".to_string(),
            project_dir: None,
            media_path: PathBuf::from("/home/u/Pictures/forest.png"),
            preview_path: None,
            tags: vec!["Nature".to_string()],
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 2048,
            modified_unix_secs: 0,
        },
    ];
    let ratings = WallpaperRatingFilter::default();

    for ch in ALL_17_BIDI {
        let only_bidi = WallpaperLibraryFilter {
            query: format!("  {ch}\t\u{3000}{ch}\n "),
            ..Default::default()
        };
        assert_eq!(
            filter_wallpaper_items(&items, &only_bidi, &ratings).len(),
            2,
            "bidi-only U+{:04X} should act as empty query",
            ch as u32
        );
        assert!(only_bidi.matches(&items[0], &ratings));

        let embedded_title = WallpaperLibraryFilter {
            query: format!("{ch}  NE{ch}ON city  {ch}"),
            ..Default::default()
        };
        let matched_title = filter_wallpaper_items(&items, &embedded_title, &ratings);
        assert_eq!(matched_title.len(), 1, "embedded title U+{:04X}", ch as u32);
        assert_eq!(matched_title[0].id, "ws-neon");

        let embedded_tag = WallpaperLibraryFilter {
            query: format!("{ch}CYBER{ch}PUNK{ch}"),
            ..Default::default()
        };
        let matched_tag = filter_wallpaper_items(&items, &embedded_tag, &ratings);
        assert_eq!(matched_tag.len(), 1, "embedded tag U+{:04X}", ch as u32);
        assert_eq!(matched_tag[0].id, "ws-neon");

        let embedded_wid = WallpaperLibraryFilter {
            query: format!("{ch}420{ch}099{ch}"),
            ..Default::default()
        };
        let matched_wid = filter_wallpaper_items(&items, &embedded_wid, &ratings);
        assert_eq!(matched_wid.len(), 1, "embedded wid U+{:04X}", ch as u32);
        assert_eq!(matched_wid[0].id, "ws-neon");
    }

    let combined: String = ALL_17_BIDI.into_iter().collect();
    let combined_filter = WallpaperLibraryFilter {
        query: combined,
        ..Default::default()
    };
    assert_eq!(filter_wallpaper_items(&items, &combined_filter, &ratings).len(), 2);

    let miss = WallpaperLibraryFilter {
        query: "\u{200B}NoSuchWallpaper\u{202E}".to_string(),
        ..Default::default()
    };
    assert!(filter_wallpaper_items(&items, &miss, &ratings).is_empty());
}
