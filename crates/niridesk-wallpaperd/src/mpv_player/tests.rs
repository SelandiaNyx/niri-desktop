//! Unit tests for headless `libmpv` lifecycle, bounded entry-path tracking, callbacks, and
//! pure-Rust `hwdec`/fit/display guard contracts.
//!
//! - **Owns**: Offline unit tests for `mpv_player::{lifecycle, types}` and the `crate::fit`
//!   contracts consumed by `mpv_player::{lifecycle, controls_render}`.
//! - **Does NOT own**: Live EGL/GLES swapchain rendering.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use super::types::{
    MAX_PENDING_LOAD_PATHS, MAX_TRACKED_ENTRY_PATHS, MpvCallbackState, USERDATA_HWDEC_CURRENT,
    USERDATA_VIDEO_HEIGHT, USERDATA_VIDEO_WIDTH, mpv_get_proc_address, on_mpv_render_update,
    on_mpv_wakeup, track_entry_path,
};
use super::*;
use crate::fit::{
    DEFAULT_BG_HEX, FitDisplayOptions, WallpaperFitMode, build_hwdec_fallback_chain,
    mpv_scale_properties, resolve_effective_fit_mode, sanitize_bg_hex,
};

const CANONICAL_BIDI_INVISIBLE: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const C0_DEL_C1_CONTROLS: [char; 65] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{007F}', '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{0085}', '\u{0086}',
    '\u{0087}', '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{008D}', '\u{008E}',
    '\u{008F}', '\u{0090}', '\u{0091}', '\u{0092}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}',
    '\u{0097}', '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{009C}', '\u{009D}', '\u{009E}',
    '\u{009F}',
];

const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(CANONICAL_BIDI_INVISIBLE.len() == 17);
    assert!(C0_DEL_C1_CONTROLS.len() == 65);
    assert!(UNICODE_WS_18.len() == 18);
};

struct PipeGuard([c_int; 2]);

impl PipeGuard {
    fn new_nonblocking() -> Self {
        let mut fds = [0_i32; 2];
        // SAFETY: `fds` is a valid writable 2-element array for `pipe2`.
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        assert_eq!(rc, 0, "pipe2 failed");
        Self(fds)
    }

    fn read_fd(&self) -> c_int { self.0[0] }
    fn write_fd(&self) -> c_int { self.0[1] }
}

impl Drop for PipeGuard {
    fn drop(&mut self) {
        // SAFETY: Both descriptors are owned exclusively by this guard and closed once.
        unsafe { let _ = libc::close(self.0[0]); let _ = libc::close(self.0[1]); }
    }
}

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

#[test]
fn unicode_char_sets_and_hwdec_bg_hex_handle_17_bidi_65_controls_and_18_ws() {
    let bidi_set: HashSet<char> = CANONICAL_BIDI_INVISIBLE.into_iter().collect();
    let ctrl_set: HashSet<char> = C0_DEL_C1_CONTROLS.into_iter().collect();
    let ws_set: HashSet<char> = UNICODE_WS_18.into_iter().collect();
    assert_eq!(bidi_set.len(), 17);
    assert_eq!(ctrl_set.len(), 65);
    assert_eq!(ws_set.len(), 18);
    assert!(ctrl_set.iter().all(|c| c.is_control()));
    assert!(ws_set.iter().all(|c| !c.is_control() && !c.is_ascii() && c.is_whitespace()));

    for ch in CANONICAL_BIDI_INVISIBLE {
        let hw = format!("{ch}no{ch}");
        assert_eq!(build_hwdec_fallback_chain(&hw), vec!["vaapi", "auto", "no"]);
        assert_eq!(sanitize_bg_hex(&format!("{ch}#ff00aa")), DEFAULT_BG_HEX);
        assert_eq!(sanitize_bg_hex(&format!("#{ch}ff00aa")), DEFAULT_BG_HEX);
    }
    for ch in C0_DEL_C1_CONTROLS {
        let hw = format!("{ch}no{ch}");
        let bg = format!("{ch}#ABCDEF{ch}");
        if ch.is_whitespace() {
            // `\t`, `\n`, `\x0B`, `\x0C`, `\r`, and C1 NEL (`\u{0085}`) are stripped by `trim()`.
            assert_eq!(build_hwdec_fallback_chain(&hw), vec!["no"]);
            assert_eq!(sanitize_bg_hex(&bg), "#abcdef");
        } else {
            assert_eq!(build_hwdec_fallback_chain(&hw), vec!["vaapi", "auto", "no"]);
            assert_eq!(sanitize_bg_hex(&bg), DEFAULT_BG_HEX);
        }
        assert_eq!(sanitize_bg_hex(&format!("#ab{ch}def")), DEFAULT_BG_HEX);
    }
    for ch in UNICODE_WS_18 {
        assert_eq!(build_hwdec_fallback_chain(&format!("{ch}no{ch}")), vec!["no"]);
        assert_eq!(
            build_hwdec_fallback_chain(&format!("{ch}NVDEC{ch}")),
            vec!["nvdec", "auto", "no"]
        );
        assert_eq!(build_hwdec_fallback_chain(&format!("{ch}{ch}")), vec!["vaapi", "auto", "no"]);
        assert_eq!(sanitize_bg_hex(&format!("{ch}#123456{ch}")), "#123456");
        assert_eq!(sanitize_bg_hex(&format!("#12{ch}456")), DEFAULT_BG_HEX);
    }

    assert_eq!(sanitize_bg_hex("#80AaBbCc"), "#aabbcc");
    for bad_hex in ["#abc", "#12345", "#1234567", "#123456789", "#gggggg", ""] {
        assert_eq!(sanitize_bg_hex(bad_hex), DEFAULT_BG_HEX, "bad_hex={bad_hex:?}");
    }
}

