//! Cycle-free UI refresh callback rendering the reorderable End-Zone controls list and
//! declarative status capsule list for `rail_modules_ui`.
//!
//! - **Lifecycle safety**: `RefreshTargets` holds ZERO strong GTK widget references (uses
//!   `WeakSegmentedControl` and `glib::WeakRef` throughout); dynamic row actions guard `if ro`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{RailClockFormat, RailLayoutConfig};

use super::helpers::{describe_probe, sanitize_capsule_input};
use crate::domains::{WeakSegmentedControl, build_list_row, set_pointer};

pub(super) struct RefreshTargets {
    pub(super) order_w: glib::WeakRef<gtk4::Box>,
    pub(super) cap_w: glib::WeakRef<gtk4::Box>,
    pub(super) lunar_w: glib::WeakRef<gtk4::Switch>,
    pub(super) ws_w: glib::WeakRef<gtk4::Switch>,
    pub(super) apps_w: glib::WeakRef<gtk4::Switch>,
    pub(super) media_w: glib::WeakRef<gtk4::Switch>,
    pub(super) dots_w: glib::WeakRef<gtk4::Switch>,
    pub(super) tray_w: glib::WeakRef<gtk4::Switch>,
    pub(super) batt_w: glib::WeakRef<gtk4::Switch>,
    pub(super) perf_w: glib::WeakRef<gtk4::Switch>,
    pub(super) ai_w: glib::WeakRef<gtk4::Switch>,
    pub(super) clock_seg_w: WeakSegmentedControl<RailClockFormat>,
}

pub(super) fn build_refresh_ui(
    state: Rc<RefCell<RailLayoutConfig>>,
    updating: Rc<Cell<bool>>,
    persist_cfg: Rc<dyn Fn(RailLayoutConfig, &'static str)>,
    targets: RefreshTargets,
    ro: bool,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    Rc::new(move || {
        let cfg = state.borrow().clone();
        updating.set(true);
        targets.clock_seg_w.set_active(cfg.clock_format);
        let set_sw = |w: &glib::WeakRef<gtk4::Switch>, val: bool| {
            if let Some(sw) = w.upgrade() {
                sw.set_active(val);
                sw.set_state(val);
            }
        };
        set_sw(&targets.lunar_w, cfg.show_lunar_in_clock);
        set_sw(&targets.ws_w, cfg.show_workspaces);
        set_sw(&targets.apps_w, cfg.show_running_apps);
        set_sw(&targets.media_w, cfg.show_media_capsule);
        set_sw(&targets.dots_w, cfg.show_activity_dots);
        set_sw(&targets.tray_w, cfg.show_tray);
        set_sw(&targets.batt_w, cfg.show_wireless_battery);
        set_sw(&targets.perf_w, cfg.show_perf_button);
        set_sw(&targets.ai_w, cfg.show_ai_button);
        updating.set(false);

        if let Some(list) = targets.order_w.upgrade() {
            while let Some(ch) = list.first_child() {
                list.remove(&ch);
            }
            let len = cfg.end_controls_order.len();
            for (idx, slot) in cfg.end_controls_order.iter().copied().enumerate() {
                let lr = build_list_row(None, slot.label(loc), None, false);
                let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("nd-icon-btn");
                up_btn.set_sensitive(!ro && idx > 0);
                set_pointer(&up_btn);
                let dn_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                dn_btn.add_css_class("nd-icon-btn");
                dn_btn.set_sensitive(!ro && idx + 1 < len);
                set_pointer(&dn_btn);

                {
                    let st_m = Rc::clone(&state);
                    let p_m = Rc::clone(&persist_cfg);
                    up_btn.connect_clicked(move |button| {
                        if ro || !button.is_mapped() || !button.is_sensitive() {
                            return;
                        }
                        let mut next = st_m.borrow().clone();
                        if idx > 0 && idx < next.end_controls_order.len() {
                            next.end_controls_order.swap(idx, idx - 1);
                            p_m(
                                next,
                                tr(loc, "已调整控制区顺序。", "Updated controls order."),
                            );
                        }
                    });
                }
                {
                    let st_m = Rc::clone(&state);
                    let p_m = Rc::clone(&persist_cfg);
                    dn_btn.connect_clicked(move |button| {
                        if ro || !button.is_mapped() || !button.is_sensitive() {
                            return;
                        }
                        let mut next = st_m.borrow().clone();
                        if idx + 1 < next.end_controls_order.len() {
                            next.end_controls_order.swap(idx, idx + 1);
                            p_m(
                                next,
                                tr(loc, "已调整控制区顺序。", "Updated controls order."),
                            );
                        }
                    });
                }
                btns.append(&up_btn);
                btns.append(&dn_btn);
                lr.trailing.append(&btns);
                list.append(&lr.root);
            }
        }

        if let Some(list) = targets.cap_w.upgrade() {
            while let Some(ch) = list.first_child() {
                list.remove(&ch);
            }
            if cfg.capsules.is_empty() {
                let empty = build_list_row(
                    None,
                    tr(loc, "尚未添加状态胶囊", "No custom capsules yet"),
                    Some(tr(
                        loc,
                        "可监控本地端口、系统服务或核心温度。",
                        "Monitor a local port, systemd unit, or thermal zone.",
                    )),
                    false,
                );
                list.append(&empty.root);
            } else {
                for cap in &cfg.capsules {
                    let safe_label = sanitize_capsule_input(&cap.label);
                    let safe_sub = sanitize_capsule_input(&describe_probe(&cap.probe, loc));
                    let lr = build_list_row(None, &safe_label, Some(&safe_sub), false);
                    lr.title.add_css_class("nd-user-content");
                    if let Some(ref s_lbl) = lr.subtitle {
                        s_lbl.add_css_class("nd-user-content");
                    }
                    let cap_id = cap.id.clone();
                    let sw = gtk4::Switch::builder()
                        .active(cap.enabled)
                        .state(cap.enabled)
                        .valign(gtk4::Align::Center)
                        .sensitive(!ro)
                        .build();
                    set_pointer(&sw);
                    {
                        let st_m = Rc::clone(&state);
                        let p_m = Rc::clone(&persist_cfg);
                        let id_c = cap_id.clone();
                        sw.connect_state_set(move |button, active| {
                            if ro || !button.is_mapped() || !button.is_sensitive() {
                                return glib::Propagation::Proceed;
                            }
                            let mut next = st_m.borrow().clone();
                            if let Some(c) = next.capsules.iter_mut().find(|x| x.id == id_c) {
                                c.enabled = active;
                                p_m(next, tr(loc, "已更新胶囊状态。", "Updated capsule state."));
                            }
                            glib::Propagation::Proceed
                        });
                    }
                    let del_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
                    del_btn.add_css_class("nd-icon-btn");
                    del_btn.set_sensitive(!ro);
                    set_pointer(&del_btn);
                    {
                        let st_m = Rc::clone(&state);
                        let p_m = Rc::clone(&persist_cfg);
                        del_btn.connect_clicked(move |button| {
                            if ro || !button.is_mapped() || !button.is_sensitive() {
                                return;
                            }
                            let mut next = st_m.borrow().clone();
                            next.capsules.retain(|x| x.id != cap_id);
                            p_m(next, tr(loc, "已移除状态胶囊。", "Removed status capsule."));
                        });
                    }
                    super::capsule_options::append(
                        &lr.trailing,
                        cap,
                        &state,
                        &persist_cfg,
                        ro,
                        loc,
                    );
                    lr.trailing.append(&sw);
                    lr.trailing.append(&del_btn);
                    list.append(&lr.root);
                }
            }
        }
    })
}
