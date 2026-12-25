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
use niridesk_sys::{AudioGuardStatus, apply_audio_xrun_guard, probe_audio_xrun_guard_status};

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

/// Tile 6: Anti-Crackle Guard (live async probe + 1-click toggle).
pub(super) fn wire_audio_guard_tile(
    tile: &QuickTileWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let guard_on = Rc::new(Cell::new(false));
    let render = move |t: &QuickTileWidgets, st: &AudioGuardStatus| {
        let (kind, txt) = if st.is_enabled() {
            (BadgeKind::Ok, tr(loc, "已开启", "On"))
        } else if st.has_underbuffered_high_rate_usb() {
            (BadgeKind::Warn, tr(loc, "建议开启", "Suggested"))
        } else {
            (BadgeKind::Neutral, tr(loc, "已关闭", "Off"))
        };
        set_tile_state(t, st.is_enabled(), kind, txt, false);
    };
    set_tile_state(
        tile,
        false,
        BadgeKind::Neutral,
        tr(loc, "检测中", "Checking"),
        false,
    );
    if runtime.read_only_mode {
        disable_tile_read_only(tile, loc);
        return;
    }

    let tile_w = WeakQuickTileWidgets::downgrade(tile);
    {
        let probe_tile_w = tile_w.clone();
        let on_c = Rc::clone(&guard_on);
        coord.spawn_scoped(runtime, probe_audio_xrun_guard_status(), move |st| {
            on_c.set(st.is_enabled());
            if let Some(t) = probe_tile_w.upgrade() {
                render(&t, &st);
            }
        });
    }
    let rt = runtime.clone();
    let coord_c = coord.clone();
    tile.btn.connect_clicked(move |b| {
        let want = !guard_on.get();
        b.set_sensitive(false);
        let tile_done_w = tile_w.clone();
        let on_done = Rc::clone(&guard_on);
        let coord_done = coord_c.clone();
        coord_c.spawn_scoped(
            &rt,
            async move {
                let res = apply_audio_xrun_guard(want).await.map(|_| ());
                (res.is_ok(), probe_audio_xrun_guard_status().await)
            },
            move |(ok, st)| {
                on_done.set(st.is_enabled());
                if let Some(tile_done) = tile_done_w.upgrade() {
                    tile_done.btn.set_sensitive(true);
                    render(&tile_done, &st);
                }
                coord_done.toast(match (ok, st.is_enabled()) {
                    (true, true) => tr(loc, "防爆音护盾已开启。", "Anti-Crackle Guard enabled."),
                    (true, false) => tr(loc, "防爆音护盾已关闭。", "Anti-Crackle Guard disabled."),
                    (false, _) => tr(
                        loc,
                        "防爆音护盾切换失败，可在音频页查看详情。",
                        "Could not toggle the guard; see the Audio page for details.",
                    ),
                });
            },
        );
    });
}

/// Tile 7: Do Not Disturb (daemon IPC; greyed out when the shell daemon is offline).
pub(super) fn wire_dnd_tile(
    tile: &QuickTileWidgets,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let dnd = Rc::new(Cell::new(
        initial.daemon_online && initial.shell_snapshot.dnd_enabled,
    ));
    let render = move |t: &QuickTileWidgets, on: bool| {
        set_tile_state(
            t,
            on,
            if on {
                BadgeKind::Accent
            } else {
                BadgeKind::Neutral
            },
            if on {
                tr(loc, "已开启", "On")
            } else {
                tr(loc, "已关闭", "Off")
            },
            false,
        );
    };
    render(tile, dnd.get());
    if runtime.read_only_mode {
        disable_tile_read_only(tile, loc);
        return;
    }
    if !initial.daemon_online {
        set_tile_state(
            tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "未连接", "Offline"),
            false,
        );
        tile.btn.set_sensitive(false);
        tile.btn.set_tooltip_text(Some(tr(
            loc,
            "桌面守护未运行，暂时无法切换勿扰模式",
            "The desktop shell is not running, so Do Not Disturb is unavailable",
        )));
        return;
    }

    let rt = runtime.clone();
    let tile_w = WeakQuickTileWidgets::downgrade(tile);
    let coord_c = coord.clone();
    tile.btn.connect_clicked(move |_| {
        let prev = dnd.get();
        let next = !prev;
        dnd.set(next);
        if let Some(t) = tile_w.upgrade() {
            render(&t, next);
        }
        let sock = rt.socket_path.clone();
        let coord_done = coord_c.clone();
        let tile_done_w = tile_w.clone();
        let dnd_done = Rc::clone(&dnd);
        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::time::timeout(
                    Duration::from_millis(600),
                    IpcClient::send_oneshot(&sock, DaemonRequest::DoNotDisturbToggle),
                )
                .await
                .map_err(|_| tr(loc, "桌面守护响应超时", "Shell daemon timed out").to_string())?
                .map_err(|e| e.to_string())
            },
            move |res| match res {
                Ok(_) => coord_done.toast(if next {
                    tr(loc, "勿扰模式已开启。", "Do Not Disturb turned on.")
                } else {
                    tr(loc, "勿扰模式已关闭。", "Do Not Disturb turned off.")
                }),
                Err(err) => {
                    dnd_done.set(prev);
                    if let Some(tile_done) = tile_done_w.upgrade() {
                        render(&tile_done, prev);
                    }
                    let msg = format_dnd_toggle_error(&err, loc);
                    coord_done.toast(&msg);
                }
            },
        );
    });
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
