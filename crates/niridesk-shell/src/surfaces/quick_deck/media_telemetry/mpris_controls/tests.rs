//! Unit tests for `mpris_controls` pure seek/timer helpers, art generation invalidation, and
//! transport/timer lifecycle safety invariants.
//!
//! ## What This Module Owns
//! - Pure-Rust unit tests for `seek_scale_secs_to_us`, `should_run_playback_timer`, and
//!   `compute_tick_position_us`.
//! - GTK-thread test validating transport event routing (`MediaControl` vs `MprisPlayerControl`),
//!   invalid/empty album art generation bumps, and idle timer suppression when unmapped.

use std::time::Duration;

use gtk4::prelude::*;
use niridesk_ipc::MediaCommand;
use niridesk_sys::{StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::builders::seek_scale_secs_to_us;
use super::lifecycle::{compute_tick_position_us, should_run_playback_timer};
use super::MediaTelemetrySection;
use crate::state::{ShellModel, UiEvent};

#[test]
fn seek_scale_secs_to_us_clamps_and_guards_non_finite_values() {
    let len_us = 180_000_000;
    assert_eq!(seek_scale_secs_to_us(0.0, len_us), 0);
    assert_eq!(seek_scale_secs_to_us(42.5, len_us), 42_500_000);
    assert_eq!(seek_scale_secs_to_us(-10.0, len_us), 0);
    assert_eq!(seek_scale_secs_to_us(999.0, len_us), len_us);
    assert_eq!(seek_scale_secs_to_us(f64::NAN, len_us), 0);
    assert_eq!(seek_scale_secs_to_us(f64::INFINITY, len_us), 0);
    assert_eq!(seek_scale_secs_to_us(f64::NEG_INFINITY, len_us), 0);
    assert_eq!(seek_scale_secs_to_us(10.0, 0), 0);
    assert_eq!(seek_scale_secs_to_us(10.0, -5), 0);
}

#[test]
fn playback_timer_gate_and_tick_position_clamp_cleanly() {
    assert!(should_run_playback_timer(true, true, Some(1_000_000)));
    assert!(!should_run_playback_timer(false, true, Some(1_000_000)));
    assert!(!should_run_playback_timer(true, false, Some(1_000_000)));
    assert!(!should_run_playback_timer(true, true, None));
    assert!(!should_run_playback_timer(true, true, Some(0)));
    assert!(!should_run_playback_timer(true, true, Some(-10)));

    assert_eq!(
        compute_tick_position_us(10_000_000, Duration::from_secs(5), 60_000_000),
        15_000_000
    );
    assert_eq!(
        compute_tick_position_us(58_000_000, Duration::from_secs(10), 60_000_000),
        60_000_000
    );
    assert_eq!(
        compute_tick_position_us(-5_000_000, Duration::ZERO, 60_000_000),
        0
    );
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
        let g0 = section.art_gen.get();
        *section.art_url_loaded.borrow_mut() = Some("file:///tmp/prev.png".to_string());
        section.apply_album_art(Some("https://example.com/evil.png"));
        assert!(section.art_gen.get() > g0);
        assert!(section.art_url_loaded.borrow().is_none());

        let g1 = section.art_gen.get();
        section.apply_album_art(None);
        assert!(section.art_gen.get() > g1);
        assert!(section.art_url_loaded.borrow().is_none());
    });
}
