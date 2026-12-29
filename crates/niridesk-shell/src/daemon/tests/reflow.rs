//! 4-way `DockEdge` reflow, `RailStyle` switching, Niri-aware `Mod+I` Studio toggle,
//! `sync_tag` pruning, Omni-Ray mode idempotency, and sibling overlay mutual exclusion tests.
//! Notification rule and IPC/health assertions are delegated to `rules` to keep both modules concise.

use super::*;

#[test]
fn four_way_dock_edge_reflow_studio_mod_i_and_notification_rules_are_exact() {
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
            .application_id("org.niridesk.Shell.UnitLifecycle")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_visible = false;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
        let (notif_sig_tx, mut notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(64);

        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        // 1. Verify 4-way DockEdge instant orientation & clock layout flip
        for (edge, expect_horiz) in [
            (DockEdge::Left, false),
            (DockEdge::Top, true),
            (DockEdge::Right, false),
            (DockEdge::Bottom, true),
        ] {
            handle_ui_event(&coord, UiEvent::SetDockEdge(edge));
            let guard = coord.borrow();
            assert_eq!(guard.model.snapshot.rail_edge, edge);
            assert!(guard.rail.has_edge_class(edge));
            assert_eq!(
                guard.rail.root_orientation(),
                if expect_horiz {
                    gtk4::Orientation::Horizontal
                } else {
                    gtk4::Orientation::Vertical
                }
            );
            assert_eq!(guard.rail.is_inline_clock_visible(), expect_horiz);
        }

        // 1b. Verify live `SetRailStyle` switching between `FloatingIslands` and `UnifiedSpine`
        //     plus independent telemetry island toggle without breaking widget integrity.
        handle_ui_event(
            &coord,
            UiEvent::SetRailStyle {
                style: RailStyle::UnifiedSpine,
                show_telemetry: Some(false),
            },
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.model.snapshot.rail_style, RailStyle::UnifiedSpine);
            assert!(!guard.model.snapshot.rail_show_telemetry);
            assert_eq!(guard.rail.rail_style(), RailStyle::UnifiedSpine);
            assert!(guard.rail.island_should_be_visible("niridesk-rail"));
            assert!(!guard.rail.island_should_be_visible("niridesk-rail-center"));
            assert!(!guard.rail.island_should_be_visible("niridesk-rail-telemetry"));
        }
        handle_ui_event(
            &coord,
            UiEvent::SetRailStyle {
                style: RailStyle::FloatingIslands,
                show_telemetry: Some(true),
            },
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.model.snapshot.rail_style, RailStyle::FloatingIslands);
            assert!(guard.model.snapshot.rail_show_telemetry);
            assert_eq!(guard.rail.rail_style(), RailStyle::FloatingIslands);
            assert!(guard.rail.island_should_be_visible("niridesk-rail"));
            assert!(guard.rail.island_should_be_visible("niridesk-rail-center"));
            assert!(guard.rail.island_should_be_visible("niridesk-rail-telemetry"));
            assert!(guard.rail.island_should_be_visible("niridesk-rail-end"));
        }

        // 2. Verify non-ephemeral `Mod+I` Studio single-press open/focus/tab-switch/close + exit reaper!
        {
            let mut guard = coord.borrow_mut();
            guard.model.ephemeral = false;
            guard.model.niri.connected = true;
            guard.model.niri.windows.clear();
        }
        while cmd_rx.try_recv().is_ok() {}

        // Press 1 when absent on Niri -> ALWAYS opens immediately!
        let vis1 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis1);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudio(None))
        ));

        // Studio closes via `X` / `Esc` -> `StudioProcessExited` clears stale open flag immediately!
        handle_ui_event(&coord, UiEvent::StudioProcessExited { pid: Some(9001) });
        assert!(
            !coord
                .borrow()
                .open_interactive
                .contains("niridesk-studio")
        );

        // Next single press of `Mod+I` opens Studio on the 1st press!
        let vis2 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis2);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudio(None))
        ));

        // Simulate Studio window present on Niri but UNFOCUSED -> `Mod+I` focuses it!
        coord.borrow_mut().model.niri.windows.insert(
            555,
            NiriWindow {
                id: 555,
                title: Some("NiriDesk Studio".to_string()),
                app_id: Some(STUDIO_APP_ID.to_string()),
                pid: Some(9002),
                workspace_id: Some(1),
                is_focused: false,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout::default(),
                focus_timestamp: None,
            },
        );
        let vis3 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis3);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(555))
        ));

        // Simulate Studio window FOCUSED -> `Studio(Some(tab))` switches tab & keeps open,
        // while `Studio(None)` closes cleanly!
        coord
            .borrow_mut()
            .model
            .niri
            .windows
            .get_mut(&555)
            .unwrap()
            .is_focused = true;
        let vis4 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(Some(StudioTab::NetworkBluetooth)),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis4);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudio(Some(StudioTab::NetworkBluetooth)))
        ));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(555))
        ));

        let vis5 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(!vis5);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::CloseWindow(555))
        ));
        // Graceful Niri window close: must NOT immediately SIGKILL via `CloseStudio` while window exists.
        assert!(cmd_rx.try_recv().is_err());

        // Restore ephemeral flag and verify NotificationRuleEngine
        super::rules::assert_notification_rules(&coord);

        // 3. Verify `sync_tag` map pruning on DismissNotification, `SetOmniMode` idempotency,
        //    `AiNewConversation` clearing `active_ai_request_id`, and `SetWallpaper` seq bump!
        {
            let mut guard = coord.borrow_mut();
            guard.model.sync_tag_to_ext_id.clear();
            guard.model.ext_id_to_db_id.clear();
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "Vol".to_string(),
                    replaces_id: 0,
                    sync_tag: Some("vol-osd".to_string()),
                    app_icon: String::new(),
                    summary: "Volume 50%".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                42,
                false,
            );
            assert_eq!(guard.model.sync_tag_to_ext_id.get("vol-osd"), Some(&42));
            let db_id = *guard.model.ext_id_to_db_id.get(&42).unwrap();
            drop(guard);

            handle_ui_event(
                &coord,
                UiEvent::DismissNotification {
                    db_id,
                    external_id: Some(42),
                    reason: crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                },
            );
            assert!(!coord.borrow().model.ext_id_to_db_id.contains_key(&42));
            assert!(!coord.borrow().model.sync_tag_to_ext_id.contains_key("vol-osd"));
        }

        // Clicking active Omni-Ray mode chip (`SetOmniMode`) keeps Omni-Ray open!
        handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Clipboard));
        assert!(coord.borrow().is_omniray_open());
        assert_eq!(coord.borrow().omniray.current_mode(), OmniMode::Clipboard);

        // `AiNewConversation` clears `active_ai_request_id`
        coord.borrow_mut().active_ai_request_id = Some(99);
        handle_ui_event(&coord, UiEvent::AiNewConversation);
        assert_eq!(coord.borrow().active_ai_request_id, None);

        // `SetWallpaper` bumps `niridesk-wallpaper` unmap sequence
        let seq_before = coord
            .borrow()
            .surface_unmap_seq
            .get("niridesk-wallpaper")
            .copied()
            .unwrap_or(0);
        handle_ui_event(&coord, UiEvent::SetWallpaper("/nonexistent/wp.png".to_string()));
        let seq_after = coord
            .borrow()
            .surface_unmap_seq
            .get("niridesk-wallpaper")
            .copied()
            .unwrap_or(0);
        assert!(seq_after > seq_before);

        // 4. Verify Wave 3B-1: sibling overlay mutual exclusion, QuickDeck section expansion,
        //    slider sync preserving expanders, Polkit priority, and `EyeCareMode` CSS cache key!
        handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());

        handle_ui_event(&coord, UiEvent::OpenQuickDeck(QuickDeckSection::Wifi));
        assert!(coord.borrow().is_quick_deck_open());
        assert!(!coord.borrow().is_omniray_open());
        assert_eq!(
            coord.borrow().quick_deck.expanded_section(),
            QuickDeckSection::Wifi
        );
        assert!(coord.borrow().model.wifi_scanning);

        // Dragging volume updates slider without collapsing expanded Wi-Fi section
        handle_ui_event(&coord, UiEvent::SetVolumePercent(77));
        assert_eq!(coord.borrow().model.snapshot.audio_volume_percent, 77);
        assert_eq!(
            coord.borrow().quick_deck.expanded_section(),
            QuickDeckSection::Wifi
        );

        // Opening Notifications closes QuickDeck
        let notif_open = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Notifications,
            SurfaceAction::Open,
            false,
        );
        assert!(notif_open);
        assert!(!coord.borrow().is_quick_deck_open());

        // Polkit stays open when non-modal overlay opens
        handle_ui_event(
            &coord,
            UiEvent::PolkitPromptRequested(niridesk_sys::PolkitAuthPrompt {
                cookie: "wave3b1-cookie".to_string(),
                action_id: "org.freedesktop.policykit.exec".to_string(),
                message: "Authenticate".to_string(),
                icon_name: String::new(),
                details: HashMap::new(),
                candidate_users: vec!["testuser".to_string()],
                default_user: "testuser".to_string(),
            }),
        );
        assert!(coord.borrow().is_polkit_open());
        handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        assert!(coord.borrow().is_polkit_open());

        // `css_cache` starts lazy (1 active provider), grows on theme change, and caps at LRU(2)
        let cache_before = coord.borrow().css_cache.len();
        assert_eq!(cache_before, 1);
        coord
            .borrow_mut()
            .apply_theme_and_settings_live(ThemeUpdateParams {
                eye_care: Some("standard".to_string()),
                ..ThemeUpdateParams::default()
            })
            .unwrap();
        assert!(coord.borrow().css_cache.len() > cache_before);
        assert_eq!(coord.borrow().css_cache.len(), 2);
        let first_provider = coord.borrow().css_provider.clone();
        coord
            .borrow_mut()
            .apply_theme_and_settings_live(ThemeUpdateParams {
                dark: Some(false),
                ..ThemeUpdateParams::default()
            })
            .unwrap();
        assert!(
            coord.borrow().css_cache.len() <= super::theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES,
            "dynamic CSS provider cache must stay bounded at MAX_DYNAMIC_CSS_CACHE_ENTRIES ({})",
            super::theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES
        );
        // Switching back to the prior polarity hits the expanded LRU cache with zero reparse.
        coord
            .borrow_mut()
            .apply_theme_and_settings_live(ThemeUpdateParams {
                dark: Some(true),
                ..ThemeUpdateParams::default()
            })
            .unwrap();
        assert_eq!(coord.borrow().css_provider, first_provider);

        super::rules::assert_toast_wallpaper_wireless_ipc_and_health(
            &coord,
            &mut cmd_rx,
            &mut notif_sig_rx,
        );
    });
}
