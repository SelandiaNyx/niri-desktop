//! Spatial Rail tests covering cell dimension budgets, workspace/volume discrete scroll stepping,
//! and 4-edge × 3-width reflow invariants.

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_ipc::DockEdge;
use niridesk_sys::{StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::find_scroll_controller;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::rail::status_pills::resolve_volume_scroll_step;
use crate::surfaces::rail::workspaces::resolve_workspace_scroll_dir;
use crate::surfaces::rail::{RailCellDims, SpatialRailSurface};

#[test]
fn rail_cell_dims_stay_within_vertical_44_48_52_budgets() {
    for rail_w in [44, 48, 52] {
        let dims = RailCellDims::for_rail(rail_w);
        assert!(dims.cell_dim + 10 <= rail_w);
        assert!(dims.compact_record_dim + 12 <= rail_w);
        assert!(dims.pod_btn_dim + 14 <= rail_w);
    }
}

#[test]
fn workspace_scroll_direction_resolves_vertical_horizontal_and_deadzone() {
    assert_eq!(resolve_workspace_scroll_dir(0.0, 0.0), None);
    assert_eq!(resolve_workspace_scroll_dir(0.02, -0.04), None);
    assert_eq!(resolve_workspace_scroll_dir(0.0, 1.0), Some(1));
    assert_eq!(resolve_workspace_scroll_dir(0.0, -1.0), Some(-1));
    // Vertical axis takes priority on diagonal trackpad gestures
    assert_eq!(resolve_workspace_scroll_dir(0.8, -1.0), Some(-1));
    // Horizontal rail fallback when `|dx| > |dy|`
    assert_eq!(resolve_workspace_scroll_dir(1.0, 0.2), Some(1));
    assert_eq!(resolve_workspace_scroll_dir(-1.0, 0.0), Some(-1));
}

#[test]
fn volume_scroll_clamps_to_100_normal_and_150_overamp_bounds() {
    // Sub-threshold delta ignored
    assert_eq!(resolve_volume_scroll_step(0.01, 50, false), None);

    // Scroll up (`dy < 0`) adds +5% per notch; scroll down (`dy > 0`) subtracts 5%
    assert_eq!(resolve_volume_scroll_step(-1.0, 65, false), Some((70, 5)));
    assert_eq!(resolve_volume_scroll_step(1.0, 65, false), Some((60, -5)));

    // Multi-notch discrete event scales cleanly & clamps near bounds
    assert_eq!(resolve_volume_scroll_step(-2.0, 65, false), Some((75, 10)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 98, false), Some((100, 2)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 100, false), None);
    assert_eq!(resolve_volume_scroll_step(1.0, 3, false), Some((0, -3)));
    assert_eq!(resolve_volume_scroll_step(1.0, 0, false), None);

    // Over-amplification mode expands upper bound cleanly to 150%
    assert_eq!(resolve_volume_scroll_step(-1.0, 100, true), Some((105, 5)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 148, true), Some((150, 2)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 150, true), None);
}

#[test]
fn rail_scroll_controllers_are_attached_with_discrete_step_flags() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailScrollUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.audio_volume_percent = 95;
        model.audio.overamp_enabled = true;

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let rail = SpatialRailSurface::new(&app, &model, ui_tx);

        // Workspaces strip carries `BOTH_AXES | DISCRETE` and emits `StepWorkspace` on scroll
        let ws_scroll = find_scroll_controller(
            &rail.workspaces.workspaces_box,
            gtk4::EventControllerScrollFlags::BOTH_AXES
                | gtk4::EventControllerScrollFlags::DISCRETE,
        )
        .expect("workspaces_box must attach EventControllerScroll(BOTH_AXES | DISCRETE)");
        let handled = ws_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &1.0_f64]);
        assert!(handled);
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepWorkspace(1))));

        // Volume quick-status button carries `VERTICAL | DISCRETE`, syncs with model, and clamps
        // live GTK4 scroll signal emission to `[0..=150]` / `[0..=100]`.
        let vol_scroll = find_scroll_controller(
            &rail.controls.vol_btn,
            gtk4::EventControllerScrollFlags::VERTICAL | gtk4::EventControllerScrollFlags::DISCRETE,
        )
        .expect("vol_btn must attach EventControllerScroll(VERTICAL | DISCRETE)");
        assert_eq!(rail.controls.volume_state.get(), (95, true));

        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepVolume(5))));
        assert_eq!(rail.controls.volume_state.get(), (100, true));

        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepVolume(5))));
        assert_eq!(rail.controls.volume_state.get(), (105, true));

        model.snapshot.audio_volume_percent = 98;
        model.audio.overamp_enabled = false;
        rail.sync_from_model(&model);
        assert_eq!(rail.controls.volume_state.get(), (98, false));

        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepVolume(2))));
        assert_eq!(rail.controls.volume_state.get(), (100, false));

        // Further scroll-up at 100% (non-overamp) consumes the event without overshooting 100%.
        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(ui_rx.try_recv().is_err());

        // Monitor telemetry cells must intentionally carry ZERO scroll controllers
        for cell in &rail.telemetry.cells {
            assert!(
                find_scroll_controller(&cell.btn, gtk4::EventControllerScrollFlags::VERTICAL)
                    .is_none(),
                "telemetry cell must not react to scroll wheel"
            );
        }
    });
}

