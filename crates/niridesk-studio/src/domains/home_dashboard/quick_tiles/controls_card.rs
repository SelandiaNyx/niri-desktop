//! Home Card 2 (`"home-quick"`) builder: header wireless battery chip, 2×4 quick-control tiles
//! (Color Mode, Night Light, Performance, Wi-Fi, Bluetooth, Anti-Crackle, DND, Health & Backup),
//! and delegation of the bottom live subsystem telemetry strip to `cockpit_strip`.
//!
//! - **Owns**: `QuickControlsHandles` and `build_quick_controls_card`.
//! - **Does NOT own**: Pure classifiers (`models_and_classify.rs`), tile constructors
//!   (`tile_widgets.rs`), or bottom telemetry strip probes (`cockpit_strip.rs`).
//! - **Fault-isolation & safety boundaries**: Uses `WeakRef` inside `on_theme_changed`, serializes
//!   `performance.json` read-modify-write via `perf_write_lock`, and disables mutating tiles in
//!   `read_only_mode` or when the shell daemon is offline.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{ColorMode, tr};
use niridesk_ipc::{DaemonRequest, IpcClient, PerfMode, StudioTab, UiLocale};
use niridesk_sys::{
    AudioGuardStatus, WirelessBatterySnapshot, apply_audio_xrun_guard,
    probe_audio_xrun_guard_status, state_root_dir,
};

use super::super::auto_fixes::{HealthTileSyncFn, WirelessChipSyncFn};
use super::cockpit_strip::attach_cockpit_telemetry_strip;
use super::models_and_classify::{QuickTile, build_wireless_chip_view};
use super::tile_widgets::{
    QuickTileWidgets, build_quick_tile, disable_tile_read_only, format_health_tile_tooltip,
    set_tile_state,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, configure_ellipsize, safe_icon,
    set_badge_state, set_pointer,
};
use crate::i18n_helpers::perf_mode_copy;
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

/// Output handles from Card 2 (`"home-quick"`) allowing decoupled integration with `auto_fixes`.
pub(in crate::domains::home_dashboard) struct QuickControlsHandles {
    pub card: gtk4::Box,
    pub sync_health_tile: HealthTileSyncFn,
    pub sync_wireless_chip: WirelessChipSyncFn,
}

