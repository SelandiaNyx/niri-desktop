//! Unit tests for headless `libmpv` lifecycle, bounded entry-path tracking, callbacks, and
//! pure-Rust `hwdec`/fit/display guard contracts.
//!
//! - **Owns**: Offline unit tests for `mpv_player::{lifecycle, types}` and the `crate::fit`
//!   contracts consumed by `mpv_player::{lifecycle, controls_render}`.
//! - **Does NOT own**: Live EGL/GLES swapchain rendering.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use super::types::{
    MAX_PENDING_LOAD_PATHS, MAX_TRACKED_ENTRY_PATHS, MpvCallbackState, USERDATA_HWDEC_CURRENT,
    USERDATA_VIDEO_HEIGHT, USERDATA_VIDEO_WIDTH, on_mpv_render_update, on_mpv_wakeup,
    track_entry_path,
};
use super::*;
use crate::fit::{
    DEFAULT_BG_HEX, FitDisplayOptions, WallpaperFitMode, build_hwdec_fallback_chain,
    mpv_scale_properties, resolve_effective_fit_mode,
};

#[test]
fn headless_libmpv_lifecycle_initializes_and_destroys_cleanly() {
    verify_headless_mpv_lifecycle().expect("headless libmpv lifecycle should succeed");
}

#[test]
fn entry_path_tracking_bounds_map_and_preserves_active_entry() {
    let mut map = HashMap::new();
    let active_id = 1_i64;
    for id in 1..=(MAX_TRACKED_ENTRY_PATHS as i64) {
        track_entry_path(&mut map, id, format!("/wall/{id}.mp4"), Some(active_id));
    }
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);

    // Updating an existing entry never evicts another entry.
    track_entry_path(&mut map, 5, "/wall/5-new.mp4".into(), Some(active_id));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&2).map(String::as_str), Some("/wall/2.mp4"));

    // Inserting a new entry at cap evicts the smallest NON-active key (`2`), preserving active `1`.
    let next = MAX_TRACKED_ENTRY_PATHS as i64 + 1;
    track_entry_path(&mut map, next, "/wall/next.mp4".into(), Some(active_id));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&active_id).map(String::as_str), Some("/wall/1.mp4"));
    assert_eq!(map.get(&2), None);
    assert_eq!(map.get(&next).map(String::as_str), Some("/wall/next.mp4"));
}

#[test]
fn track_entry_path_evicts_smallest_key_when_no_active_entry() {
    let mut map = HashMap::new();
    let cap = MAX_TRACKED_ENTRY_PATHS as i64;
    for id in 1..=cap {
        track_entry_path(&mut map, id, format!("/wall/{id}.mp4"), None);
    }
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);

    track_entry_path(&mut map, cap + 1, "/wall/65.mp4".into(), None);
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&1), None);
    assert_eq!(map.get(&2).map(String::as_str), Some("/wall/2.mp4"));
    assert_eq!(map.get(&(cap + 1)).map(String::as_str), Some("/wall/65.mp4"));

    track_entry_path(&mut map, cap + 2, "/wall/66.mp4".into(), None);
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&2), None);
    assert_eq!(map.get(&3).map(String::as_str), Some("/wall/3.mp4"));
    assert_eq!(map.get(&(cap + 2)).map(String::as_str), Some("/wall/66.mp4"));
}

#[test]
fn track_entry_path_preserves_active_entry_across_repeated_evictions() {
    let mut map = HashMap::new();
    let cap = MAX_TRACKED_ENTRY_PATHS as i64;
    let active_id = 1_i64;
    for id in 1..=cap {
        track_entry_path(&mut map, id, format!("/wall/{id}.mp4"), Some(active_id));
    }

    for offset in 1..=6_i64 {
        let next_id = cap + offset;
        track_entry_path(
            &mut map,
            next_id,
            format!("/wall/{next_id}.mp4"),
            Some(active_id),
        );
        assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
        assert_eq!(map.get(&active_id).map(String::as_str), Some("/wall/1.mp4"));
        assert_eq!(map.get(&(1 + offset)), None);
        assert_eq!(
            map.get(&next_id).map(String::as_str),
            Some(format!("/wall/{next_id}.mp4").as_str())
        );
    }
    assert_eq!(map.get(&8).map(String::as_str), Some("/wall/8.mp4"));
}

