//! Unit tests for `mpris_controls` pure seek/timer/art/sanitization helpers and lifecycle safety.
//!
//! ## What This Module Owns
//! - Pure-Rust unit tests for compile-time constants, `seek_scale_secs_to_us`,
//!   `should_run_playback_timer`, `compute_tick_position_us`, `format_mpris_time_us`,
//!   `format_mpris_elapsed_total`, `validate_local_art_path`, and Bidi/whitespace/locale purity
//!   of `sanitize_mpris_text` / `sanitize_mpris_labels`.
//! - Existing GTK-thread lifecycle test validating transport routing, art generation invalidation,
//!   and unmapped timer suppression (skips gracefully when no display is available).
//! - Safety boundaries: zero `env::set_var`, zero hardcoded host paths, and tempdir cleanup.

use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{MediaCommand, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::super::{
    ALBUM_ART_CACHE_CAP, format_mpris_elapsed_total, format_mpris_time_us, validate_local_art_path,
};
use super::builders::seek_scale_secs_to_us;
use super::lifecycle::{compute_tick_position_us, should_run_playback_timer};
use super::{FALLBACK_ART_ICON, MediaTelemetrySection, PLAYBACK_TICK_SECS, SEEK_DEBOUNCE_MS};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::mpris_shared::{
    ALBUM_ART_SIZE_PX, MAX_MPRIS_ARTIST_CHARS, MAX_MPRIS_PLAYER_CHARS, MAX_MPRIS_TITLE_CHARS,
    sanitize_mpris_labels, sanitize_mpris_text,
};

/// `(scale_secs, length_us, expected_us)` case for [`seek_scale_secs_to_us`].
type SeekCase = (f64, i64, i64);
/// `(is_mapped, active_playing, active_length_us, expected)` case for [`should_run_playback_timer`].
type TimerGateCase = (bool, bool, Option<i64>, bool);
/// `(base_pos_us, elapsed, length_us, expected_us)` case for [`compute_tick_position_us`].
type TickCase = (i64, Duration, i64, i64);
/// `(pos_us, expected)` case for [`format_mpris_time_us`].
type TimeFormatCase = (i64, &'static str);

/// Exact canonical 17 Unicode Bidi override/isolate and invisible format scalar values.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Unicode whitespace characters that must collapse to single ASCII spaces before control stripping.
const UNICODE_WHITESPACE_SAMPLES: [char; 23] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
    '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{3000}',
];

const fn is_strictly_ascending_chars<const N: usize>(chars: [char; N]) -> bool {
    let mut i = 1;
    while i < N {
        if (chars[i - 1] as u32) >= (chars[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

fn empty_track() -> MprisTrackInfo {
    MprisTrackInfo {
        bus_name: String::from("org.mpris.MediaPlayer2.unit_test_player"),
        player_identity: String::new(),
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        art_url: None,
        status: MprisPlaybackStatus::Stopped,
        position_us: 0,
        length_us: None,
    }
}

#[test]
fn compile_time_invariants_hold() {
    const { assert!(!FALLBACK_ART_ICON.is_empty()) };
    const { assert!(SEEK_DEBOUNCE_MS > 0 && SEEK_DEBOUNCE_MS <= 1_000) };
    const { assert!(PLAYBACK_TICK_SECS == 1) };
    const { assert!(ALBUM_ART_CACHE_CAP == 4) };
    const { assert!(ALBUM_ART_SIZE_PX >= 16 && ALBUM_ART_SIZE_PX <= 128) };
    const { assert!(MAX_MPRIS_TITLE_CHARS > 0) };
    const { assert!(MAX_MPRIS_ARTIST_CHARS > 0) };
    const { assert!(MAX_MPRIS_PLAYER_CHARS > 0) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(is_strictly_ascending_chars(ALL_17_BIDI_CHARS)) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn seek_scale_secs_to_us_clamps_rounds_and_guards_extremes() {
    let len_us = 180_000_000;
    let cases: [SeekCase; 20] = [
        (0.0, len_us, 0),
        (-0.0, len_us, 0),
        (42.5, len_us, 42_500_000),
        (0.000_000_4, len_us, 0),
        (0.000_000_5, len_us, 1),
        (1.234_567_8, len_us, 1_234_568),
        (180.0, len_us, len_us),
        (-10.0, len_us, 0),
        (999.0, len_us, len_us),
        (1e20, len_us, len_us),
        (-1e20, len_us, 0),
        (f64::MAX, len_us, len_us),
        (f64::MIN, len_us, 0),
        (f64::MIN_POSITIVE, len_us, 0),
        (f64::NAN, len_us, 0),
        (f64::INFINITY, len_us, 0),
        (f64::NEG_INFINITY, len_us, 0),
        (10.0, 0, 0),
        (10.0, -5, 0),
        (10.0, i64::MIN, 0),
    ];
    for (secs, len, expected) in cases {
        assert_eq!(
            seek_scale_secs_to_us(secs, len),
            expected,
            "seek_scale_secs_to_us({secs:?}, {len})"
        );
    }
    assert_eq!(seek_scale_secs_to_us(1.0, i64::MAX), 1_000_000);
    assert_eq!(seek_scale_secs_to_us(1e20, i64::MAX), i64::MAX);
    assert_eq!(seek_scale_secs_to_us(1e-6, 1), 1);
}

#[test]
fn playback_timer_gate_covers_full_truth_table_and_length_bounds() {
    let cases: [TimerGateCase; 12] = [
        (true, true, Some(1), true),
        (true, true, Some(1_000_000), true),
        (true, true, Some(i64::MAX), true),
        (true, true, None, false),
        (true, true, Some(0), false),
        (true, true, Some(-1), false),
        (true, true, Some(i64::MIN), false),
        (false, true, Some(1_000_000), false),
        (true, false, Some(1_000_000), false),
        (false, false, Some(1_000_000), false),
        (false, true, None, false),
        (true, false, Some(0), false),
    ];
    for (mapped, playing, len_opt, expected) in cases {
        assert_eq!(
            should_run_playback_timer(mapped, playing, len_opt),
            expected,
            "should_run_playback_timer({mapped}, {playing}, {len_opt:?})"
        );
    }
}

#[test]
fn compute_tick_position_us_clamps_and_handles_overflow_edges() {
    let cases: [TickCase; 10] = [
        (10_000_000, Duration::from_secs(5), 60_000_000, 15_000_000),
        (58_000_000, Duration::from_secs(10), 60_000_000, 60_000_000),
        (-5_000_000, Duration::ZERO, 60_000_000, 0),
        (i64::MIN, Duration::from_secs(10), 60_000_000, 0),
        (i64::MAX, Duration::from_secs(1), i64::MAX, i64::MAX),
        (i64::MAX, Duration::from_secs(1), 60_000_000, 60_000_000),
        (0, Duration::from_micros(500), 1_000, 500),
        // Non-positive lengths are treated as unknown duration by `clamp_mpris_seek_position_us`.
        (10_000_000, Duration::from_secs(5), 0, 15_000_000),
        (10_000_000, Duration::from_secs(5), -10, 15_000_000),
        // When `elapsed.as_micros()` exceeds `i64::MAX`, saturate to `i64::MAX` and clamp to length.
        (10_000_000, Duration::MAX, 60_000_000, 60_000_000),
    ];
    for (base, elapsed, len, expected) in cases {
        assert_eq!(
            compute_tick_position_us(base, elapsed, len),
            expected,
            "compute_tick_position_us({base}, {elapsed:?}, {len})"
        );
    }
    assert_eq!(
        compute_tick_position_us(
            12_345,
            Duration::from_micros((i64::MAX as u64) + 1),
            60_000_000
        ),
        60_000_000
    );
    assert_eq!(
        compute_tick_position_us(10_000_000, Duration::MAX, 0),
        i64::MAX
    );
}

#[test]
fn format_mpris_time_and_elapsed_total_handle_bounds_and_hours() {
    let cases: [TimeFormatCase; 10] = [
        (i64::MIN, "00:00"),
        (-1_000_000, "00:00"),
        (0, "00:00"),
        (999_999, "00:00"),
        (1_000_000, "00:01"),
        (59_999_999, "00:59"),
        (60_000_000, "01:00"),
        (3_599_999_999, "59:59"),
        (3_600_000_000, "1:00:00"),
        (36_000_000_000, "10:00:00"),
    ];
    for (us, expected) in cases {
        assert_eq!(format_mpris_time_us(us), expected, "us={us}");
    }
    assert_eq!(
        format_mpris_elapsed_total(125_000_000, Some(60_000_000)),
        "01:00 / 01:00"
    );
    assert_eq!(
        format_mpris_elapsed_total(-5_000_000, Some(60_000_000)),
        "00:00 / 01:00"
    );
    assert_eq!(format_mpris_elapsed_total(12_000_000, None), "00:12 / 00:00");
    assert_eq!(
        format_mpris_elapsed_total(12_000_000, Some(0)),
        "00:12 / 00:00"
    );
    assert_eq!(
        format_mpris_elapsed_total(12_000_000, Some(-1)),
        "00:12 / 00:00"
    );
    assert!(format_mpris_time_us(i64::MAX).contains(':'));
}

#[test]
fn validate_local_art_path_rejects_remote_malformed_traversal_bidi_and_dirs() {
    let base = std::env::temp_dir().join(format!(
        "niridesk_mpris_art_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let dir_as_png = base.join("folder.png");
    let created = std::fs::create_dir_all(&dir_as_png).is_ok();

    let bad_urls = [
        "",
        "   \r\n\t\u{00A0}\u{3000}  ",
        "http://example.com/cover.png",
        "https://example.com/cover.png",
        "ftp://example.com/cover.jpg",
        "data:image/png;base64,iVBORw0KGgo=",
        "javascript:alert(1)",
        "file://remote.example/cover.png",
        "file://localhost%2Fcover.png",
        "file://relative/cover.png",
        "file:///no_such_dir/../cover.png",
        "file:///no_such_dir/%2e%2e/cover.png",
        "file:///no_such_dir/cover%00.png",
        "file:///no_such_dir/cover%.png",
        "file:///no_such_dir/cover%2.png",
        "file:///no_such_dir/cover%ZZ.png",
        "file:///no_such_dir/cover%FF.png",
        "file:///no_such_dir/cover.txt",
        "file:///no_such_dir/cover.svg",
        "file:///no_such_dir/noext",
        "file://localhost/no_such_dir/cover.png",
        "file:///no_such_dir/cover\u{202E}.png",
        "file:///no_such_dir/cover\x07.png",
    ];
    for url in bad_urls {
        assert!(validate_local_art_path(url).is_none(), "should reject {url:?}");
    }

    if created {
        let dir_url = format!("file://{}", dir_as_png.to_string_lossy());
        assert!(
            validate_local_art_path(&dir_url).is_none(),
            "directory with .png suffix must be rejected"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[test]
fn mpris_text_sanitization_and_fallback_labels_are_bidi_safe_and_locale_pure() {
    let mut all_bidi = String::new();
    for ch in ALL_17_BIDI_CHARS {
        all_bidi.push(ch);
    }
    assert_eq!(sanitize_mpris_text(&all_bidi, 64), "");

    let mut hostile = String::from("  Track");
    hostile.push_str(&all_bidi);
    for ch in UNICODE_WHITESPACE_SAMPLES {
        hostile.push(ch);
    }
    hostile.push_str("Name\x00\x07\x1b\x7f\u{0080}\u{009F}!  ");
    assert_eq!(sanitize_mpris_text(&hostile, 128), "Track Name!");
    assert_eq!(sanitize_mpris_text("", 32), "");
    assert_eq!(sanitize_mpris_text("abc", 0), "");
    assert_eq!(sanitize_mpris_text("abc", 1), "…");
    assert_eq!(sanitize_mpris_text("你好世界测试", 4), "你好世…");

    let mut dirty = empty_track();
    dirty.player_identity = all_bidi.clone();
    dirty.title = UNICODE_WHITESPACE_SAMPLES.into_iter().collect();
    dirty.artist = "\x00\x07\x1b\u{202E}".to_string();
    dirty.album = "\u{FEFF}\n\t".to_string();
    for loc in UiLocale::ALL {
        let labels = sanitize_mpris_labels(&dirty, loc);
        assert!(!labels.title_is_user_content);
        assert!(!labels.artist_is_user_content);
        assert!(!labels.subtitle_is_user_content);
        assert!(!labels.player_is_user_content);
        for txt in [
            labels.title.as_str(),
            labels.artist.as_str(),
            labels.subtitle.as_str(),
            labels.player_label.as_str(),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, txt),
                Ok(()),
                "copy violation ({loc:?}): {txt:?}"
            );
        }
    }
}

#[test]
fn mpris_controls_transport_art_gen_and_unmapped_timer_guard() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let Ok(store) = StateStore::open_in_memory() else {
            return;
        };
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let section = MediaTelemetrySection::build(&model, 8, "go-next-symbolic", &ui_tx);

        // No selected player -> generic UiEvent::MediaControl
        section.mpris_play_btn.emit_clicked();
        assert!(matches!(
            ui_rx.try_recv(),
            Ok(UiEvent::MediaControl(MediaCommand::PlayPause))
        ));

        // Selected player -> targeted UiEvent::MprisPlayerControl
        let bus = "org.mpris.MediaPlayer2.unit_test_player";
        *section.selected_bus.borrow_mut() = Some(bus.to_string());
        section.mpris_next_btn.emit_clicked();
        match ui_rx.try_recv() {
            Ok(UiEvent::MprisPlayerControl { bus_name, command }) => {
                assert_eq!(bus_name, bus);
                assert_eq!(command, MediaCommand::Next);
            }
            _ => panic!("expected UiEvent::MprisPlayerControl"),
        }

        // Unmapped surface never spawns a playback timer even when playing with positive length
        section.active_playing.set(true);
        section.active_length_us.set(Some(120_000_000));
        section.is_mapped.set(false);
        section.sync_playback_timer();
        assert!(section.playback_tick_id.borrow().is_none());

        // Invalid remote URL and None both bump art_gen and clear art_url_loaded
        let dummy_prev = format!(
            "file://{}/niridesk_prev_art.png",
            std::env::temp_dir().to_string_lossy()
        );
        let g0 = section.art_gen.get();
        *section.art_url_loaded.borrow_mut() = Some(dummy_prev);
        section.apply_album_art(Some("https://example.com/evil.png"));
        assert!(section.art_gen.get() > g0);
        assert!(section.art_url_loaded.borrow().is_none());

        let g1 = section.art_gen.get();
        section.apply_album_art(None);
        assert!(section.art_gen.get() > g1);
        assert!(section.art_url_loaded.borrow().is_none());
    });
}
