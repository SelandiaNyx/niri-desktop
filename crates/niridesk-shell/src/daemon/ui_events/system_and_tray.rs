//! Wi-Fi, BlueZ, wireless batteries, performance/desktop modes, theme/DND/idle, calendar, SNI tray, power & Polkit events.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use niridesk_ipc::{DaemonEvent, OsdPayload, UiLocale};

use super::super::domain_pipelines::{
    handle_ai_ui_event, handle_app_or_clipboard_event, handle_media_or_capture_event,
    handle_notification_ui_event, handle_wallpaper_ui_event,
};
use super::super::ipc_dispatch;
use super::super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::super::theme_engine::schedule_deferred_theme_housekeeping;
use super::super::{STUDIO_APP_ID, ShellCoordinator};
use super::{apply_perf_state_change, retire_polkit_locked};
use crate::state::{BackendCommand, UiEvent, next_archetype_preset_id};

pub(super) fn handle_system_and_tray_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::WifiConnectNeedsAuth(ssid) => {
            let guard = rc_coord.borrow();
            let loc = guard.model.locale();
            let label = match loc {
                UiLocale::ZhCn => format!("连接 {ssid} 需要密码，请在 Studio 网络页输入"),
                UiLocale::EnUs => format!("{ssid} requires a password — open Studio Network"),
            };
            guard.osd.show_payload(&OsdPayload::Custom {
                icon: "network-wireless-encrypted-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::ToggleWifiRadio => {
            let mut guard = rc_coord.borrow_mut();
            let cur = guard
                .model
                .network_status
                .as_ref()
                .is_none_or(|s| s.wifi_enabled);
            let next = !cur;
            if let Some(ref mut st) = guard.model.network_status {
                st.wifi_enabled = next;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard.backend.send(BackendCommand::SetWifiEnabled(next));
        }
        UiEvent::RefreshWifiScan => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.wifi_scanning = true;
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard.backend.send(BackendCommand::RequestWifiScan);
        }
        UiEvent::ConnectWifiSsid(ssid) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ConnectWifi { ssid });
        }
        UiEvent::DisconnectWifi => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::DisconnectWifi);
        }
        UiEvent::ToggleBluetoothPower => {
            let mut guard = rc_coord.borrow_mut();
            let cur = guard
                .model
                .bluetooth
                .adapter
                .as_ref()
                .is_some_and(|a| a.powered);
            let next = !cur;
            if let Some(ref mut ad) = guard.model.bluetooth.adapter {
                ad.powered = next;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard
                .backend
                .send(BackendCommand::SetBluetoothPowered(next));
        }
        UiEvent::RefreshBluetooth => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::RefreshBluetooth);
        }
        UiEvent::ToggleBluetoothDevice {
            object_path,
            connect,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::SetBluetoothDeviceConnected {
                    object_path,
                    connect,
                });
        }
        UiEvent::RefreshWirelessBatteries => {
            rc_coord
                .borrow_mut()
                .maybe_refresh_wireless_batteries(Duration::from_millis(150));
        }
        UiEvent::CyclePerfMode => {
            let mut guard = rc_coord.borrow_mut();
            let next = guard.model.snapshot.perf_mode.next();
            apply_perf_state_change(&mut guard, Some(next), None);
        }
        UiEvent::SetPerfMode(mode) => {
            let mut guard = rc_coord.borrow_mut();
            apply_perf_state_change(&mut guard, Some(mode), None);
        }
        UiEvent::SetPerfModeAndAuto { mode, auto_enabled } => {
            let mut guard = rc_coord.borrow_mut();
            apply_perf_state_change(&mut guard, Some(mode), auto_enabled);
        }
        UiEvent::TogglePerfAuto => {
            let mut guard = rc_coord.borrow_mut();
            let next_auto = !guard.model.snapshot.perf_auto;
            apply_perf_state_change(&mut guard, None, Some(next_auto));
        }
        UiEvent::SetPerfAuto(enabled) => {
            let mut guard = rc_coord.borrow_mut();
            apply_perf_state_change(&mut guard, None, Some(enabled));
        }
        UiEvent::ApplyDesktopMode(action) => {
            // `handle_ui_event` holds no `RefCell` borrow on `rc_coord` here, so forwarding
            // directly into `handle_ipc_request` reuses the single source of truth for Desktop
            // Mode transitions, undo snapshot handling, and OSD feedback without double-borrow risk.
            let _ = ipc_dispatch::handle_ipc_request(
                rc_coord,
                niridesk_ipc::DaemonRequest::DesktopMode { action },
            );
        }
        UiEvent::ToggleDnd => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.dnd_enabled = !guard.model.snapshot.dnd_enabled;
            let dnd = guard.model.snapshot.dnd_enabled;
            if dnd {
                guard.toast.clear_all();
            }
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            if guard.is_surface_key_open("niridesk-notifications") {
                guard.notif_drawer.sync_header_only(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
            if !ipc_dispatch::is_sub_osd_suppressed() {
                guard.osd.show_payload(&OsdPayload::DoNotDisturb { enabled: dnd });
            }
        }
        UiEvent::ToggleIdleInhibit => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.idle_inhibited = !guard.model.snapshot.idle_inhibited;
            let inh = guard.model.snapshot.idle_inhibited;
            guard.rail.sync_from_model(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            if !ipc_dispatch::is_sub_osd_suppressed() {
                guard.osd.show_payload(&OsdPayload::IdleInhibit { active: inh });
            }
            let _ = guard
                .event_tx
                .send(DaemonEvent::IdleInhibitChanged { inhibited: inh });
            guard.backend.send(BackendCommand::SetIdleInhibited(inh));
            guard.sync_stage_rail_if_changed();
        }
        UiEvent::CycleArchetypeTheme => {
            {
                let mut guard = rc_coord.borrow_mut();
                let next_id = next_archetype_preset_id(guard.model.theme.corner_profile);
                let _ = guard.apply_theme_live(Some(next_id), None);
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::ToggleDarkLight => {
            {
                let mut guard = rc_coord.borrow_mut();
                let next_dark = !guard.model.snapshot.dark_mode;
                let _ = guard.apply_theme_live(None, Some(next_dark));
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::ReloadTheme { preset, dark } => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.apply_theme_live(preset.as_deref(), dark);
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }

        // Wallpaper subsystem pipeline
        ev @ (UiEvent::CycleWallpaper
        | UiEvent::SetWallpaper(_)
        | UiEvent::WallpaperReloadDisplay
        | UiEvent::WallpaperDisplayUpdated(_)
        | UiEvent::WallpaperBackdropUpdated { .. }
        | UiEvent::WallpaperColorFieldReady { .. }) => {
            handle_wallpaper_ui_event(rc_coord, ev);
        }

        // Media, hardware screen recording & OCR / ColorPick capture pipeline
        ev @ (UiEvent::MediaControl(_)
        | UiEvent::ToggleScreenRecord
        | UiEvent::TriggerOcrCapture
        | UiEvent::TriggerColorPick
        | UiEvent::ScreenRecordingChanged { .. }
        | UiEvent::OcrCaptureFinished(_)
        | UiEvent::ColorPickFinished(_)) => {
            handle_media_or_capture_event(rc_coord, ev);
        }

        // Desktop application launcher & SQLite clipboard pipeline
        ev @ (UiEvent::LaunchDesktopApp { .. }
        | UiEvent::ActivateClipboardRow { .. }
        | UiEvent::LoadClipboardPreview(_)
        | UiEvent::TogglePinClipboard { .. }
        | UiEvent::DeleteClipboardRow(_)
        | UiEvent::ClearClipboardHistory
        | UiEvent::CopyTextAndClose { .. }
        | UiEvent::CopyPlainText { .. }) => {
            handle_app_or_clipboard_event(rc_coord, ev);
        }

        // Notifications & D-Bus ingestion pipeline
        ev @ (UiEvent::DismissNotification { .. }
        | UiEvent::InvokeNotificationAction { .. }
        | UiEvent::MarkNotificationRead(_)
        | UiEvent::MarkAllNotificationsRead
        | UiEvent::ClearAllNotifications
        | UiEvent::DbusNotificationArrived { .. }
        | UiEvent::DbusNotificationCloseRequested(_)) => {
            handle_notification_ui_event(rc_coord, ev);
        }

        // SQLite Calendar Reminders CRUD
        UiEvent::AddCalendarReminder {
            date_ymd,
            time_hhmm,
            title,
        } => {
            let guard = rc_coord.borrow_mut();
            let now_ms = crate::state::now_epoch_ms();
            if guard
                .model
                .store
                .add_calendar_reminder(&date_ymd, time_hhmm.as_deref(), &title, now_ms)
                .is_ok()
            {
                guard.notif_drawer.sync_calendar_only(&guard.model);
            }
        }
        UiEvent::ToggleCalendarReminder(id) => {
            let guard = rc_coord.borrow_mut();
            if guard.model.store.toggle_calendar_reminder_done(id).is_ok() {
                guard.notif_drawer.sync_calendar_only(&guard.model);
            }
        }
        UiEvent::DeleteCalendarReminder(id) => {
            let guard = rc_coord.borrow_mut();
            if guard.model.store.delete_calendar_reminder(id).is_ok() {
                guard.notif_drawer.sync_calendar_only(&guard.model);
            }
        }
        UiEvent::RefreshCalendarReminders => {
            let guard = rc_coord.borrow();
            guard.notif_drawer.sync_calendar_only(&guard.model);
        }

        // Zero-focus click-through hover tooltip pill for `niridesk-stage --role full`
        UiEvent::StageRailHoverChanged {
            target,
            anchor_x,
            anchor_y,
        } => {
            let guard = rc_coord.borrow();
            let suppress = !guard.open_interactive.is_empty();
            guard.rail_tooltip.handle_hover(
                &guard.model,
                target.as_deref(),
                anchor_x,
                anchor_y,
                suppress,
            );
        }

        // Native SNI System Tray & DBusMenu forwarding
        UiEvent::TrayActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TraySecondaryActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TraySecondaryActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayContextMenu {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayContextMenu {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayScroll {
            registered_id,
            delta,
            orientation,
        } => {
            rc_coord.borrow().backend.send(BackendCommand::TrayScroll {
                registered_id,
                delta,
                orientation,
            });
        }
        UiEvent::TrayFetchMenu {
            registered_id,
            menu_path,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayFetchMenu {
                    registered_id,
                    menu_path,
                    x,
                    y,
                });
        }
        UiEvent::TrayMenuClick {
            registered_id,
            menu_path,
            item_id,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayMenuClick {
                    registered_id,
                    menu_path,
                    item_id,
                });
        }
        UiEvent::TrayItemsUpdated(items) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.snapshot.tray_item_count =
                    u32::try_from(items.len()).unwrap_or(u32::MAX);
                guard.model.tray_items = items;
                guard.rail_tray_dirty = true;
                guard.stage_rail_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::TrayMenuFetched {
            registered_id,
            menu_path,
            root,
        } => {
            let sibling_unmaps = {
                let mut guard = rc_coord.borrow_mut();
                guard.rail_tooltip.hide_immediately();
                let unmaps = if !guard.open_interactive.is_empty() {
                    let u = guard.close_sibling_overlays("niridesk-tray-menu");
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    u
                } else {
                    Vec::new()
                };
                guard.rail.present_tray_menu(
                    &registered_id,
                    &menu_path,
                    &root,
                    guard.model.locale(),
                    guard.last_stage_tray_anchor,
                );
                unmaps
            };
            for (key, seq, win) in sibling_unmaps {
                ShellCoordinator::schedule_deferred_unmap(rc_coord, key, seq, win);
            }
        }

        // Native AI Assistant Drawer pipeline
        ev @ (UiEvent::AiNewConversation
        | UiEvent::AiSelectConversation(_)
        | UiEvent::AiDeleteConversation(_)
        | UiEvent::AiCancelStream
        | UiEvent::AiSaveWorkspaceConfig(_)
        | UiEvent::AiSubmitPrompt { .. }
        | UiEvent::AiStreamStarted { .. }
        | UiEvent::AiStreamChunk { .. }
        | UiEvent::AiStartStream { .. }) => {
            handle_ai_ui_event(rc_coord, ev);
        }

        UiEvent::StudioProcessExited { pid: _ } => {
            let mut guard = rc_coord.borrow_mut();
            let still_on_niri = guard.model.niri.connected
                && guard
                    .model
                    .niri
                    .windows
                    .values()
                    .any(|w| {
                        w.app_id
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(STUDIO_APP_ID))
                    });
            if !still_on_niri {
                let was_open = guard.open_interactive.remove("niridesk-studio");
                guard.studio_logical_open = false;
                guard.studio_seen_on_niri = false;
                guard.sync_snapshot_surfaces();
                if was_open {
                    let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                        surface: "niridesk-studio".to_string(),
                        visible: false,
                    });
                }
            }
        }
        UiEvent::ExecutePowerAction(kind) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ExecutePower(kind));
        }
        UiEvent::SubmitPolkitAuth {
            username,
            cookie,
            password,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::AuthenticatePolkit {
                    username,
                    cookie,
                    password,
                });
        }
        UiEvent::CancelPolkitPrompt { cookie } => {
            let (seq, win) = {
                let mut guard = rc_coord.borrow_mut();
                let active_cookie = guard.polkit.active_cookie();
                let cancel_cookie = if !cookie.is_empty() {
                    cookie
                } else {
                    active_cookie.unwrap_or_default()
                };
                if !cancel_cookie.is_empty() {
                    guard
                        .backend
                        .send(BackendCommand::CancelPolkit { cookie: cancel_cookie });
                }
                retire_polkit_locked(&mut guard)
            };
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-polkit", seq, win);
        }
        _ => {}
    }
}
