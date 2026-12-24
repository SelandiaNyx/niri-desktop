//! Bluetooth adapter refresh button, bounded map/unmap/destroy discovery polling timer,
//! adapter power switch, and peripheral discovery scan toggle wiring.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::BluezClient;

use super::BtUiRendererWeakSlot;
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Wire manual refresh, discovery polling timer (`SourceId` cleaned on unmap/destroy),
/// adapter power switch, and scan toggle button for `"net-bluetooth"`.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_adapter_controls(
    bt_card: &gtk4::Box,
    bt_adapter_badge: &gtk4::Label,
    bt_switch: &gtk4::Switch,
    bt_scan_btn: &gtk4::ToggleButton,
    bt_refresh_btn: &gtk4::Button,
    suppress_bt_switch: Rc<Cell<bool>>,
    discovering_flag: Rc<Cell<bool>>,
    render_bt_weak: BtUiRendererWeakSlot,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    // Manual Refresh button + bounded live discovery polling while scanning and visible.
    let bt_refresh_busy = Rc::new(Cell::new(false));
    {
        let rt_rf = runtime.clone();
        let coord_rf = coord.clone();
        let slot_rf = render_bt_weak.clone();
        let badge_rf = bt_adapter_badge.clone();
        let busy_rf = Rc::clone(&bt_refresh_busy);
        bt_refresh_btn.connect_clicked(move |btn| {
            if busy_rf.get() {
                return;
            }
            busy_rf.set(true);
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let slot_done = slot_rf.clone();
            let badge_done = badge_rf.clone();
            let coord_done = coord_rf.clone();
            let busy_done = Rc::clone(&busy_rf);
            coord_rf.spawn_scoped(
                &rt_rf,
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(snap) => {
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(&snap);
                            }
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "刷新失败", "Refresh Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("刷新蓝牙设备失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed refreshing Bluetooth devices: {err}")
                                }
                            });
                        }
                    }
                },
            );
        });
    }
    if !runtime.read_only_mode {
        let timer_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let card_w = bt_card.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let rt_poll = runtime.clone();
        let coord_poll = coord.clone();
        let expected_gen = coord.generation();
        let slot_poll = render_bt_weak.clone();
        let disc_poll = Rc::clone(&discovering_flag);
        let busy_poll = Rc::clone(&bt_refresh_busy);
        let tid_cleanup = Rc::clone(&timer_id);
        let start_poll = {
            let tid_slot = Rc::clone(&timer_id);
            move || {
                if tid_slot.borrow().is_some() {
                    return;
                }
                let card_w = card_w.clone();
                let active_tab_ref = Rc::clone(&active_tab_ref);
                let rt_poll = rt_poll.clone();
                let coord_poll = coord_poll.clone();
                let slot_poll = slot_poll.clone();
                let disc_poll = Rc::clone(&disc_poll);
                let busy_poll = Rc::clone(&busy_poll);
                let tid_inner = Rc::clone(&tid_slot);
                let id = glib::timeout_add_local(Duration::from_secs(4), move || {
                    let Some(c) = card_w.upgrade() else {
                        *tid_inner.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    };
                    if coord_poll.generation() != expected_gen {
                        *tid_inner.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    }
                    if !c.is_mapped()
                        || !c.is_visible()
                        || *active_tab_ref.borrow() != StudioTab::NetworkRemote
                        || !disc_poll.get()
                        || busy_poll.get()
                    {
                        return glib::ControlFlow::Continue;
                    }
                    busy_poll.set(true);
                    let slot_done = slot_poll.clone();
                    let busy_done = Rc::clone(&busy_poll);
                    coord_poll.spawn_scoped(
                        &rt_poll,
                        async move {
                            let bz = BluezClient::connect_system()
                                .await
                                .map_err(|e| e.to_string())?;
                            bz.snapshot().await.map_err(|e| e.to_string())
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Ok(snap) = res
                                && let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(&snap);
                            }
                        },
                    );
                    glib::ControlFlow::Continue
                });
                *tid_slot.borrow_mut() = Some(id);
            }
        };
        let start_on_map = start_poll.clone();
        bt_card.connect_map(move |_| start_on_map());
        let tid_unmap = Rc::clone(&timer_id);
        bt_card.connect_unmap(move |_| {
            if let Some(id) = tid_unmap.borrow_mut().take() {
                id.remove();
            }
        });
        bt_card.connect_destroy(move |_| {
            if let Some(id) = tid_cleanup.borrow_mut().take() {
                id.remove();
            }
        });
    }

    // Wire Bluetooth adapter power & scan controls
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_bt_switch);
        let slot_b = render_bt_weak.clone();
        let coord_c = coord.clone();
        bt_switch.connect_state_set(move |sw, powered| {
            if sup.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let sup_done = Rc::clone(&sup);
            let slot_done = slot_b.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    bz.set_powered(powered).await.map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok(s) => {
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(&s);
                            }
                            coord_done.toast(if powered {
                                tr(loc, "蓝牙适配器已开启。", "Bluetooth adapter powered on.")
                            } else {
                                tr(loc, "蓝牙适配器已关闭。", "Bluetooth adapter powered off.")
                            });
                        }
                        Err(err) => {
                            sup_done.set(true);
                            sw_done.set_active(!powered);
                            sw_done.set_state(!powered);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换蓝牙开关失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling Bluetooth power: {err}"),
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
        let sup = Rc::clone(&suppress_bt_switch);
        let slot_b = render_bt_weak;
        let coord_c = coord.clone();
        bt_scan_btn.connect_toggled(move |btn| {
            if sup.get() || rt.read_only_mode {
                return;
            }
            let active = btn.is_active();
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let sup_done = Rc::clone(&sup);
            let slot_done = slot_b.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    bz.set_discovery(active).await.map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(320)).await;
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(s) => {
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(&s);
                            }
                            coord_done.toast(if active {
                                tr(loc, "已开始搜索周边蓝牙外设。", "Bluetooth discovery started.")
                            } else {
                                tr(loc, "已停止蓝牙设备搜索。", "Bluetooth discovery stopped.")
                            });
                        }
                        Err(err) => {
                            sup_done.set(true);
                            btn_done.set_active(!active);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("蓝牙扫描操作失败：{err}"),
                                UiLocale::EnUs => format!("Bluetooth scan failed: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }
}