#[test]
fn four_edge_and_width_presets_reflow_clock_recording_workspaces_and_telemetry_cleanly() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailEdgeUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.recording_active = true;
        model.recording_elapsed_ms = 75_000;
        model.snapshot.unread_notifications = 12;

        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let mut rail = SpatialRailSurface::new(&app, &model, ui_tx);

        for rail_w in [44_u16, 48, 52] {
            model.theme.geometry.rail_width_px = rail_w;
            for (edge, expect_horiz) in [
                (DockEdge::Left, false),
                (DockEdge::Top, true),
                (DockEdge::Right, false),
                (DockEdge::Bottom, true),
            ] {
                model.snapshot.rail_edge = edge;
                rail.apply_geometry_and_edge(&model, false);
                assert_eq!(rail.is_inline_clock_visible(), expect_horiz);
                assert_eq!(
                    rail.root_orientation(),
                    if expect_horiz {
                        gtk4::Orientation::Horizontal
                    } else {
                        gtk4::Orientation::Vertical
                    }
                );

                // Recording pill must immediately swap between `"● 录制 01:15"` label and compact icon.
                let rec_child = rail
                    .center
                    .record_pill_btn
                    .child()
                    .expect("record pill child");
                assert_eq!(rec_child.downcast::<gtk4::Label>().is_ok(), expect_horiz);

                // Horizontal workspace pills must retain inner margins and horizontal pill_box orientation.
                let first_ws = rail
                    .workspaces
                    .workspaces_box
                    .first_child()
                    .expect("at least fallback workspace");
                let ws_pill = first_ws
                    .downcast::<gtk4::Button>()
                    .unwrap()
                    .child()
                    .unwrap()
                    .downcast::<gtk4::Box>()
                    .unwrap();
                assert_eq!(
                    ws_pill.orientation(),
                    if expect_horiz {
                        gtk4::Orientation::Horizontal
                    } else {
                        gtk4::Orientation::Vertical
                    }
                );
                assert_eq!(ws_pill.margin_start(), if expect_horiz { 6 } else { 0 });

                // Telemetry cells stay within compact `44px` horizontal rail budget (`<= 34px` for 2-line Instrument Strip + pod/rail chrome).
                let (_req_w, req_h) = rail.telemetry.cells[0].btn.size_request();
                if expect_horiz {
                    assert!(req_h <= 34 && req_h + 14 <= i32::from(rail_w));
                } else {
                    assert_eq!(req_h, -1);
                }
            }
        }
    });
}
