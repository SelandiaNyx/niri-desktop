//! Unit & offscreen GTK4 tests for [`DynamicIslandSurface`]: state-adaptive flanking transport
//! controls (`Playing -> ±15s seek`, `Paused/Stopped -> Previous/Next`), scrubber readout, hover +
//! click promotion logic, and strict single-language copy purity (`ZhCn` & `EnUs`).

use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{MediaCommand, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::*;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::collect_widget_copy_strings;

fn sample_track(status: MprisPlaybackStatus, pos_secs: i64, len_secs: Option<i64>) -> MprisTrackInfo {
    MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.spotify".to_string(),
        player_identity: "Spotify".to_string(),
        title: "Nightcall".to_string(),
        artist: "Kavinsky".to_string(),
        album: "OutRun".to_string(),
        art_url: None,
        status,
        position_us: pos_secs * 1_000_000,
        length_us: len_secs.map(|s| s * 1_000_000),
    }
}

#[test]
fn side_actions_swap_cleanly_between_seek_when_playing_and_track_step_when_not_playing() {
    assert_eq!(
        resolve_island_side_actions(true),
        (
            IslandSideAction::SeekRelativeUs(-15_000_000),
            IslandSideAction::SeekRelativeUs(15_000_000),
        )
    );
    assert_eq!(
        resolve_island_side_actions(false),
        (
            IslandSideAction::TrackStep(MediaCommand::Previous),
            IslandSideAction::TrackStep(MediaCommand::Next),
        )
    );
}

#[test]
fn rail_pill_click_promotes_fresh_hover_instead_of_immediately_closing() {
    assert_eq!(
        resolve_rail_pill_click(false, None, 0),
        IslandPillClickOutcome::OpenPinned
    );
    assert_eq!(
        resolve_rail_pill_click(true, Some(IslandOpenTrigger::Hover), 120),
        IslandPillClickOutcome::PromoteHoverToPinned
    );
    assert_eq!(
        resolve_rail_pill_click(
            true,
            Some(IslandOpenTrigger::Hover),
            HOVER_CLICK_PROMOTE_WINDOW_MS + 50
        ),
        IslandPillClickOutcome::Close
    );
    assert_eq!(
        resolve_rail_pill_click(true, Some(IslandOpenTrigger::PinnedClick), 50),
        IslandPillClickOutcome::Close
    );
}

#[test]
fn dynamic_island_adaptive_buttons_progress_and_copy_purity() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.DynamicIslandUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.locale = UiLocale::ZhCn;

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let island = DynamicIslandSurface::new(&app, &model, ui_tx);

        // 1. Playing state: left = Rewind -15s, center = Pause, right = Forward +15s + scrubber visible
        model.mpris = Some(sample_track(MprisPlaybackStatus::Playing, 84, Some(225)));
        island.sync_from_model(&model);
        assert!(island.scrubber_box.property::<bool>("visible"));
        assert_eq!(island.elapsed_label.text().as_str(), "01:24");
        assert_eq!(island.total_label.text().as_str(), "03:45");
        assert!(island.left_seek_label.property::<bool>("visible"));
        assert!(island.right_seek_label.property::<bool>("visible"));
        assert_eq!(
            island.left_icon.icon_name().as_deref(),
            Some("media-seek-backward-symbolic")
        );
        assert_eq!(
            island.play_icon.icon_name().as_deref(),
            Some("media-playback-pause-symbolic")
        );
        assert_eq!(
            island.right_icon.icon_name().as_deref(),
            Some("media-seek-forward-symbolic")
        );

        // Clicking right (+15s) emits MprisSeekRelative(+15s) and optimistically updates elapsed to 01:39
        island.right_btn.emit_clicked();
        match ui_rx.try_recv().expect("seek forward event") {
            UiEvent::MprisSeekRelative {
                bus_name,
                offset_us,
            } => {
                assert_eq!(bus_name.as_deref(), Some("org.mpris.MediaPlayer2.spotify"));
                assert_eq!(offset_us, 15_000_000);
            }
            _ => panic!("expected MprisSeekRelative"),
        }
        assert_eq!(island.elapsed_label.text().as_str(), "01:39");

        // Clicking left (-15s) emits MprisSeekRelative(-15s) and updates back to 01:24
        island.left_btn.emit_clicked();
        match ui_rx.try_recv().expect("seek backward event") {
            UiEvent::MprisSeekRelative { offset_us, .. } => assert_eq!(offset_us, -15_000_000),
            _ => panic!("expected MprisSeekRelative"),
        }
        assert_eq!(island.elapsed_label.text().as_str(), "01:24");

        // 2. Paused / Stopped (finished playback): left = Previous, center = Play, right = Next!
        for finished_status in [MprisPlaybackStatus::Paused, MprisPlaybackStatus::Stopped] {
            model.mpris = Some(sample_track(finished_status, 225, Some(225)));
            island.sync_from_model(&model);
            assert!(!island.left_seek_label.property::<bool>("visible"));
            assert!(!island.right_seek_label.property::<bool>("visible"));
            assert_eq!(
                island.left_icon.icon_name().as_deref(),
                Some("media-skip-backward-symbolic")
            );
            assert_eq!(
                island.play_icon.icon_name().as_deref(),
                Some("media-playback-start-symbolic")
            );
            assert_eq!(
                island.right_icon.icon_name().as_deref(),
                Some("media-skip-forward-symbolic")
            );
            assert!(island.left_btn.is_sensitive());
            assert!(island.right_btn.is_sensitive());

            island.left_btn.emit_clicked();
            match ui_rx.try_recv().expect("previous event") {
                UiEvent::MprisPlayerControl { command, .. } => {
                    assert_eq!(command, MediaCommand::Previous);
                }
                _ => panic!("expected MprisPlayerControl(Previous)"),
            }
            island.right_btn.emit_clicked();
            match ui_rx.try_recv().expect("next event") {
                UiEvent::MprisPlayerControl { command, .. } => {
                    assert_eq!(command, MediaCommand::Next);
                }
                _ => panic!("expected MprisPlayerControl(Next)"),
            }
            island.play_btn.emit_clicked();
            match ui_rx.try_recv().expect("playpause event") {
                UiEvent::MprisPlayerControl { command, .. } => {
                    assert_eq!(command, MediaCommand::PlayPause);
                }
                _ => panic!("expected MprisPlayerControl(PlayPause)"),
            }
        }

        // 3. Strict single-language copy purity audit in both ZhCn and EnUs (active & idle)
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            model.snapshot.locale = loc;
            for track_opt in [
                None,
                Some(sample_track(MprisPlaybackStatus::Playing, 30, Some(180))),
                Some(sample_track(MprisPlaybackStatus::Stopped, 180, Some(180))),
            ] {
                model.mpris = track_opt;
                island.sync_from_model(&model);
                for (ctx, txt) in collect_widget_copy_strings(&island.window) {
                    if let Err(err) = validate_single_language_copy(loc, &txt) {
                        panic!("DynamicIsland locale {loc:?} violation at {ctx}: {txt:?} -> {err}");
                    }
                }
            }
        }

        island.window.set_visible(false);
    });
}
