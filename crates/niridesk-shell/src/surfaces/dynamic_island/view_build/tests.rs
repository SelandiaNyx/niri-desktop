//! Unit tests for pure helpers and direct contracts of `dynamic_island::view_build`.
//!
//! - **Scope**: keyboard classification, focus-loss dismissal state machine, scrubber/seek math,
//!   default `IslandUiState` initialization, time formatting, player cycling under adversarial
//!   inputs, static UI copy locale purity, and canonical Bidi/control guards.
//! - **Environment**: pure Rust, zero GTK display init, zero hardcoded host paths, zero
//!   `env::set_var`.

use std::cell::Cell;
use std::time::Duration;

use niridesk_design::tokens::is_bidi_format_char;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{MediaCommand, UiLocale};
use niridesk_sys::dbus_services::{clamp_mpris_seek_position_us, cycle_mpris_player_bus};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo};

use super::controllers::{IslandKeyAction, classify_island_key, should_dismiss_on_active_change};
use super::scrubber::compute_scrub_target_us;
use super::state::IslandUiState;
use super::transport::compute_optimistic_seek_us;
use crate::surfaces::dynamic_island::types::{
    HOVER_CLICK_PROMOTE_WINDOW_MS, ISLAND_ART_SIZE_PX, ISLAND_SEEK_STEP_SECS, ISLAND_SEEK_STEP_US,
    ISLAND_WIDTH_PX, IslandOpenTrigger, IslandPillClickOutcome, IslandSideAction,
    resolve_island_side_actions, resolve_rail_pill_click,
};
use crate::surfaces::mpris_shared::format_mpris_time_us;

type FocusCell = Cell<bool>;
type ScrubCase = (f64, Option<i64>, Option<i64>);
type SeekCase = (i64, Option<Duration>, i64, Option<i64>, i64);
type DismissRow = (bool, bool, bool, bool, bool);
type KeyCase = (gdk4::Key, bool, IslandKeyAction);

/// Canonical 17 invisible Unicode Bidi override/isolate/mark and format characters.
const CANONICAL_BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Unicode whitespace scalars spanning ASCII, Latin-1, General Punctuation, and CJK spaces.
const UNICODE_WHITESPACE_SAMPLES: [char; 10] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{2003}', '\u{3000}',
];

const _: () = {
    assert!(CANONICAL_BIDI_17.len() == 17);
    assert!(ISLAND_SEEK_STEP_SECS == 15);
    assert!(ISLAND_SEEK_STEP_US == ISLAND_SEEK_STEP_SECS * 1_000_000);
    assert!(ISLAND_ART_SIZE_PX > 0);
    assert!(ISLAND_WIDTH_PX > ISLAND_ART_SIZE_PX);
    assert!(HOVER_CLICK_PROMOTE_WINDOW_MS > 0);

    let (play_l, play_r) = resolve_island_side_actions(true);
    assert!(matches!(
        (play_l, play_r),
        (
            IslandSideAction::SeekRelativeUs(-15_000_000),
            IslandSideAction::SeekRelativeUs(15_000_000),
        )
    ));
    let (pause_l, pause_r) = resolve_island_side_actions(false);
    assert!(matches!(
        (pause_l, pause_r),
        (
            IslandSideAction::TrackStep(MediaCommand::Previous),
            IslandSideAction::TrackStep(MediaCommand::Next),
        )
    ));

    assert!(matches!(
        resolve_rail_pill_click(false, None, 0),
        IslandPillClickOutcome::OpenPinned
    ));
    assert!(matches!(
        resolve_rail_pill_click(true, Some(IslandOpenTrigger::Hover), 0),
        IslandPillClickOutcome::PromoteHoverToPinned
    ));
    assert!(matches!(
        resolve_rail_pill_click(
            true,
            Some(IslandOpenTrigger::Hover),
            HOVER_CLICK_PROMOTE_WINDOW_MS.saturating_sub(1),
        ),
        IslandPillClickOutcome::PromoteHoverToPinned
    ));
    assert!(matches!(
        resolve_rail_pill_click(
            true,
            Some(IslandOpenTrigger::Hover),
            HOVER_CLICK_PROMOTE_WINDOW_MS,
        ),
        IslandPillClickOutcome::Close
    ));
    assert!(matches!(
        resolve_rail_pill_click(true, Some(IslandOpenTrigger::PinnedClick), 0),
        IslandPillClickOutcome::Close
    ));
};

