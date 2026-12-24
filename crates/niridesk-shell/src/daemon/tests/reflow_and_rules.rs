//! 4-way `DockEdge` reflow, Niri-aware `Mod+I` Studio toggle, and `NotificationRuleEngine` tests.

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

        // Restore ephemeral flag before testing NotificationRuleEngine
        {
            let mut guard = coord.borrow_mut();
            guard.model.ephemeral = true;
            guard.model.notif_rules = NotificationRuleEngine::new(vec![
                NotificationRule {
                    id: "ignore-spam".to_string(),
                    name: "Ignore spam".to_string(),
                    enabled: true,
                    app_name_regex: Some("^SpamApp$".to_string()),
                    summary_regex: None,
                    body_regex: None,
                    category_regex: None,
                    desktop_entry_regex: None,
                    urgency_regex: None,
                    action: NotificationRuleAction::IgnoreCompletely,
                },
                NotificationRule {
                    id: "mute-chat".to_string(),
                    name: "Mute chat".to_string(),
                    enabled: true,
                    app_name_regex: Some("^QuietChat$".to_string()),
                    summary_regex: None,
                    body_regex: None,
                    category_regex: None,
                    desktop_entry_regex: None,
                    urgency_regex: None,
                    action: NotificationRuleAction::MuteToDrawer,
                },
                NotificationRule {
                    id: "force-crit".to_string(),
                    name: "Force critical".to_string(),
                    enabled: true,
                    app_name_regex: Some("^UrgentBot$".to_string()),
                    summary_regex: None,
                    body_regex: None,
                    category_regex: None,
                    desktop_entry_regex: None,
                    urgency_regex: None,
                    action: NotificationRuleAction::OverrideUrgency(2),
                },
            ]);
            let _ = guard.model.store.clear_notifications();
            guard.model.snapshot.unread_notifications = 0;
            guard.toast.clear_all();
            guard.toast.window.set_visible(false);

            // Ignored notification is neither archived nor shown as Toast
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "SpamApp".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "Ignored".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                101,
                true,
            );
            assert_eq!(guard.model.snapshot.unread_notifications, 0);
            assert!(!guard.toast.is_active());

            // MutePopup notification archives to drawer (unread == 1) without popping Toast!
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "QuietChat".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "Archived silently".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                102,
                true,
            );
            assert_eq!(guard.model.snapshot.unread_notifications, 1);
            assert!(!guard.toast.is_active());

            // OverrideUrgency(2) upgrades urgency from 0 -> 2 in SQLite store!
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "UrgentBot".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "Upgraded alert".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 0,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                103,
                false,
            );
            let latest = guard.model.store.list_notifications(1, false).unwrap();
            assert_eq!(latest[0].urgency, 2);
        }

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

        // 5. Verify Wave 3B-2: Toast expiry (`Expired`) + Drawer dismissal (`DismissedByUser`)
        //    emits D-Bus `NotificationClosed` exactly ONCE!
        while notif_sig_rx.try_recv().is_ok() {}
        {
            let mut guard = coord.borrow_mut();
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "Mail".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "New message".to_string(),
                    body: "Body".to_string(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 3000,
                },
                701,
                false,
            );
        }
        let archived_db_id = *coord.borrow().model.ext_id_to_db_id.get(&701).unwrap();
        // Toast expires (`db_id: -1`) -> emits `Expired` once
        handle_ui_event(
            &coord,
            UiEvent::DismissNotification {
                db_id: -1,
                external_id: Some(701),
                reason: crate::notifications_dbus::NotificationCloseReason::Expired,
            },
        );
        assert!(matches!(
            notif_sig_rx.try_recv(),
            Ok(OutboundNotificationSignal::Closed {
                id: 701,
                reason: crate::notifications_dbus::NotificationCloseReason::Expired
            })
        ));
        // Subsequent Drawer dismissal -> deletes DB row without duplicate D-Bus signal
        handle_ui_event(
            &coord,
            UiEvent::DismissNotification {
                db_id: archived_db_id,
                external_id: Some(701),
                reason: crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
            },
        );
        assert!(notif_sig_rx.try_recv().is_err());

        // Verify mixed-media wallpaper transitions (`external_active = true -> false`) and
        // `MonitorsChanged` guard + dynamic `DesktopAppsUpdated` cache/generation updates.
        handle_ui_event(
            &coord,
            UiEvent::WallpaperBackdropUpdated {
                image_path: None,
                external_active: true,
                fallback_notice: None,
            },
        );
        assert!(coord.borrow().wallpaper_external_active);
        coord.borrow_mut().wallpaper.suspend_for_external();
        assert!(!coord.borrow().wallpaper.window.is_visible());
        assert!(!coord.borrow().wallpaper.has_active_paintable());

        // Hotplug / DPMS wake while external renderer owns background must NOT re-map ours.
        handle_ui_event(&coord, UiEvent::MonitorsChanged);
        assert!(!coord.borrow().wallpaper.window.is_visible());

        // Switching back from external renderer (`external_active = false`) remaps cleanly
        // with an active non-blank paintable.
        handle_ui_event(
            &coord,
            UiEvent::WallpaperBackdropUpdated {
                image_path: None,
                external_active: false,
                fallback_notice: None,
            },
        );
        assert!(!coord.borrow().wallpaper_external_active);
        assert!(coord.borrow().wallpaper.window.is_visible());
        assert!(coord.borrow().wallpaper.has_active_paintable());
        coord.borrow().wallpaper.window.set_visible(false);

        let prev_app_gen = coord.borrow().model.desktop_apps_gen;
        let prev_omni_gen = coord.borrow().model.omni_data_gen;
        handle_ui_event(
            &coord,
            UiEvent::DesktopAppsUpdated(vec![DesktopAppEntry {
                desktop_id: "new-pkg.desktop".to_string(),
                desktop_path: PathBuf::from("/usr/share/applications/new-pkg.desktop"),
                name_en: "NewPkg".to_string(),
                name_zh: Some("新应用".to_string()),
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("application-x-executable".to_string()),
                exec_raw: "new-pkg".to_string(),
                exec_argv: vec!["new-pkg".to_string()],
                working_dir: None,
                categories: vec!["Utility".to_string()],
                keywords: Vec::new(),
                startup_wm_class: None,
                terminal: false,
                prefers_dgpu: false,
            }]),
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.model.desktop_apps.len(), 1);
            assert_eq!(guard.model.desktop_apps_gen, prev_app_gen + 1);
            assert_eq!(guard.model.omni_data_gen, prev_omni_gen + 1);
        }

        // 6. Verify `UiEvent::WirelessBatteriesUpdated` updates model, rail, and QuickDeck!
        let wb_snap = WirelessBatterySnapshot {
            devices: vec![WirelessBatteryDevice {
                id: "razer-da".to_string(),
                name: "Razer 无线鼠标".to_string(),
                kind: WirelessDeviceKind::Mouse,
                source: WirelessBatterySource::RazerHidraw,
                percent: Some(45),
                charging_state: WirelessChargingState::Discharging,
                needs_udev_permission: false,
                dev_path: Some("/dev/hidraw2".to_string()),
                vid_pid: Some("1532:00b2".to_string()),
                mac_address: None,
            }],
            unreported_peripherals: Vec::new(),
            bluez_experimental_enabled: Some(true),
            peripheral_udev_rule_installed: true,
            upower_available: true,
        };
        handle_ui_event(&coord, UiEvent::WirelessBatteriesUpdated(wb_snap.clone()));
        assert_eq!(coord.borrow().model.wireless_batteries, wb_snap);
        handle_ui_event(&coord, UiEvent::RefreshWirelessBatteries);

        handle_ui_event(
            &coord,
            UiEvent::WirelessBatteriesUpdated(WirelessBatterySnapshot::default()),
        );
        assert!(coord.borrow().model.wireless_batteries.devices.is_empty());

        // 7. Verify Wave 5 Track 4: `OpenStudioCard` IPC dispatch, validation, Niri focus routing,
        //    and Omni-Ray `UiEvent::OpenStudioCard` closing Omni-Ray cleanly!
        while cmd_rx.try_recv().is_ok() {}
        {
            let mut guard = coord.borrow_mut();
            guard.model.ephemeral = false;
            guard.model.niri.connected = true;
            guard.model.niri.windows.clear();
        }
        let resp_ok = handle_ipc_request(
            &coord,
            DaemonRequest::OpenStudioCard {
                tab: StudioTab::PerformanceGaming,
                card_id: "perf-scx-silicon".to_string(),
            },
        );
        assert_eq!(
            resp_ok,
            DaemonResponse::SurfaceState {
                surface: "niridesk-studio".to_string(),
                visible: true,
            }
        );
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudioCard {
                tab: StudioTab::PerformanceGaming,
                ref card_id
            }) if card_id == "perf-scx-silicon"
        ));

        let resp_bad = handle_ipc_request(
            &coord,
            DaemonRequest::OpenStudioCard {
                tab: StudioTab::Home,
                card_id: "INVALID/ID".to_string(),
            },
        );
        assert!(matches!(
            resp_bad,
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            }
        ));
        assert!(cmd_rx.try_recv().is_err());

        // When Studio window is open on Niri, OpenStudioCard also emits FocusWindow
        coord.borrow_mut().model.niri.windows.insert(
            777,
            NiriWindow {
                id: 777,
                title: Some("NiriDesk Studio".to_string()),
                app_id: Some(STUDIO_APP_ID.to_string()),
                pid: Some(9010),
                workspace_id: Some(1),
                is_focused: false,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout::default(),
                focus_timestamp: None,
            },
        );
        handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        handle_ui_event(
            &coord,
            UiEvent::OpenStudioCard {
                tab: StudioTab::NetworkRemote,
                card_id: "net-vpn".to_string(),
            },
        );
        assert!(!coord.borrow().is_omniray_open());
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudioCard {
                tab: StudioTab::NetworkRemote,
                ref card_id
            }) if card_id == "net-vpn"
        ));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(777))
        ));
        assert!(cmd_rx.try_recv().is_err());

        // QuickDeck deep-jump (plus Studio on another Niri workspace) must retire QuickDeck
        // frame-clock-safely (`has_pending_unmap`) AND synchronously clear `pending_kb_modes`
        // BEFORE dispatching `OpenStudioCard` -> `FocusWindow`.
        coord
            .borrow_mut()
            .model
            .niri
            .windows
            .get_mut(&777)
            .unwrap()
            .workspace_id = Some(3);
        coord.borrow_mut().model.snapshot.active_workspace_id = Some(1);
        assert!(ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::QuickDeck,
            SurfaceAction::Open,
            false,
        ));
        assert!(coord.borrow().is_quick_deck_open());
        while cmd_rx.try_recv().is_ok() {}
        handle_ui_event(
            &coord,
            UiEvent::OpenStudioCard {
                tab: StudioTab::AudioCapture,
                card_id: "audio-master".to_string(),
            },
        );
        assert!(!coord.borrow().is_quick_deck_open());
        assert!(coord.borrow().has_pending_unmap("niridesk-deck"));
        assert!(coord.borrow().pending_kb_modes.is_empty());
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudioCard {
                tab: StudioTab::AudioCapture,
                ref card_id
            }) if card_id == "audio-master"
        ));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(777))
        ));

        coord.borrow_mut().model.ephemeral = true;

        // 8. Verify `MonkeyAction::HealthMetrics` preserves active deferred unmaps without
        //    force-bumping `surface_unmap_seq` or mid-frame unmapping closed surfaces.
        assert!(ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::AiDrawer,
            SurfaceAction::Open,
            false,
        ));
        assert!(!ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::AiDrawer,
            SurfaceAction::Close,
            false,
        ));
        let seq_after_close = coord
            .borrow()
            .surface_unmap_seq
            .get("niridesk-ai")
            .copied()
            .unwrap();
        assert!(coord.borrow().has_pending_unmap("niridesk-ai"));
        let health_resp = super::ipc_dispatch::handle_ipc_request(
            &coord,
            niridesk_ipc::DaemonRequest::MonkeyProbe(niridesk_ipc::MonkeyAction::HealthMetrics),
        );
        assert!(matches!(
            health_resp,
            niridesk_ipc::DaemonResponse::MonkeyReport(ref rep) if rep.ok
        ));
        assert_eq!(
            coord.borrow().surface_unmap_seq.get("niridesk-ai").copied(),
            Some(seq_after_close),
            "HealthMetrics must not cancel/overwrite an active deferred unmap"
        );
        assert!(coord.borrow().has_pending_unmap("niridesk-ai"));
    });
}

