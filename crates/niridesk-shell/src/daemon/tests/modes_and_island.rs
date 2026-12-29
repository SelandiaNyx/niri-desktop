//! Desktop scene mode, deferred drawer sync, and Dynamic Island daemon lifecycle tests.

use super::*;

#[test]
fn desktop_mode_legacy_request_only_navigates_and_preserves_all_fields() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _enter = rt.enter();

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.DesktopModeFixTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let user_state = UserDesktopState {
            night_light: niridesk_sys::apps_and_store::MigratedNightLightState {
                enabled: false,
                kelvin: 3650,
                schedule: true,
                start_hour: 20,
                end_hour: 6,
            },
            ..UserDesktopState::default()
        };
        let mut model = ShellModel::new(true, store, user_state);
        model.snapshot.rail_visible = false;
        model.snapshot.dnd_enabled = false;
        model.night_light_enabled = false;
        model.night_light_kelvin = 3650;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::unavailable(),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);

        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        for action in ["focus", "gaming", "presentation", "eco", "undo"] {
            let response = handle_ipc_request(
                &coord,
                DaemonRequest::DesktopMode {
                    action: action.into(),
                },
            );
            assert!(
                matches!(response,DaemonResponse::Ack{message} if message=="scene_review_requested")
            );
        }
        let response = handle_ipc_request(
            &coord,
            DaemonRequest::DesktopMode {
                action: "unknown".into(),
            },
        );
        assert!(matches!(
            response,
            DaemonResponse::Error {
                code: niridesk_ipc::ErrorCode::InvalidArgument,
                ..
            }
        ));
        let g = coord.borrow();
        assert!(!g.model.snapshot.dnd_enabled);
        assert!(!g.model.night_light_enabled);
        assert_eq!(g.model.night_light_kelvin, 3650);
        assert!(g.model.user_state.night_light.schedule);
        assert!(!g.model.snapshot.rail_visible);
        while let Ok(cmd) = cmd_rx.try_recv() {
            assert!(!matches!(
                cmd,
                BackendCommand::SetNightLight { .. }
                    | BackendCommand::ReviewIdle { .. }
                    | BackendCommand::Performance(_)
                    | BackendCommand::OpenStudioCard { .. }
            ));
        }
    });
}

#[test]
fn hidden_drawers_defer_sync_rail_reports_strip_rebuild_and_scene_does_not_leak_osd_suppression() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.Stage5FixUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::unavailable(),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);
        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        // 1. Rail `apply_geometry_and_edge` returns `true` when edge/style changes (strips rebuilt)
        //    and `false` on repeated unchanged calls; `sync_non_strip_from_model` updates cleanly.
        {
            let mut g = coord.borrow_mut();
            g.model.snapshot.rail_edge = DockEdge::Right;
            let s = &mut *g;
            assert!(s.rail.apply_geometry_and_edge(&s.model, false));
            assert!(!s.rail.apply_geometry_and_edge(&s.model, false));
            s.rail.sync_non_strip_from_model(&s.model);
            s.model.snapshot.rail_edge = DockEdge::Left;
            assert!(s.rail.apply_geometry_and_edge(&s.model, false));
        }

        // 2. Hidden `QuickDeck` & `NotificationDrawer` mark dirty flags instead of eager rebuild.
        coord.borrow_mut().quick_deck_dirty = false;
        handle_ui_event(&coord, UiEvent::SetPerfMode(PerfMode::Performance));
        assert!(coord.borrow().quick_deck_dirty);

        coord.borrow_mut().quick_deck_dirty = false;
        coord.borrow_mut().notif_drawer_dirty = false;
        handle_ui_event(&coord, UiEvent::ToggleDnd);
        assert!(coord.borrow().quick_deck_dirty);
        assert!(coord.borrow().notif_drawer_dirty);

        coord.borrow_mut().quick_deck_dirty = false;
        handle_ui_event(&coord, UiEvent::ToggleIdleInhibit);
        assert!(coord.borrow().quick_deck_dirty);

        coord.borrow_mut().notif_drawer_dirty = false;
        let _ = handle_ipc_request(
            &coord,
            DaemonRequest::SetClockTimezone {
                sync_with_system: true,
                timezone: None,
            },
        );
        assert!(coord.borrow().notif_drawer_dirty);

        // Legacy navigation cannot suppress unrelated OSDs.
        assert!(!super::ipc_dispatch::is_sub_osd_suppressed());
        let _ = handle_ipc_request(
            &coord,
            DaemonRequest::DesktopMode {
                action: "focus".into(),
            },
        );
        assert!(!super::ipc_dispatch::is_sub_osd_suppressed());
    });
}