#[test]
fn mpv_callbacks_write_wakeup_pipe_and_handle_invalid_fd_and_null_proc() {
    let pipe = PipeGuard::new_nonblocking();
    let state = MpvCallbackState {
        render_update_pending: AtomicBool::new(false),
        event_pending: AtomicBool::new(false),
        wakeup_fd: Some(pipe.write_fd()),
    };
    let userdata = (&state as *const MpvCallbackState).cast_mut().cast::<c_void>();

    // SAFETY: `state` lives on stack and `pipe` owns both open non-blocking FDs.
    unsafe {
        on_mpv_wakeup(userdata);
        on_mpv_render_update(userdata);
    }
    assert!(state.event_pending.load(Ordering::Acquire));
    assert!(state.render_update_pending.load(Ordering::Acquire));

    let mut buf = [0_u8; 4];
    // SAFETY: `buf` is valid writable storage of length 4; `read_fd` is non-blocking.
    let n = unsafe { libc::read(pipe.read_fd(), buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
    assert_eq!(n, 2);
    assert_eq!(&buf[..2], &[1, 1]);

    // Invalid FD must fail silently without panicking while still setting atomic flags.
    let bad_state = MpvCallbackState {
        render_update_pending: AtomicBool::new(false),
        event_pending: AtomicBool::new(false),
        wakeup_fd: Some(-1),
    };
    let bad_ptr = (&bad_state as *const MpvCallbackState).cast_mut().cast::<c_void>();
    // SAFETY: `bad_state` lives on stack; `libc::write(-1, ..)` safely returns EBADF.
    unsafe {
        on_mpv_wakeup(bad_ptr);
        on_mpv_render_update(bad_ptr);
    }
    assert!(bad_state.event_pending.load(Ordering::Acquire));
    assert!(bad_state.render_update_pending.load(Ordering::Acquire));

    // SAFETY: Null symbol name is explicitly guarded to return NULL.
    assert!(unsafe { mpv_get_proc_address(ptr::null_mut(), ptr::null()) }.is_null());
}

#[test]
fn headless_mpv_controls_error_paths_bounds_and_fit_threshold_edges() {
    use WallpaperFitMode::{Auto, Contain, Cover};
    assert_eq!(resolve_effective_fit_mode(Auto, Some((1250, 1000)), Some((1000, 1000))), Cover);
    assert_eq!(resolve_effective_fit_mode(Auto, Some((1251, 1000)), Some((1000, 1000))), Contain);
    assert_eq!(resolve_effective_fit_mode(Auto, Some((1920, 0)), Some((1920, 1080))), Contain);
    assert_eq!(resolve_effective_fit_mode(Auto, Some((1920, 1080)), Some((0, 0))), Contain);

    let cfg = MpvInitConfig {
        hwdec: "  \u{00A0}\u{3000}  ".to_string(),
        headless_audio_null: true,
        muted: true,
        volume: 255,
        speed: f64::NAN,
        finite_playback: false,
    };
    let mut player = MpvPlayer::new(&cfg, None).expect("headless init should succeed");
    assert_eq!(player.requested_hwdec(), "vaapi");
    assert!(!player.has_render_context());
    assert!(!player.is_paused());
    assert_eq!(player.current_path(), None);
    assert_eq!(player.active_hwdec(), None);
    assert_eq!(player.video_dims(), None);
    assert!(!player.has_rendered_frame_for_current());
    assert!(!player.take_render_update_pending());
    // Note: `mpv_observe_property` in `MpvPlayer::new` can set `event_pending` asynchronously;
    // verify `has_pending_work()` tracks both atomic flags directly without racing libmpv's thread.
    player.callbacks.event_pending.store(false, Ordering::Release);
    assert!(!player.has_pending_work());
    player.callbacks.render_update_pending.store(true, Ordering::Release);
    assert!(player.has_pending_work());
    assert!(player.take_render_update_pending());
    assert!(!player.has_pending_work());

    // Interior NUL must fail before mutating player state.
    player.video_width = Some(1920);
    player.video_height = Some(1080);
    player.current_path = Some("prev.mp4".into());
    assert!(matches!(player.load_file("bad\0path.mp4"), Err(MpvError::InvalidString)));
    assert_eq!(player.current_path(), Some("prev.mp4"));
    assert_eq!(player.video_dims(), Some((1920, 1080)));
    assert!(player.pending_load_paths.is_empty());

    // Pending load queue stays bounded at `MAX_PENDING_LOAD_PATHS` (64).
    for i in 0..MAX_PENDING_LOAD_PATHS {
        player.pending_load_paths.push_back(format!("queued-{i}.mp4"));
    }
    player.load_file("nonexistent-newest.mp4").expect("async loadfile queues");
    assert_eq!(player.pending_load_paths.len(), MAX_PENDING_LOAD_PATHS);
    assert_eq!(player.pending_load_paths.front().map(String::as_str), Some("queued-1.mp4"));
    assert_eq!(player.pending_load_paths.back().map(String::as_str), Some("nonexistent-newest.mp4"));
    assert_eq!(player.video_dims(), None);

    // NOTE: `MpvPlayer::stop()` (controls_render.rs:48-62) clears `current_path`,
    // `pending_load_paths`, `entry_paths`, `active_entry_id`, and `has_rendered_frame_for_current`,
    // but does NOT clear `video_width` / `video_height` (unlike `load_file()` lines 41-42),
    // leaving stale `video_dims()` until the next `load_file()`.
    player.video_width = Some(1920);
    player.video_height = Some(1080);
    player.active_entry_id = Some(7);
    player.entry_paths.insert(7, "prev.mp4".into());
    player.has_rendered_frame_for_current = true;
    player.stop().expect("stop should succeed");
    assert_eq!(player.current_path(), None);
    assert!(player.pending_load_paths.is_empty());
    assert!(player.entry_paths.is_empty());
    assert_eq!(player.active_entry_id, None);
    assert!(!player.has_rendered_frame_for_current());
    assert_eq!(player.video_dims(), Some((1920, 1080)));

    // NOTE: `set_hwdec` (controls_render.rs:94-103) and `MpvPlayer::new` (lifecycle.rs:90-94)
    // store raw trimmed input in `requested_hwdec` even when it contains Bidi/NUL chars, while
    // `build_hwdec_fallback_chain` safely normalizes the value sent to libmpv.
    player.set_hwdec("  \u{202E}no  ").expect("fallback chain normalizes Bidi input");
    assert_eq!(player.requested_hwdec(), "\u{202E}no");
    player.set_hwdec("vaapi\0bad").expect("fallback chain strips invalid NUL token");
    assert_eq!(player.requested_hwdec(), "vaapi\0bad");
    player.set_hwdec("\u{3000}").expect("Unicode WS resets to vaapi");
    assert_eq!(player.requested_hwdec(), "vaapi");

    for bad_speed in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, 99.0] {
        player.set_speed(bad_speed).expect("speed should clamp safely");
    }
    player.set_audio(false, 255).expect("volume clamps to 100");
    player.set_finite_playback(true).expect("finite playback sets loop-file=no");
    assert!(player.finite_playback);
    player.set_paused(true).expect("pause updates state");
    assert!(player.is_paused());

    // SAFETY: `render_ctx` is NULL, so render/swap/free methods are safe no-ops without GL.
    unsafe {
        assert!(!player.render_to_fbo(0, 1920, 1080, true).expect("null ctx returns false"));
        assert!(!player.render_to_fbo(0, 0, 1080, true).expect("zero width returns false"));
        assert!(!player.render_to_fbo(0, i32::MIN, 10, true).expect("neg width returns false"));
        player.report_swap();
        player.free_render_context();
    }
}