#[test]
fn track_entry_path_handles_negative_zero_and_missing_active_ids() {
    let mut map = HashMap::new();
    let start = -10_i64;
    let end = start + MAX_TRACKED_ENTRY_PATHS as i64 - 1;
    for id in start..=end {
        track_entry_path(&mut map, id, format!("/wall/{id}.mp4"), Some(start));
    }
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert!(map.contains_key(&0));

    // Active entry is the smallest negative key (`-10`), so `-9` is evicted first.
    track_entry_path(&mut map, end + 1, "/wall/after.mp4".into(), Some(start));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&start).map(String::as_str), Some("/wall/-10.mp4"));
    assert_eq!(map.get(&(start + 1)), None);

    // When active entry is absent from the map, the smallest present key (`-10`) is evicted.
    track_entry_path(&mut map, end + 2, "/wall/after2.mp4".into(), Some(9_999));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&start), None);
    assert_eq!(
        map.get(&(end + 2)).map(String::as_str),
        Some("/wall/after2.mp4")
    );
}

#[test]
fn track_entry_path_updating_existing_keys_never_evicts_at_cap() {
    let mut map = HashMap::new();
    let cap = MAX_TRACKED_ENTRY_PATHS as i64;

    // Below cap: repeated updates to one key keep length 1.
    track_entry_path(&mut map, 42, "/wall/v1.mp4".into(), Some(42));
    track_entry_path(&mut map, 42, "/wall/v2.mp4".into(), Some(42));
    assert_eq!(map.len(), 1);
    assert_eq!(map.get(&42).map(String::as_str), Some("/wall/v2.mp4"));

    for id in 1..=cap {
        track_entry_path(&mut map, id, format!("/wall/{id}.mp4"), Some(1));
    }
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);

    for (id, new_path) in [
        (1_i64, "/wall/active-updated.mp4"),
        (32_i64, "/wall/mid-updated.mp4"),
        (cap, "/wall/tail-updated.mp4"),
    ] {
        track_entry_path(&mut map, id, new_path.into(), Some(1));
        assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
        assert_eq!(map.get(&id).map(String::as_str), Some(new_path));
    }
}

#[test]
fn track_entry_path_from_oversized_map_evicts_one_non_active_per_insert() {
    let cap = MAX_TRACKED_ENTRY_PATHS as i64;
    let mut map: HashMap<i64, String> = (1..=(cap + 1))
        .map(|id| (id, format!("/wall/{id}.mp4")))
        .collect();
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS + 1);

    // Updating an existing key leaves the oversized map length untouched.
    track_entry_path(&mut map, 2, "/wall/2-new.mp4".into(), Some(1));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS + 1);

    // Inserting a new key removes exactly one smallest non-active key (`2`) and preserves `1`.
    track_entry_path(&mut map, cap + 2, "/wall/66.mp4".into(), Some(1));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS + 1);
    assert_eq!(map.get(&1).map(String::as_str), Some("/wall/1.mp4"));
    assert_eq!(map.get(&2), None);
    assert_eq!(map.get(&(cap + 2)).map(String::as_str), Some("/wall/66.mp4"));
}

#[test]
fn mpv_constants_and_userdata_ids_are_bounded_and_distinct() {
    assert_eq!(MAX_PENDING_LOAD_PATHS, 64);
    assert_eq!(MAX_TRACKED_ENTRY_PATHS, 64);

    let ids = [
        USERDATA_HWDEC_CURRENT,
        USERDATA_VIDEO_WIDTH,
        USERDATA_VIDEO_HEIGHT,
    ];
    let unique: HashSet<u64> = ids.into_iter().collect();
    assert_eq!(unique.len(), ids.len());
    assert!(!unique.contains(&0));
}