fn make_track(bus_name: &str, identity: &str, title: &str) -> MprisTrackInfo {
    MprisTrackInfo {
        bus_name: bus_name.to_string(),
        player_identity: identity.to_string(),
        title: title.to_string(),
        artist: String::new(),
        album: String::new(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        position_us: 0,
        length_us: Some(60_000_000),
    }
}

#[test]
fn scrub_target_clamps_and_ignores_invalid_track_length() {
    let cases: &[ScrubCase] = &[
        // Invalid or non-positive track durations always yield None.
        (12.0, None, None),
        (12.0, Some(0), None),
        (12.0, Some(-1), None),
        (12.0, Some(-5), None),
        (12.0, Some(i64::MIN), None),
        (0.0, None, None),
        (f64::NAN, Some(0), None),
        (f64::INFINITY, Some(-10), None),
        (f64::NEG_INFINITY, Some(i64::MIN), None),
        // Non-finite and non-positive slider values.
        (f64::NAN, Some(60_000_000), Some(0)),
        (f64::NEG_INFINITY, Some(60_000_000), Some(0)),
        // `+INFINITY` clamps to end of track, matching `f64::MAX`.
        (f64::INFINITY, Some(60_000_000), Some(60_000_000)),
        (f64::INFINITY, Some(i64::MAX), Some(i64::MAX)),
        (-0.0, Some(60_000_000), Some(0)),
        (0.0, Some(60_000_000), Some(0)),
        (-0.000_001, Some(60_000_000), Some(0)),
        (-4.2, Some(60_000_000), Some(0)),
        // Rounding boundaries at microsecond resolution.
        (0.000_000_4, Some(60_000_000), Some(0)),
        (0.000_000_5, Some(60_000_000), Some(1)),
        (1.234_567_6, Some(60_000_000), Some(1_234_568)),
        (42.5, Some(60_000_000), Some(42_500_000)),
        // Exact end-of-track and upper-bound clamping.
        (59.999_999_6, Some(60_000_000), Some(60_000_000)),
        (60.0, Some(60_000_000), Some(60_000_000)),
        (120.0, Some(60_000_000), Some(60_000_000)),
        (f64::MAX, Some(60_000_000), Some(60_000_000)),
        // Shortest valid positive track length (1 microsecond).
        (0.0, Some(1), Some(0)),
        (0.000_000_4, Some(1), Some(0)),
        (0.000_000_6, Some(1), Some(1)),
        (0.000_001, Some(1), Some(1)),
        (1.0, Some(1), Some(1)),
        // Largest representable track length (`i64::MAX`).
        (0.0, Some(i64::MAX), Some(0)),
        (1.5, Some(i64::MAX), Some(1_500_000)),
        (9_223_372_036_855.0, Some(i64::MAX), Some(i64::MAX)),
        (f64::MAX, Some(i64::MAX), Some(i64::MAX)),
    ];

    for &(secs, len_us, expected) in cases {
        assert_eq!(
            compute_scrub_target_us(secs, len_us),
            expected,
            "compute_scrub_target_us({secs:?}, {len_us:?})"
        );
    }
}

#[test]
fn scrub_target_is_monotonic_for_sorted_finite_inputs() {
    let len = Some(60_000_000);
    let samples = [
        -100.0,
        -0.0,
        0.0,
        0.000_000_5,
        0.001,
        1.25,
        15.0,
        30.0,
        59.999_999,
        60.0,
        60.000_001,
        120.0,
        1e12,
    ];
    let mut prev = 0_i64;
    for secs in samples {
        let cur = compute_scrub_target_us(secs, len).expect("positive length yields Some");
        assert!(cur >= prev, "regression at {secs}: {cur} < {prev}");
        assert!(cur <= 60_000_000);
        prev = cur;
    }
}

#[test]
fn optimistic_seek_adds_elapsed_time_and_clamps_bounds() {
    let len = Some(90_000_000);
    let cases: &[SeekCase] = &[
        (10_000_000, Some(Duration::from_secs(5)), 15_000_000, len, 30_000_000),
        (85_000_000, Some(Duration::from_secs(2)), 15_000_000, len, 90_000_000),
        (5_000_000, None, -15_000_000, len, 0),
        // Sub-microsecond durations truncate to 0 us; exact 1 us increments by 1.
        (10_000, Some(Duration::from_nanos(999)), 0, len, 10_000),
        (10_000, Some(Duration::from_nanos(1_000)), 0, len, 10_001),
        // Unknown / non-positive lengths keep result non-negative and unbounded above.
        (5_000_000, Some(Duration::from_secs(10)), 15_000_000, None, 30_000_000),
        (5_000_000, Some(Duration::from_secs(10)), 15_000_000, Some(0), 30_000_000),
        (5_000_000, Some(Duration::from_secs(10)), 15_000_000, Some(-5), 30_000_000),
        (5_000_000, None, -15_000_000, Some(i64::MIN), 0),
        // Exact i64 saturation arithmetic.
        (i64::MAX, Some(Duration::from_secs(10)), i64::MAX, None, i64::MAX),
        (
            i64::MAX,
            Some(Duration::from_secs(10)),
            -15_000_000,
            None,
            i64::MAX - 15_000_000,
        ),
        (i64::MIN, None, 15_000_000, len, 0),
        (i64::MIN, Some(Duration::from_secs(1)), i64::MIN, len, 0),
        // Exact i64::MAX microsecond boundary succeeds; +1 us and Duration::MAX saturate to i64::MAX.
        (0, Some(Duration::from_micros(i64::MAX as u64)), 0, None, i64::MAX),
        (
            10_000_000,
            Some(Duration::from_micros((i64::MAX as u64) + 1)),
            5_000_000,
            len,
            90_000_000,
        ),
        (10_000_000, Some(Duration::MAX), 5_000_000, len, 90_000_000),
        (10_000_000, Some(Duration::MAX), 5_000_000, None, i64::MAX),
    ];

    for &(base_us, elapsed, offset_us, length_us, expected) in cases {
        assert_eq!(
            compute_optimistic_seek_us(base_us, elapsed, offset_us, length_us),
            expected,
            "compute_optimistic_seek_us({base_us}, {elapsed:?}, {offset_us}, {length_us:?})"
        );
        assert_eq!(
            clamp_mpris_seek_position_us(expected, length_us),
            expected,
            "output must already satisfy clamp_mpris_seek_position_us"
        );
    }
}

#[test]
fn classify_island_key_respects_slider_focus_and_shortcuts() {
    let cases: &[KeyCase] = &[
        (gdk4::Key::Escape, false, IslandKeyAction::Close),
        (gdk4::Key::Escape, true, IslandKeyAction::Close),
        (gdk4::Key::space, false, IslandKeyAction::PlayPause),
        (gdk4::Key::space, true, IslandKeyAction::PlayPause),
        (gdk4::Key::Left, false, IslandKeyAction::Left),
        (gdk4::Key::Right, false, IslandKeyAction::Right),
        (gdk4::Key::Left, true, IslandKeyAction::Ignore),
        (gdk4::Key::Right, true, IslandKeyAction::Ignore),
        // Unmapped navigation, editing, modifier, and character keys must be ignored.
        (gdk4::Key::Tab, false, IslandKeyAction::Ignore),
        (gdk4::Key::Tab, true, IslandKeyAction::Ignore),
        (gdk4::Key::ISO_Left_Tab, false, IslandKeyAction::Ignore),
        (gdk4::Key::Up, false, IslandKeyAction::Ignore),
        (gdk4::Key::Down, false, IslandKeyAction::Ignore),
        (gdk4::Key::Return, false, IslandKeyAction::Ignore),
        (gdk4::Key::KP_Enter, false, IslandKeyAction::Ignore),
        (gdk4::Key::KP_Space, false, IslandKeyAction::Ignore),
        (gdk4::Key::Home, false, IslandKeyAction::Ignore),
        (gdk4::Key::End, false, IslandKeyAction::Ignore),
        (gdk4::Key::Page_Up, false, IslandKeyAction::Ignore),
        (gdk4::Key::Page_Down, false, IslandKeyAction::Ignore),
        (gdk4::Key::BackSpace, false, IslandKeyAction::Ignore),
        (gdk4::Key::Delete, false, IslandKeyAction::Ignore),
        (gdk4::Key::a, false, IslandKeyAction::Ignore),
        (gdk4::Key::q, false, IslandKeyAction::Ignore),
        (gdk4::Key::Control_L, false, IslandKeyAction::Ignore),
        (gdk4::Key::Shift_L, false, IslandKeyAction::Ignore),
        (gdk4::Key::Alt_L, false, IslandKeyAction::Ignore),
        (gdk4::Key::Super_L, false, IslandKeyAction::Ignore),
        (gdk4::Key::VoidSymbol, false, IslandKeyAction::Ignore),
    ];

    for &(key, on_slider, expected) in cases {
        assert_eq!(
            classify_island_key(key, on_slider),
            expected,
            "classify_island_key({key:?}, {on_slider})"
        );
    }
}

#[test]
fn focus_loss_dismiss_truth_table_covers_all_eight_states() {
    let table: &[DismissRow] = &[
        // (is_visible, is_active, initial_had_focus, expected_dismiss, expected_had_focus)
        (false, false, false, false, false),
        (false, false, true, false, false),
        (false, true, false, false, false),
        (false, true, true, false, false),
        (true, false, false, false, false),
        (true, false, true, true, false),
        (true, true, false, false, true),
        (true, true, true, false, true),
    ];

    for &(visible, active, initial, exp_dismiss, exp_had) in table {
        let had_focus = FocusCell::new(initial);
        let dismiss = should_dismiss_on_active_change(visible, active, &had_focus);
        assert_eq!(
            (dismiss, had_focus.get()),
            (exp_dismiss, exp_had),
            "state=({visible}, {active}, {initial})"
        );
    }
}

#[test]
fn focus_loss_dismiss_handles_reopen_hide_and_active_flicker_sequences() {
    let had_focus = FocusCell::new(false);
    // Repeated active notifications while visible keep flag armed without dismissing.
    for _ in 0..3 {
        assert!(!should_dismiss_on_active_change(true, true, &had_focus));
        assert!(had_focus.get());
    }
    // Hiding while still active disarms so reopening unfocused never falsely closes.
    assert!(!should_dismiss_on_active_change(false, true, &had_focus));
    assert!(!had_focus.get());
    assert!(!should_dismiss_on_active_change(true, false, &had_focus));
    assert!(!had_focus.get());
    // Re-arm and dismiss cleanly across two consecutive cycles.
    for _ in 0..2 {
        assert!(!should_dismiss_on_active_change(true, true, &had_focus));
        assert!(should_dismiss_on_active_change(true, false, &had_focus));
        assert!(!should_dismiss_on_active_change(true, false, &had_focus));
    }
}

#[test]
fn island_ui_state_initializes_clean_defaults_for_all_locales() {
    for loc in UiLocale::ALL {
        let state = IslandUiState::new(loc);
        assert!(state.mpris_players.borrow().is_empty());
        assert!(state.selected_bus.borrow().is_none());
        assert!(state.active_bus.borrow().is_none());
        assert!(state.art_url_loaded.borrow().is_none());
        assert_eq!(state.art_gen.get(), 0);
        assert_eq!(state.base_pos_us.get(), 0);
        assert!(state.base_pos_at.borrow().is_none());
        assert!(state.active_length_us.get().is_none());
        assert!(!state.active_playing.get());
        assert!(!state.has_track.get());
        assert!(!state.is_mapped.get());
        assert!(!state.pointer_inside.get());
        assert!(!state.is_scrubbing.get());
        assert!(!state.had_active_focus.get());
        assert!(!state.suppress_seek_signals.get());
        assert!(state.seek_debounce_id.borrow().is_none());
        assert!(state.playback_tick_id.borrow().is_none());
        assert!(!state.pending_focus.get());
        assert_eq!(state.locale.get(), loc);
    }
}

#[test]
fn format_mpris_time_us_clamps_negative_and_formats_hour_boundaries() {
    assert_eq!(format_mpris_time_us(i64::MIN), "00:00");
    assert_eq!(format_mpris_time_us(-1), "00:00");
    assert_eq!(format_mpris_time_us(0), "00:00");
    assert_eq!(format_mpris_time_us(999_999), "00:00");
    assert_eq!(format_mpris_time_us(1_000_000), "00:01");
    assert_eq!(format_mpris_time_us(59_000_000), "00:59");
    assert_eq!(format_mpris_time_us(60_000_000), "01:00");
    assert_eq!(format_mpris_time_us(3_599_000_000), "59:59");
    assert_eq!(format_mpris_time_us(3_600_000_000), "1:00:00");
    assert_eq!(format_mpris_time_us(360_061_000_000), "100:01:01");
    // Ensure extreme positive i64 never panics or wraps negative.
    let huge = format_mpris_time_us(i64::MAX);
    assert!(huge.contains(':') && !huge.starts_with('-'));
}

#[test]
fn view_build_static_copy_passes_locale_purity_and_bidi_control_guards() {
    for loc in UiLocale::ALL {
        let static_copy = [
            tr(loc, "NiriDesk 灵动岛", "NiriDesk Dynamic Island"),
            tr(loc, "暂无活跃媒体播放", "No Active Media"),
            tr(
                loc,
                "启动播放器后可在此直接控制进度与切歌",
                "Start a player to control playback & progress",
            ),
            tr(loc, "空闲", "Idle"),
        ];
        for text in static_copy {
            validate_single_language_copy(loc, text)
                .unwrap_or_else(|e| panic!("view_build copy {text:?} ({loc}) -> {e}"));
            assert!(
                !text.chars().any(is_bidi_format_char),
                "unexpected Bidi char in {text:?}"
            );
            assert!(
                !text.chars().any(char::is_control),
                "unexpected control char in {text:?}"
            );
        }
    }
    for ch in CANONICAL_BIDI_17 {
        assert!(
            is_bidi_format_char(ch),
            "canonical Bidi guard missing for U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn cycle_mpris_player_bus_handles_exclusions_wrapping_and_adversarial_names() {
    assert_eq!(cycle_mpris_player_bus(&[], None, 1), None);

    let ws_str: String = UNICODE_WHITESPACE_SAMPLES.into_iter().collect();
    let bidi_str: String = CANONICAL_BIDI_17.into_iter().collect();
    let tracks = vec![
        make_track("org.mpris.MediaPlayer2.mpvpaper", "mpvpaper", "Wall"),
        make_track(
            "org.mpris.MediaPlayer2.player_a",
            &format!("Player{bidi_str}A"),
            &format!("Title{ws_str}One\0"),
        ),
        make_track("org.mpris.MediaPlayer2.niridesk-wallpaperd", "bg", "BG"),
        make_track("org.mpris.MediaPlayer2.player_b", "Player B", "Two"),
    ];

    assert_eq!(
        cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.player_a"), 1).as_deref(),
        Some("org.mpris.MediaPlayer2.player_b")
    );
    // Wraps forward and backward across eligible players, skipping excluded wallpaper buses.
    assert_eq!(
        cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.player_b"), 1).as_deref(),
        Some("org.mpris.MediaPlayer2.player_a")
    );
    assert_eq!(
        cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.player_a"), -1).as_deref(),
        Some("org.mpris.MediaPlayer2.player_b")
    );
    // Unknown/excluded current bus falls back cleanly to index 0 before stepping.
    assert_eq!(
        cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.missing"), 1).as_deref(),
        Some("org.mpris.MediaPlayer2.player_b")
    );
    // Only excluded wallpaper renderers yields None.
    let only_bg = vec![make_track(
        "org.mpris.MediaPlayer2.wallpaperengine",
        "WE",
        "Live",
    )];
    assert_eq!(cycle_mpris_player_bus(&only_bg, None, 1), None);
}
