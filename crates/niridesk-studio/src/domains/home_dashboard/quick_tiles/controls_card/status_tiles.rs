//! Home Card 2 status, probe, daemon IPC, and navigation tiles: Wi-Fi, Bluetooth,
//! Anti-Crackle Audio Guard, Do Not Disturb, and Health & Backup.
//!
//! - **Owns**: `wire_wifi_tile`, `wire_bluetooth_tile`, `wire_audio_guard_tile`,
//!   `wire_dnd_tile`, and `wire_health_backup_tile`.
//! - **Does NOT own**: Tile widget creation (`tile_widgets.rs`), row 1 toggles
//!   (`toggle_tiles.rs`), or the wireless battery header chip (`wireless_chip.rs`).
//! - **Fault-isolation & safety boundaries**: Captures [`WeakQuickTileWidgets`] inside all
//!   `connect_clicked`, `spawn_scoped`, and `HealthTileSyncFn` closures to prevent strong GTK
//!   reference cycles; sanitizes untrusted Wi-Fi SSIDs and IPC error strings before display;
//!   disables mutating tiles when `read_only_mode` is set or the shell daemon is offline.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, StudioTab, UiLocale};

use super::WeakQuickTileWidgets;
use super::display_sanitize::{WIFI_SSID_MAX_CHARS, format_dnd_toggle_error, sanitize_display_text};
use super::super::tile_widgets::{
    QuickTileWidgets, disable_tile_read_only, format_health_tile_tooltip, set_tile_state,
};
use crate::domains::home_dashboard::auto_fixes::HealthTileSyncFn;
use crate::domains::{BadgeKind, DomainCoordinator};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Tile 4: Wi-Fi (live status, sanitizes SSID for display, jumps to the Wi-Fi card).
pub(super) fn wire_wifi_tile(
    tile: &QuickTileWidgets,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    match initial.network_status.as_ref() {
        Some(ns) if ns.wifi_enabled && ns.wifi_hardware_enabled => {
            let safe_ssid = ns
                .active_ssid
                .as_deref()
                .map(|s| sanitize_display_text(s, WIFI_SSID_MAX_CHARS))
                .filter(|s| !s.is_empty());
            if let Some(ssid) = safe_ssid {
                set_tile_state(tile, true, BadgeKind::Ok, &ssid, true);
            } else {
                set_tile_state(
                    tile,
                    true,
                    BadgeKind::Accent,
                    tr(loc, "已开启", "On"),
                    false,
                );
            }
        }
        Some(_) => set_tile_state(
            tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "已关闭", "Off"),
            false,
        ),
        None => set_tile_state(
            tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "不可用", "Unavailable"),
            false,
        ),
    }
    let coord_c = coord.clone();
    tile.btn
        .connect_clicked(move |_| coord_c.navigate_to(StudioTab::NetworkRemote, "net-wifi"));
}

/// Tile 5: Bluetooth (live status, jumps to the Bluetooth card).
pub(super) fn wire_bluetooth_tile(
    tile: &QuickTileWidgets,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    match initial.bluetooth.adapter.as_ref() {
        Some(a) if a.powered => {
            let connected = initial
                .bluetooth
                .devices
                .iter()
                .filter(|d| d.connected)
                .count();
            if connected > 0 {
                let txt = match loc {
                    UiLocale::ZhCn => format!("{connected} 台已连接"),
                    UiLocale::EnUs => format!("{connected} Connected"),
                };
                set_tile_state(tile, true, BadgeKind::Ok, &txt, false);
            } else {
                set_tile_state(
                    tile,
                    true,
                    BadgeKind::Accent,
                    tr(loc, "已开启", "On"),
                    false,
                );
            }
        }
        Some(_) => set_tile_state(
            tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "已关闭", "Off"),
            false,
        ),
        None => set_tile_state(
            tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "无适配器", "No Adapter"),
            false,
        ),
    }
    let coord_c = coord.clone();
    tile.btn.connect_clicked(move |_| {
        coord_c.navigate_to(StudioTab::NetworkRemote, "net-bluetooth");
    });
}

/// Tile 6 opens the two independent audio controls. A shortcut cannot
/// infer which device, clock or client policy the user intends to change.
pub(super) fn wire_audio_guard_tile(
    tile: &QuickTileWidgets,
    _runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    set_tile_state(tile, false, BadgeKind::Neutral, tr(loc, "查看设置", "Review"), false);
    tile.btn.set_tooltip_text(Some(tr(
        loc,
        "分别查看 USB 输出和 PulseAudio 缓冲设置",
        "Review USB output and PulseAudio buffer settings",
    )));
    let context = coord.clone();
    tile.btn.connect_clicked(move |_| {
        context.navigate_to(StudioTab::AudioCapture, "audio-input-quantum");
    });
}