#[test]
fn mpv_init_config_default_and_error_display_contracts() {
    let cfg = MpvInitConfig::default();
    assert_eq!(cfg.hwdec, "vaapi");
    assert!(!cfg.headless_audio_null);
    assert!(!cfg.muted);
    assert_eq!(cfg.volume, 100);
    assert_eq!(cfg.speed, 1.0);
    assert!(!cfg.finite_playback);

    let create_msg = MpvError::CreateFailed.to_string();
    assert!(create_msg.contains("mpv_create"));
    assert!(create_msg.contains("NULL"));

    let invalid_msg = MpvError::InvalidString.to_string();
    assert!(invalid_msg.contains("NUL"));

    let api_msg = MpvError::Api {
        op: "mpv_set_option_string",
        code: -4,
        message: "error running command".to_string(),
    }
    .to_string();
    assert!(api_msg.contains("mpv_set_option_string"));
    assert!(api_msg.contains("error running command"));
    assert!(api_msg.contains("-4"));
}

#[test]
fn mpv_event_variants_preserve_equality_and_clone() {
    let events = [
        MpvEvent::FileLoaded {
            path: Some("/wall/a.mp4".into()),
        },
        MpvEvent::FileLoaded { path: None },
        MpvEvent::VideoReconfig {
            width: Some(3840),
            height: Some(2160),
        },
        MpvEvent::PlaybackRestart,
        MpvEvent::EndFileEof {
            path: Some("/wall/a.mp4".into()),
        },
        MpvEvent::EndFileError {
            path: None,
            error: "loading failed".into(),
        },
        MpvEvent::HwdecChanged(Some("vaapi".into())),
        MpvEvent::HwdecChanged(None),
        MpvEvent::Shutdown,
    ];
    for event in &events {
        assert_eq!(&event.clone(), event);
        assert!(!format!("{event:?}").is_empty());
    }
    assert_ne!(events[0], events[1]);
    assert_ne!(events[6], events[7]);
}

#[test]
fn mpv_callback_handlers_ignore_null_and_set_atomic_flags() {
    // SAFETY: Null userdata is explicitly guarded as a no-op by both callbacks.
    unsafe {
        on_mpv_wakeup(ptr::null_mut());
        on_mpv_render_update(ptr::null_mut());
    }

    let state = MpvCallbackState {
        render_update_pending: AtomicBool::new(false),
        event_pending: AtomicBool::new(false),
        wakeup_fd: None,
    };
    let userdata = (&state as *const MpvCallbackState)
        .cast_mut()
        .cast::<c_void>();

    // SAFETY: `state` lives on the stack for the call duration and `wakeup_fd` is `None`,
    // so no file descriptor write is performed.
    unsafe {
        on_mpv_wakeup(userdata);
    }
    assert!(state.event_pending.load(Ordering::Acquire));
    assert!(!state.render_update_pending.load(Ordering::Acquire));

    // SAFETY: Same live stack `state` with `wakeup_fd = None`.
    unsafe {
        on_mpv_render_update(userdata);
    }
    assert!(state.event_pending.load(Ordering::Acquire));
    assert!(state.render_update_pending.load(Ordering::Acquire));

    assert!(state.event_pending.swap(false, Ordering::AcqRel));
    assert!(state.render_update_pending.swap(false, Ordering::AcqRel));
    assert!(!state.event_pending.load(Ordering::Acquire));
    assert!(!state.render_update_pending.load(Ordering::Acquire));
}