/// Build Card 2 (`"home-quick"`): 2×4 Quick Controls, Wireless Chip & 4-Tile Live Subsystem Strip.
pub(in crate::domains::home_dashboard) fn build_quick_controls_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> QuickControlsHandles {
    let (qc_card, qc_actions, qc_body) = build_section_card(
        tr(loc, "常用快捷控制", "Quick Controls"),
        Some(tr(
            loc,
            "最常用的开关一键直达，状态实时显示；带箭头的磁贴会打开对应的详细设置。",
            "Your most-used switches with live status; tiles with an arrow open the matching detail page.",
        )),
    );

    let wireless_chip_btn = gtk4::Button::new();
    wireless_chip_btn.add_css_class("nd-pill-btn");
    wireless_chip_btn.set_valign(gtk4::Align::Center);
    wireless_chip_btn.set_visible(false);
    wireless_chip_btn.set_tooltip_text(Some(tr(
        loc,
        "前往无线外设电量中心查看全部无线设备电量",
        "Open Wireless Device Batteries",
    )));
    set_pointer(&wireless_chip_btn);
    {
        let coord_jump = coord.clone();
        wireless_chip_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }
    qc_actions.append(&wireless_chip_btn);

    let qc_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    qc_grid.add_css_class("nd-quick-grid");

    let tiles: Vec<(QuickTile, QuickTileWidgets)> = QuickTile::ALL
        .iter()
        .map(|k| (*k, build_quick_tile(*k, loc)))
        .collect();
    for (idx, (_, w)) in tiles.iter().enumerate() {
        qc_grid.attach(&w.btn, (idx % 4) as i32, (idx / 4) as i32, 1, 1);
    }
    let tile_of = |kind: QuickTile| -> QuickTileWidgets {
        tiles
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, w)| w.clone())
            .unwrap_or_else(|| build_quick_tile(kind, loc))
    };
    let ro = runtime.read_only_mode;

    // Tile 1: Dark / Light (pure local theme state + broadcast; safe even in read-only previews).
    {
        let tile = tile_of(QuickTile::ColorMode);
        let render = |t: &QuickTileWidgets, mode: ColorMode, l: UiLocale| {
            let dark = mode.is_dark();
            set_tile_state(
                t,
                dark,
                if dark {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                if dark {
                    tr(l, "深色", "Dark")
                } else {
                    tr(l, "浅色", "Light")
                },
                false,
            );
        };
        render(&tile, runtime.theme_state.borrow().mode, loc);
        let rt = runtime.clone();
        let coord_c = coord.clone();
        tile.btn.connect_clicked(move |_| {
            let snap = {
                let mut cfg = rt.theme_state.borrow_mut();
                cfg.mode = match cfg.mode {
                    ColorMode::Dark => ColorMode::Light,
                    ColorMode::Light => ColorMode::Dark,
                };
                cfg.recompute();
                cfg.clone()
            };
            coord_c.notify_theme_changed(&snap);
            rt.persist_and_broadcast_theme(&snap);
        });
        let weak_btn = tile.btn.downgrade();
        let weak_badge = tile.badge.downgrade();
        coord.on_theme_changed(move |cfg| {
            if let (Some(btn), Some(badge)) = (weak_btn.upgrade(), weak_badge.upgrade()) {
                let t = QuickTileWidgets { btn, badge };
                render(&t, cfg.mode, cfg.locale);
            }
        });
    }

    // Tile 2: Night Light (same `night-light.json` source of truth as the Display page).
    {
        let tile = tile_of(QuickTile::NightLight);
        let nl_state = Rc::new(RefCell::new(initial.user_state.night_light));
        let render = move |t: &QuickTileWidgets, enabled: bool, kelvin: u16| {
            let txt = if enabled {
                format!("{}K", kelvin.clamp(2500, 6500))
            } else {
                tr(loc, "已关闭", "Off").to_string()
            };
            set_tile_state(
                t,
                enabled,
                if enabled {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                &txt,
                false,
            );
        };
        {
            let s = *nl_state.borrow();
            render(&tile, s.enabled, s.kelvin);
        }
        if ro {
            disable_tile_read_only(&tile, loc);
        } else {
            let rt = runtime.clone();
            let tile_c = tile.clone();
            let coord_c = coord.clone();
            let nl_c = Rc::clone(&nl_state);
            tile.btn.connect_clicked(move |_| {
                let prev = *nl_c.borrow();
                let snap = {
                    let mut s = nl_c.borrow_mut();
                    s.enabled = !s.enabled;
                    *s
                };
                render(&tile_c, snap.enabled, snap.kelvin);
                let sock = rt.socket_path.clone();
                let coord_done = coord_c.clone();
                let tile_done = tile_c.clone();
                let nl_done = Rc::clone(&nl_c);
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let save_res = tokio::task::spawn_blocking(move || {
                            write_json_atomic(&state_root_dir().join("night-light.json"), &snap)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                        save_res?;
                        if let Err(err) = tokio::time::timeout(
                            Duration::from_millis(500),
                            IpcClient::send_oneshot(
                                &sock,
                                DaemonRequest::SetNightLight {
                                    enabled: snap.enabled,
                                    kelvin: Some(u32::from(snap.kelvin)),
                                },
                            ),
                        )
                        .await
                        .map_err(|_| "timeout".to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                        {
                            tracing::debug!(%err, "SetNightLight IPC failed after save");
                        }
                        Ok::<_, String>(snap.enabled)
                    },
                    move |res| match res {
                        Ok(enabled) => coord_done.toast(if enabled {
                            tr(loc, "护眼夜灯已开启。", "Night Light turned on.")
                        } else {
                            tr(loc, "护眼夜灯已关闭。", "Night Light turned off.")
                        }),
                        Err(err) => {
                            *nl_done.borrow_mut() = prev;
                            render(&tile_done, prev.enabled, prev.kelvin);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存夜灯设置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving Night Light: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    },
                );
            });
        }
    }

    // Tile 3: Gaming <-> Balanced (mirrors the Performance page persistence + IPC fallback).
    {
        let tile = tile_of(QuickTile::Performance);
        let start_mode = if initial.daemon_online {
            initial.shell_snapshot.perf_mode
        } else {
            PerfMode::from_slug(&initial.user_state.performance.mode).unwrap_or(PerfMode::Balanced)
        };
        let mode_cell = Rc::new(Cell::new(start_mode));
        let render = move |t: &QuickTileWidgets, m: PerfMode| {
            let (title, _, _) = perf_mode_copy(m, loc);
            set_tile_state(
                t,
                m == PerfMode::Gaming,
                if m == PerfMode::Gaming {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                title,
                false,
            );
        };
        render(&tile, start_mode);
        if ro {
            disable_tile_read_only(&tile, loc);
        } else {
            let rt = runtime.clone();
            let tile_c = tile.clone();
            let coord_c = coord.clone();
            let mode_done_cell = Rc::clone(&mode_cell);
            tile.btn.connect_clicked(move |_| {
                let prev = mode_done_cell.get();
                let target = if prev == PerfMode::Gaming {
                    PerfMode::Balanced
                } else {
                    PerfMode::Gaming
                };
                mode_done_cell.set(target);
                render(&tile_c, target);
                let lock = Arc::clone(&rt.perf_write_lock);
                let sock = rt.socket_path.clone();
                let orch = Arc::clone(&rt.perf_orchestrator);
                let coord_done = coord_c.clone();
                let tile_done = tile_c.clone();
                let mode_rb = Rc::clone(&mode_done_cell);
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let _guard = lock.lock().await;
                        // Read-modify-write from disk so Domain 2 wallpaper gaming toggles are never clobbered.
                        let save_res = tokio::task::spawn_blocking(move || {
                            let perf_path = state_root_dir().join("performance.json");
                            let mut disk_cfg = niridesk_sys::load_user_desktop_state().performance;
                            disk_cfg.mode = target.as_slug().to_string();
                            if target != PerfMode::Gaming {
                                disk_cfg.work_mode = target.as_slug().to_string();
                            }
                            write_json_atomic(&perf_path, &disk_cfg)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                        save_res?;
                        let ipc_ok = tokio::time::timeout(
                            Duration::from_millis(500),
                            IpcClient::send_oneshot(
                                &sock,
                                DaemonRequest::PerfSet {
                                    mode: target,
                                    auto_enabled: None,
                                },
                            ),
                        )
                        .await
                        .is_ok_and(|r| r.is_ok());
                        if !ipc_ok {
                            let _outcome = orch.lock().await.apply_mode(target, false).await;
                        }
                        Ok::<_, String>(target)
                    },
                    move |res| match res {
                        Ok(applied) => {
                            let (title, _, _) = perf_mode_copy(applied, loc);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已切换为{title}模式。"),
                                UiLocale::EnUs => format!("Switched to {title} mode."),
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            mode_rb.set(prev);
                            render(&tile_done, prev);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("切换性能模式失败：{err}"),
                                UiLocale::EnUs => format!("Failed switching performance mode: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    },
                );
            });
        }
    }

    // Tile 4: Wi-Fi (live status, jumps to the Wi-Fi card).
    {
        let tile = tile_of(QuickTile::Wifi);
        match initial.network_status.as_ref() {
            Some(ns) if ns.wifi_enabled && ns.wifi_hardware_enabled => {
                match ns.active_ssid.as_deref() {
                    Some(ssid) if !ssid.trim().is_empty() => {
                        set_tile_state(&tile, true, BadgeKind::Ok, ssid.trim(), true);
                    }
                    _ => set_tile_state(
                        &tile,
                        true,
                        BadgeKind::Accent,
                        tr(loc, "已开启", "On"),
                        false,
                    ),
                }
            }
            Some(_) => set_tile_state(
                &tile,
                false,
                BadgeKind::Neutral,
                tr(loc, "已关闭", "Off"),
                false,
            ),
            None => set_tile_state(
                &tile,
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

    // Tile 5: Bluetooth (live status, jumps to the Bluetooth card).
    {
        let tile = tile_of(QuickTile::Bluetooth);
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
                    set_tile_state(&tile, true, BadgeKind::Ok, &txt, false);
                } else {
                    set_tile_state(
                        &tile,
                        true,
                        BadgeKind::Accent,
                        tr(loc, "已开启", "On"),
                        false,
                    );
                }
            }
            Some(_) => set_tile_state(
                &tile,
                false,
                BadgeKind::Neutral,
                tr(loc, "已关闭", "Off"),
                false,
            ),
            None => set_tile_state(
                &tile,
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

    // Tile 6: Anti-Crackle Guard (live probe + 1-click toggle).
    {
        let tile = tile_of(QuickTile::AudioGuard);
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
            &tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "检测中", "Checking"),
            false,
        );
        if ro {
            disable_tile_read_only(&tile, loc);
        } else {
            {
                let tile_c = tile.clone();
                let on_c = Rc::clone(&guard_on);
                coord.spawn_scoped(runtime, probe_audio_xrun_guard_status(), move |st| {
                    on_c.set(st.is_enabled());
                    render(&tile_c, &st);
                });
            }
            let rt = runtime.clone();
            let coord_c = coord.clone();
            let tile_c = tile.clone();
            tile.btn.connect_clicked(move |b| {
                let want = !guard_on.get();
                b.set_sensitive(false);
                let b_done = b.clone();
                let tile_done = tile_c.clone();
                let on_done = Rc::clone(&guard_on);
                let coord_done = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let res = apply_audio_xrun_guard(want).await.map(|_| ());
                        (res.is_ok(), probe_audio_xrun_guard_status().await)
                    },
                    move |(ok, st)| {
                        b_done.set_sensitive(true);
                        on_done.set(st.is_enabled());
                        render(&tile_done, &st);
                        coord_done.toast(match (ok, st.is_enabled()) {
                            (true, true) => {
                                tr(loc, "防爆音护盾已开启。", "Anti-Crackle Guard enabled.")
                            }
                            (true, false) => {
                                tr(loc, "防爆音护盾已关闭。", "Anti-Crackle Guard disabled.")
                            }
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
    }

    // Tile 7: Do Not Disturb (daemon IPC; greyed out when the shell daemon is offline).
    {
        let tile = tile_of(QuickTile::DoNotDisturb);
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
        render(&tile, dnd.get());
        if ro {
            disable_tile_read_only(&tile, loc);
        } else if !initial.daemon_online {
            set_tile_state(
                &tile,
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
        } else {
            let rt = runtime.clone();
            let tile_c = tile.clone();
            let coord_c = coord.clone();
            tile.btn.connect_clicked(move |_| {
                let prev = dnd.get();
                let next = !prev;
                dnd.set(next);
                render(&tile_c, next);
                let sock = rt.socket_path.clone();
                let coord_done = coord_c.clone();
                let tile_done = tile_c.clone();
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
                            render(&tile_done, prev);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("切换勿扰模式失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling Do Not Disturb: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    },
                );
            });
        }
    }

    // Tile 8: Health & Backup (status + exact destination mirror the live health strip).
    let audit_tile = tile_of(QuickTile::HealthBackup);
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
    let sync_health_tile: HealthTileSyncFn = {
        let audit_w = audit_tile;
        let target_w = Rc::clone(&health_tile_target);
        Rc::new(move |active, kind, text, target| {
            target_w.set(target);
            set_tile_state(&audit_w, active, kind, text, false);
            let tip = format_health_tile_tooltip(target, loc);
            audit_w.btn.set_tooltip_text(Some(&tip));
            audit_w
                .btn
                .update_property(&[gtk4::accessible::Property::Label(&tip)]);
        })
    };

    let sync_wireless_chip: WirelessChipSyncFn = {
        let chip_w = wireless_chip_btn;
        Rc::new(move |snap: &WirelessBatterySnapshot| {
            if let Some(view) = build_wireless_chip_view(&snap.devices, loc) {
                let chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let icon = safe_icon(Some(view.icon_name), "battery-good-symbolic");
                icon.set_pixel_size(14);
                chip_box.append(&icon);

                if let Some(ref raw_name) = view.raw_device_name {
                    let name_lbl = gtk4::Label::new(Some(raw_name));
                    name_lbl.add_css_class("nd-caption");
                    name_lbl.add_css_class("nd-user-content");
                    configure_ellipsize(&name_lbl, 20);
                    chip_box.append(&name_lbl);
                } else if let Some(ref loc_lbl) = view.localized_label {
                    let sum_lbl = gtk4::Label::new(Some(loc_lbl));
                    sum_lbl.add_css_class("nd-caption");
                    chip_box.append(&sum_lbl);
                }

                let pct_badge = gtk4::Label::new(None);
                set_badge_state(&pct_badge, view.badge_kind, &format!("{}%", view.pct));
                pct_badge.add_css_class("nd-badge-inline");
                pct_badge.add_css_class("nd-tabular");
                chip_box.append(&pct_badge);

                chip_w.set_child(Some(&chip_box));
                chip_w.set_visible(true);
            } else {
                chip_w.set_visible(false);
            }
        })
    };

    qc_body.append(&qc_grid);
    attach_cockpit_telemetry_strip(runtime, coord, &qc_body, loc);

    QuickControlsHandles {
        card: qc_card,
        sync_health_tile,
        sync_wireless_chip,
    }
}