/// Tile 7 reads the live state after a scene or page change. A missing
/// answer changes the next click to a read, never an unguarded inversion.
pub(super) fn wire_dnd_tile(
    tile: &QuickTileWidgets,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    use niridesk_ipc::{DaemonResponse, SceneAction};
    let state = Rc::new(Cell::new(
        initial
            .daemon_online
            .then_some(initial.shell_snapshot.dnd_enabled),
    ));
    let draw = move |t: &QuickTileWidgets, v: Option<bool>| {
        let (badge, txt) = match v {
            Some(true) => (BadgeKind::Accent, tr(loc, "已开启", "On")),
            Some(false) => (BadgeKind::Neutral, tr(loc, "已关闭", "Off")),
            None => (BadgeKind::Warn, tr(loc, "重试", "Retry")),
        };
        set_tile_state(t, v == Some(true), badge, txt, false);
        t.btn.set_tooltip_text(Some(if v.is_some() {
            tr(loc, "切换勿扰模式", "Toggle Do Not Disturb")
        } else {
            tr(loc, "重新读取勿扰状态", "Check Do Not Disturb again")
        }));
    };
    draw(tile, state.get());
    if runtime.read_only_mode {
        disable_tile_read_only(tile, loc);
        return Rc::new(|| {});
    }
    let run = {
        let weak = WeakQuickTileWidgets::downgrade(tile);
        let epoch = Rc::new(Cell::new(0u64));
        let prev = state.clone();
        let coord = coord.clone();
        let rt = runtime.clone();
        Rc::new(move |change: Option<bool>| {
            let Some(tile) = weak.upgrade().filter(|t| t.btn.is_mapped()) else {
                return;
            };
            tile.btn.set_sensitive(false);
            let id = epoch.get().saturating_add(1);
            epoch.set(id);
            let token=epoch.clone();
            let out=weak.clone();
            let status=prev.clone();
            let feedback=coord.feedback();
            let path=rt.socket_path.clone();
            let req=if let Some(before)=change {DaemonRequest::Scene(SceneAction::Quiet{before})}
                else {DaemonRequest::GetStateSnapshot};
            coord.spawn_scoped(&rt,async move{
                IpcClient::send_oneshot_with_timeout(&path,req,Duration::from_secs(2)).await
            },move|reply|{
                let Some(tile)=out.upgrade().filter(|_|token.get()==id) else{return};
                let current=match reply {
                    Ok(DaemonResponse::StateSnapshot(s)) if change!=Some(s.dnd_enabled)=>Some(s.dnd_enabled),
                    Ok(DaemonResponse::Error{..})=>{
                        if change.is_some(){feedback.toast(&format_dnd_toggle_error(
                            tr(loc,"请重新读取当前状态","Refresh the current state"),loc));}
                        None
                    }
                    _=>{
                        if change.is_some(){feedback.toast(tr(loc,"未能确认勿扰状态，请重新读取。","Do Not Disturb was not confirmed. Refresh its status."));}
                        None
                    }
                };
                status.set(current);
                draw(&tile,current);
                tile.btn.set_sensitive(true);
            });
        })
    };
    let read = Rc::downgrade(&run);
    let map = run.clone();
    tile.btn.connect_map(move |_| map(None));
    tile.btn.connect_clicked(move |b| {
        if b.is_sensitive() {
            run(state.get())
        }
    });
    Rc::new(move || {
        if let Some(read) = read.upgrade() {
            read(None)
        }
    })
}

/// Tile 8: Health & Backup (status + exact destination mirror the live health strip).
pub(super) fn wire_health_backup_tile(
    audit_tile: QuickTileWidgets,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> HealthTileSyncFn {
    let health_tile_target: Rc<Cell<(StudioTab, &'static str)>> =
        Rc::new(Cell::new((StudioTab::ConfigsAudit, "system-audit")));
    {
        let coord_c = coord.clone();
        let target_c = Rc::clone(&health_tile_target);
        audit_tile.btn.connect_clicked(move |_| {
            let (tab, card_id) = target_c.get();
            coord_c.navigate_to(tab, card_id);
        });
    }
    let audit_w = WeakQuickTileWidgets::downgrade(&audit_tile);
    let target_w = Rc::clone(&health_tile_target);
    Rc::new(move |active, kind, text, target| {
        target_w.set(target);
        if let Some(tile) = audit_w.upgrade() {
            set_tile_state(&tile, active, kind, text, false);
            let tip = format_health_tile_tooltip(target, loc);
            tile.btn.set_tooltip_text(Some(&tip));
            tile.btn
                .update_property(&[gtk4::accessible::Property::Label(&tip)]);
        }
    })
}