#[test]
fn mpv_hwdec_fallback_chain_normalizes_invalid_traversal_and_vendor_tokens() {
    let cases = [
        ("", vec!["vaapi", "auto", "no"]),
        ("   ", vec!["vaapi", "auto", "no"]),
        ("vaapi", vec!["vaapi", "auto", "no"]),
        ("  VAAPI-COPY  ", vec!["vaapi-copy", "vaapi", "auto", "no"]),
        ("nvdec", vec!["nvdec", "auto", "no"]),
        ("nvdec-copy", vec!["nvdec-copy", "auto", "no"]),
        ("vulkan", vec!["vulkan", "vaapi", "auto", "no"]),
        ("auto", vec!["auto", "no"]),
        ("auto-safe", vec!["auto", "no"]),
        ("auto-copy", vec!["auto-copy", "auto", "no"]),
        ("no", vec!["no"]),
        ("OFF", vec!["no"]),
        ("False", vec!["no"]),
        ("none", vec!["no"]),
        ("invalid;rm -rf /", vec!["vaapi", "auto", "no"]),
        ("../vaapi", vec!["vaapi", "auto", "no"]),
        ("vaapi\0no", vec!["vaapi", "auto", "no"]),
        ("unknown-gpu-decoder", vec!["vaapi", "auto", "no"]),
    ];
    for (input, expected) in cases {
        let chain = build_hwdec_fallback_chain(input);
        assert_eq!(chain, expected, "unexpected hwdec chain for {input:?}");
        assert_eq!(chain.last().copied(), Some("no"));
    }
}

#[test]
fn mpv_display_options_guard_non_finite_zoom_align_and_fit_modes() {
    for bad_zoom in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -0.0, -3.5] {
        let opts = FitDisplayOptions {
            fit_mode: WallpaperFitMode::Auto,
            align_x: f64::NAN,
            align_y: f64::NEG_INFINITY,
            zoom: bad_zoom,
            bg_color: "not-a-color".to_string(),
            blur_backdrop: true,
        };
        assert_eq!(opts.clamped_align_x(), 0.0);
        assert_eq!(opts.clamped_align_y(), 0.0);
        assert_eq!(opts.clamped_zoom(), 1.0);
        assert_eq!(opts.clamped_zoom().log2(), 0.0);
        assert_eq!(opts.sanitized_bg_hex(), DEFAULT_BG_HEX);
    }

    let low = FitDisplayOptions {
        zoom: f64::MIN_POSITIVE,
        align_x: -5.0,
        align_y: f64::INFINITY,
        ..FitDisplayOptions::default()
    };
    assert_eq!(low.clamped_zoom(), 0.5);
    assert!((low.clamped_zoom().log2() - (-1.0)).abs() < 1e-12);
    assert_eq!(low.clamped_align_x(), -1.0);
    assert_eq!(low.clamped_align_y(), 0.0);

    let high = FitDisplayOptions {
        zoom: f64::MAX,
        align_x: f64::NEG_INFINITY,
        align_y: 5.0,
        ..FitDisplayOptions::default()
    };
    assert_eq!(high.clamped_zoom(), 2.5);
    assert!(high.clamped_zoom().log2().is_finite());
    assert_eq!(high.clamped_align_x(), 0.0);
    assert_eq!(high.clamped_align_y(), 1.0);

    for mode in WallpaperFitMode::ALL {
        let scale = mpv_scale_properties(mode);
        assert!(scale.panscan.is_finite());
        assert!(matches!(scale.video_unscaled, "no" | "downscale-big"));
    }
    assert_eq!(mpv_scale_properties(WallpaperFitMode::Cover).panscan, 1.0);
    assert!(!mpv_scale_properties(WallpaperFitMode::Stretch).keepaspect);
    assert_eq!(
        mpv_scale_properties(WallpaperFitMode::Center).video_unscaled,
        "downscale-big"
    );

    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, None, Some((1920, 1080))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1920, 1080)), None),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((0, 1080)), Some((1920, 1080))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((1920, 1080)),
            Some((3840, 2160))
        ),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(
            WallpaperFitMode::Auto,
            Some((1080, 1920)),
            Some((1920, 1080))
        ),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Stretch, None, None),
        WallpaperFitMode::Stretch
    );
}
