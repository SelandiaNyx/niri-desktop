//! `NotificationRuleEngine`, single-emission Toast expiry/dismissal, mixed-media wallpaper
//! transitions, wireless battery updates, `OpenStudioCard` IPC dispatch, and `HealthMetrics`
//! deferred-unmap preservation helpers invoked from `reflow`.

use std::cell::RefCell;
use std::rc::Rc;

use super::*;

pub(super) fn assert_notification_rules(coord: &Rc<RefCell<ShellCoordinator>>) {
    // Restore ephemeral flag before testing NotificationRuleEngine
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
    let latest = guard.model.store.notifications().next().unwrap();
    assert_eq!(latest.urgency, 2);
}

pub(super) fn assert_toast_wallpaper_wireless_ipc_and_health(
    coord: &Rc<RefCell<ShellCoordinator>>,
    cmd_rx: &mut mpsc::UnboundedReceiver<BackendCommand>,
    notif_sig_rx: &mut mpsc::UnboundedReceiver<OutboundNotificationSignal>,
) {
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
    // Exercise the actual timer contract. Expiration ends the action lifetime only.
    handle_ui_event(
        coord,
        UiEvent::DismissNotification {
            db_id: archived_db_id,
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
    assert!(
        coord
            .borrow()
            .model
            .store
            .notifications()
            .any(|r| r.id == archived_db_id)
    );
    // Subsequent Drawer dismissal -> deletes DB row without duplicate D-Bus signal
    handle_ui_event(
        coord,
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
        coord,
        UiEvent::WallpaperBackdropUpdated {
            image_path: None,
            external_active: true,
            fallback_notice: None,
        },
    );
    assert!(coord.borrow().wallpaper.renderer_active());
    coord.borrow_mut().wallpaper.suspend_for_external();
    assert!(!coord.borrow().wallpaper.window.is_visible());
    assert!(!coord.borrow().wallpaper.has_active_paintable());

    // Hotplug / DPMS wake while external renderer owns background must NOT re-map ours.
    handle_ui_event(coord, UiEvent::MonitorsChanged);
    assert!(!coord.borrow().wallpaper.window.is_visible());

    // Switching back from external renderer (`external_active = false`) remaps cleanly
    // with an active non-blank paintable.
    handle_ui_event(
        coord,
        UiEvent::WallpaperBackdropUpdated {
            image_path: None,
            external_active: false,
            fallback_notice: None,
        },
    );
    assert!(!coord.borrow().wallpaper.renderer_active());
    assert!(coord.borrow().wallpaper.window.is_visible());
    assert!(coord.borrow().wallpaper.has_active_paintable());
    coord.borrow().wallpaper.window.set_visible(false);

    let prev_app_gen = coord.borrow().model.desktop_apps_gen;
    let prev_omni_gen = coord.borrow().model.omni_data_gen;
    handle_ui_event(
        coord,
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
            level: None,
            needs_udev_permission: false,
            dev_path: Some("/dev/hidraw2".to_string()),
            vid_pid: Some("1532:00b2".to_string()),
            mac_address: None,
        }],
        unreported_peripherals: Vec::new(),
        upower_available: true,
    };
    handle_ui_event(coord, UiEvent::WirelessBatteriesUpdated(wb_snap.clone()));
    assert_eq!(coord.borrow().model.wireless_batteries, wb_snap);
    handle_ui_event(coord, UiEvent::RefreshWirelessBatteries);

    handle_ui_event(
        coord,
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
        coord,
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
        coord,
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
    handle_ui_event(coord, UiEvent::SetOmniMode(OmniMode::Apps));
    assert!(coord.borrow().is_omniray_open());
    handle_ui_event(
        coord,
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
        coord,
        &ShellSurface::QuickDeck,
        SurfaceAction::Open,
        false,
    ));
    assert!(coord.borrow().is_quick_deck_open());
    while cmd_rx.try_recv().is_ok() {}
    handle_ui_event(
        coord,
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

    // The read-only handshake must never authorize this normal desktop.
    // No stress action may start even when a client skips the handshake.
    {
        use niridesk_ipc::{DaemonRequest, DaemonResponse, ErrorCode, MonkeyAction};
        let probe = |action| {
            super::ipc_dispatch::handle_ipc_request(coord, DaemonRequest::MonkeyProbe(action))
        };
        assert_eq!(
            probe(MonkeyAction::ProbeSession),
            DaemonResponse::ProbeSession { pid: std::process::id(), ephemeral: false }
        );
        for action in [
            MonkeyAction::NotificationFlood { count: 1, urgency: 1 },
            MonkeyAction::RapidSurfaceToggle { surface: ShellSurface::Clipboard, iterations: 1 },
            MonkeyAction::ThemeCycleStep { preset_id: "test".into(), dark: true },
            MonkeyAction::SyntheticKey { surface: ShellSurface::Launcher, keyval: 1, modifiers: 0 },
            MonkeyAction::SyntheticPointer {
                surface: ShellSurface::AiDrawer, x: 0.0, y: 0.0, button: None, scroll_dy: None,
            },
        ] {
            assert!(matches!(
                probe(action),
                DaemonResponse::Error { code: ErrorCode::UnsupportedOperation, .. }
            ));
        }
    }
    coord.borrow_mut().model.ephemeral = true;

    // 8. Verify `MonkeyAction::HealthMetrics` preserves active deferred unmaps without
    //    force-bumping `surface_unmap_seq` or mid-frame unmapping closed surfaces.
    assert!(ShellCoordinator::set_surface_visibility(
        coord,
        &ShellSurface::AiDrawer,
        SurfaceAction::Open,
        false,
    ));
    assert!(!ShellCoordinator::set_surface_visibility(
        coord,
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
        coord,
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
}
