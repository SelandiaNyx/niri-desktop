//! Wi-Fi radio switch, scan button, and disconnect button handlers for
//! `network_remote::wifi_interfaces`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NetworkManagerClient;

use super::super::NetSyncHooks;
use super::helpers::{NetUiRendererWeakSlot, fetch_nm_state_checked};
use super::wifi_card::sanitize_nm_error_text;
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

pub(super) struct WifiControlsUi<'a> {
    pub(super) suppress_nm_switch: &'a Rc<Cell<bool>>,
    pub(super) wifi_switch: &'a gtk4::Switch,
    pub(super) scan_wifi_btn: &'a gtk4::Button,
    pub(super) disconnect_wifi_btn: &'a gtk4::Button,
    pub(super) net_feedback_lbl: &'a gtk4::Label,
    pub(super) render_net_weak: &'a NetUiRendererWeakSlot,
}

pub(super) fn wire_wifi_controls(
    ui: WifiControlsUi<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) {
    let suppress_nm_switch = ui.suppress_nm_switch;
    let wifi_switch = ui.wifi_switch;
    let scan_wifi_btn = ui.scan_wifi_btn;
    let disconnect_wifi_btn = ui.disconnect_wifi_btn;
    let net_feedback_lbl = ui.net_feedback_lbl;
    let render_net_weak = ui.render_net_weak;

    // Wire Wi-Fi radio switch, scan button, and disconnect button
    {
        let rt = runtime.clone();
        let sup = Rc::clone(suppress_nm_switch);
        let slot_n = render_net_weak.clone();
        let hooks_c = sync_hooks.clone();
        let coord_c = coord.clone();
        wifi_switch.connect_state_set(move |sw, enabled| {
            if sup.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let sw_done_w = sw.downgrade();
            let sup_done = Rc::clone(&sup);
            let slot_done = slot_n.clone();
            let hooks_done = hooks_c.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    nm.set_wifi_enabled(enabled)
                        .await
                        .map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    fetch_nm_state_checked(&nm, enabled).await
                },
                move |res| {
                    let sw_opt = sw_done_w.upgrade();
                    if let Some(ref sw_done) = sw_opt {
                        sw_done.set_sensitive(true);
                    }
                    match res {
                        Ok((st, aps)) => {
                            let render_fn = slot_done.upgrade().and_then(|s| s.borrow().clone());
                            if let Some(f) = render_fn {
                                f(Some(&st), &aps);
                            }
                            coord_done.toast(if enabled {
                                tr(loc, "Wi-Fi 无线开关已开启。", "Wi-Fi radio enabled.")
                            } else {
                                tr(loc, "Wi-Fi 无线开关已关闭。", "Wi-Fi radio disabled.")
                            });
                            hooks_done.trigger_interfaces();
                            hooks_done.trigger_profiles();
                        }
                        Err(err) => {
                            if let Some(sw_done) = sw_opt {
                                sup_done.set(true);
                                sw_done.set_active(!enabled);
                                sw_done.set_state(!enabled);
                                sup_done.set(false);
                            }
                            let safe_err = sanitize_nm_error_text(&err);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换 Wi-Fi 开关失败：{safe_err}"),
                                UiLocale::EnUs => {
                                    format!("Failed toggling Wi-Fi radio: {safe_err}")
                                }
                            });
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }
    {
        let rt = runtime.clone();
        let slot_n = render_net_weak.clone();
        let hooks_c = sync_hooks.clone();
        let fb_lbl_w = net_feedback_lbl.downgrade();
        let coord_c = coord.clone();
        scan_wifi_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            if let Some(fb_lbl) = fb_lbl_w.upgrade() {
                fb_lbl.set_text(tr(
                    loc,
                    "正在扫描周边无线热点…",
                    "Scanning wireless channels...",
                ));
            }
            let read_only = rt.read_only_mode;
            let slot_done = slot_n.clone();
            let hooks_done = hooks_c.clone();
            let fb_done_w = fb_lbl_w.clone();
            let btn_done_w = btn.downgrade();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    let scan_err = if !read_only {
                        let e = nm.request_wifi_scan().await.err().map(|x| x.to_string());
                        if e.is_none() {
                            tokio::time::sleep(Duration::from_millis(380)).await;
                        }
                        e
                    } else {
                        None
                    };
                    let (st, aps) = fetch_nm_state_checked(&nm, true).await?;
                    Ok::<_, String>((st, aps, scan_err))
                },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok((st, aps, scan_err)) => {
                            if let Some(err) = scan_err {
                                let safe_err = sanitize_nm_error_text(&err);
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("主动扫描失败（已保留 {} 个缓存热点）：{safe_err}", aps.len())
                                    }
                                    UiLocale::EnUs => {
                                        format!("Active scan failed (showing {} cached): {safe_err}", aps.len())
                                    }
                                };
                                if let Some(fb_done) = fb_done_w.upgrade() {
                                    fb_done.set_text(&msg);
                                }
                                coord_done.toast(&msg);
                            } else if let Some(fb_done) = fb_done_w.upgrade() {
                                fb_done.set_text(&match loc {
                                    UiLocale::ZhCn => {
                                        format!("扫描完成，发现 {} 个无线网络。", aps.len())
                                    }
                                    UiLocale::EnUs => {
                                        format!("Scan complete: {} wireless networks found.", aps.len())
                                    }
                                });
                            }
                            let render_fn = slot_done.upgrade().and_then(|s| s.borrow().clone());
                            if let Some(f) = render_fn {
                                f(Some(&st), &aps);
                            }
                            hooks_done.trigger_interfaces();
                        }
                        Err(err) => {
                            let safe_err = sanitize_nm_error_text(&err);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("扫描无线热点失败：{safe_err}"),
                                UiLocale::EnUs => format!("Wi-Fi scan failed: {safe_err}"),
                            };
                            if let Some(fb_done) = fb_done_w.upgrade() {
                                fb_done.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let slot_n = render_net_weak.clone();
        let hooks_c = sync_hooks.clone();
        let fb_lbl_w = net_feedback_lbl.downgrade();
        let coord_c = coord.clone();
        disconnect_wifi_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let btn_run_w = btn.downgrade();
            let rt_run = rt.clone();
            let slot_run = slot_n.clone();
            let hooks_run = hooks_c.clone();
            let fb_run_w = fb_lbl_w.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                tr(loc, "断开当前 Wi-Fi 连接？", "Disconnect Active Wi-Fi?"),
                tr(
                    loc,
                    "断开后正在进行的下载、SSH 会话或在线通话可能会中断。是否继续？",
                    "Active downloads, SSH sessions, or calls over Wi-Fi may be interrupted. Continue?",
                ),
                tr(loc, "断开连接", "Disconnect"),
                move || {
                    if let Some(btn_run) = btn_run_w.upgrade() {
                        btn_run.set_sensitive(false);
                    }
                    let btn_done_w = btn_run_w.clone();
                    let slot_done = slot_run.clone();
                    let hooks_done = hooks_run.clone();
                    let fb_done_w = fb_run_w.clone();
                    let coord_done = coord_run.clone();
                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let nm = NetworkManagerClient::connect_system()
                                .await
                                .map_err(|e| e.to_string())?;
                            nm.disconnect_wifi().await.map_err(|e| e.to_string())?;
                            fetch_nm_state_checked(&nm, true).await
                        },
                        move |res| {
                            if let Some(btn_done) = btn_done_w.upgrade() {
                                btn_done.set_sensitive(true);
                            }
                            match res {
                                Ok((st, aps)) => {
                                    let msg = tr(
                                        loc,
                                        "已断开无线连接。",
                                        "Disconnected wireless network.",
                                    );
                                    if let Some(fb_done) = fb_done_w.upgrade() {
                                        fb_done.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                    let render_fn =
                                        slot_done.upgrade().and_then(|s| s.borrow().clone());
                                    if let Some(f) = render_fn {
                                        f(Some(&st), &aps);
                                    }
                                    hooks_done.trigger_interfaces();
                                    hooks_done.trigger_profiles();
                                }
                                Err(err) => {
                                    let safe_err = sanitize_nm_error_text(&err);
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("断开无线网络失败：{safe_err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed disconnecting Wi-Fi: {safe_err}")
                                        }
                                    };
                                    if let Some(fb_done) = fb_done_w.upgrade() {
                                        fb_done.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }
}