#[test]
fn dynamic_island_daemon_lifecycle_click_promote_sibling_exclusion_and_stage_projection() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.DynamicIslandDaemonTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::unavailable(),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);
        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        // 1. Finished (`Stopped`) track stays present in Stage rail projection with 100% progress.
        handle_ui_event(
            &coord,
            UiEvent::MprisUpdated(Some(MprisTrackInfo {
                bus_name: "org.mpris.MediaPlayer2.mpv".to_string(),
                player_identity: "mpv".to_string(),
                title: "Encore".to_string(),
                artist: "Artist".to_string(),
                album: String::new(),
                art_url: None,
                status: MprisPlaybackStatus::Stopped,
                position_us: 180_000_000,
                length_us: Some(180_000_000),
            })),
        );
        {
            let g = coord.borrow();
            let stage_state = super::stage_rail_bridge::build_stage_rail_state(&g.model);
            assert!(stage_state.media_present);
            assert!(!stage_state.media_playing);
            assert_eq!(stage_state.media_label.as_deref(), Some("Encore"));
            assert_eq!(stage_state.media_progress_permille, Some(1000));
            assert!(!stage_state.media_island_open);
        }

        // 2. Clicking the rail pill expands Dynamic Island in PinnedClick mode & flips stage highlight.
        handle_ui_event(&coord, UiEvent::DynamicIslandRailClick);
        {
            let g = coord.borrow();
            assert!(g.is_dynamic_island_open());
            assert_eq!(
                g.island_open_trigger,
                Some(crate::surfaces::dynamic_island::IslandOpenTrigger::PinnedClick)
            );
            let stage_state = super::stage_rail_bridge::build_stage_rail_state(&g.model);
            assert!(stage_state.media_island_open);
        }

        // 3. Opening QuickDeck mutually excludes Dynamic Island cleanly.
        let _ = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::QuickDeck,
            SurfaceAction::Open,
            false,
        );
        assert!(coord.borrow().is_quick_deck_open());
        assert!(!coord.borrow().is_dynamic_island_open());

        // 4. Fresh Hover open + immediate rail click promotes Hover -> PinnedClick (does NOT slam shut).
        {
            let mut g = coord.borrow_mut();
            g.island_open_trigger =
                Some(crate::surfaces::dynamic_island::IslandOpenTrigger::Hover);
        }
        let _ = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::DynamicIsland,
            SurfaceAction::Open,
            false,
        );
        assert!(coord.borrow().is_dynamic_island_open());
        assert!(!coord.borrow().is_quick_deck_open());
        assert_eq!(
            coord.borrow().island_open_trigger,
            Some(crate::surfaces::dynamic_island::IslandOpenTrigger::Hover)
        );
        handle_ui_event(&coord, UiEvent::DynamicIslandRailClick);
        assert!(coord.borrow().is_dynamic_island_open());
        assert_eq!(
            coord.borrow().island_open_trigger,
            Some(crate::surfaces::dynamic_island::IslandOpenTrigger::PinnedClick)
        );

        // 5. Clicking rail pill again collapses cleanly.
        handle_ui_event(&coord, UiEvent::DynamicIslandRailClick);
        assert!(!coord.borrow().is_dynamic_island_open());
        assert_eq!(coord.borrow().island_open_trigger, None);
    });
}

#[test]
fn desktop_mode_delegates_osd_to_stage_without_waking_gtk_osd() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.DesktopModeStageOsdParityTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(false, store, UserDesktopState::default());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::unavailable(),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let (event_tx, _event_rx) = broadcast::channel(32);
        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        {
            let mut g = coord.borrow_mut();
            g.stage_rail_active = true;
            g.stage_osd_disabled = false;
        }

        // A legacy caller may navigate. Only a confirmed result emits
        // the desktop-mode pill.
        let response = handle_ipc_request(
            &coord,
            DaemonRequest::DesktopMode {
                action: "focus".into(),
            },
        );
        assert!(matches!(response, DaemonResponse::Ack { .. }));
        let mut opened = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                BackendCommand::OpenStudioCard {
                    tab: niridesk_ipc::StudioTab::Home,
                    card_id,
                } => {
                    assert_eq!(card_id, "home-modes");
                    opened = true;
                }
                BackendCommand::Performance(_)
                | BackendCommand::ReviewIdle { .. }
                | BackendCommand::SetNightLight { .. } => {
                    panic!("navigation must not change settings")
                }
                _ => {}
            }
        }
        assert!(opened);
        coord
            .borrow()
            .present_desktop_mode_osd("focus", coord.borrow().model.locale());
        assert!(
            !coord.borrow().osd.is_active(),
            "GTK4 OSD must remain inactive when Stage OSD delegation is enabled"
        );
        let mut saw_stage_show_osd = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            if matches!(
                cmd,
                BackendCommand::StageRequest(ref req)
                    if matches!(**req, niridesk_ipc::stage::StageRequest::ShowOsd { .. })
            ) {
                saw_stage_show_osd = true;
            }
        }
        assert!(
            saw_stage_show_osd,
            "expected DesktopMode('focus') to delegate OSD via StageRequest::ShowOsd"
        );
    });
}
