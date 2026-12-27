//! Wi-Fi, BlueZ, wireless batteries, performance/desktop modes, DND, idle inhibit, and
//! live theme reload handlers for `daemon::ui_events::system_and_tray`.
//!
//! ## What This File Owns
//! - Connectivity toggles/scans (`Wifi*`, `ToggleBluetooth*`, `Refresh*`, wireless batteries).
//! - Performance mode transitions and `ApplyDesktopMode` forwarding to `ipc_dispatch`.
//! - Do-Not-Disturb, idle inhibit, archetype cycling, dark/light toggle, and live theme reload.
//!
//! ## What This File Does NOT Own
//! - Calendar CRUD, SNI tray forwarding (`tray_and_calendar`), power/Polkit (`power_and_polkit`),
//!   or domain pipelines (`domain_pipelines`).
//!
//! ## Concurrency & Safety Invariants
//! - `RefCell` borrows on `rc_coord` are dropped before `ipc_dispatch::handle_ipc_request` and
//!   `schedule_deferred_theme_housekeeping` to prevent double-borrow panics.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use niridesk_ipc::{DaemonEvent, OsdPayload, UiLocale};
use niridesk_sys::text_sanitize::sanitize_single_line;

use crate::daemon::ShellCoordinator;
use crate::daemon::ipc_dispatch;
use crate::daemon::theme_engine::schedule_deferred_theme_housekeeping;
use crate::daemon::ui_events::apply_perf_state_change;
use crate::state::{BackendCommand, UiEvent, next_archetype_preset_id};

pub(super) fn wifi_needs_auth_label(loc: UiLocale, ssid: &str) -> String {
    // Strip untrusted AP Bidi overrides and C0/C1 controls (whitespace-first) before OSD display.
    let clean = sanitize_single_line(ssid, usize::MAX);
    match loc {
        UiLocale::ZhCn => format!("连接 {clean} 需要密码，请在 Studio 网络页输入"),
        UiLocale::EnUs => format!("{clean} requires a password — open Studio Network"),
    }
}

pub(super) fn handle_radio_or_mode_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::WifiConnectNeedsAuth(ssid) => {
            let guard = rc_coord.borrow();
            let label = wifi_needs_auth_label(guard.model.locale(), &ssid);
            guard.present_osd(&OsdPayload::Custom {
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
                guard.present_osd(&OsdPayload::DoNotDisturb { enabled: dnd });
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
                guard.present_osd(&OsdPayload::IdleInhibit { active: inh });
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
        _ => {}
    }
}
