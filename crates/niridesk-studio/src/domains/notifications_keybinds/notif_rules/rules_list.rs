//! Rule list renderer (toggle, reorder priority, delete) and add-rule submit handler for
//! `notifications_keybinds::notif_rules`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRule;

use super::helpers::{
    index_to_rule_action, localize_rule_title_and_pattern, persist_notification_rules_with_feedback,
    rule_action_label, validate_notification_regex,
};
use crate::domains::{
    DomainCoordinator, build_list, clear_box_children, configure_ellipsize, confirm_destructive,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct NotifRulesUi<'a> {
    pub(super) rules_card: &'a gtk4::Box,
    pub(super) ro_tip: &'static str,
    pub(super) rules_state: &'a Rc<RefCell<Vec<NotificationRule>>>,
    pub(super) rules_busy: &'a Rc<Cell<bool>>,
    pub(super) name_entry: &'a gtk4::Entry,
    pub(super) app_entry: &'a gtk4::Entry,
    pub(super) summary_entry: &'a gtk4::Entry,
    pub(super) action_dd: &'a gtk4::DropDown,
    pub(super) btn_add_rule: &'a gtk4::Button,
    pub(super) rules_status_lbl: &'a gtk4::Label,
    pub(super) rules_list_box: &'a gtk4::Box,
    pub(super) validate_inputs: &'a Rc<dyn Fn()>,
}

pub(super) fn wire_rules_list_and_add(
    ui: NotifRulesUi<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let rules_card = ui.rules_card;
    let ro_tip = ui.ro_tip;
    let rules_state = ui.rules_state;
    let rules_busy = ui.rules_busy;
    let name_entry = ui.name_entry;
    let app_entry = ui.app_entry;
    let summary_entry = ui.summary_entry;
    let action_dd = ui.action_dd;
    let btn_add_rule = ui.btn_add_rule;
    let rules_status_lbl = ui.rules_status_lbl;
    let rules_list_box = ui.rules_list_box;
    let validate_inputs = ui.validate_inputs;

    type RebuildRulesFn = Rc<dyn Fn()>;
    let rebuild_slot: Rc<RefCell<Option<RebuildRulesFn>>> = Rc::new(RefCell::new(None));
    let rebuild_slot_weak = Rc::downgrade(&rebuild_slot);

    let rebuild_rules_fn: RebuildRulesFn = {
        let list_weak = rules_list_box.downgrade();
        let state_ref = Rc::clone(rules_state);
        let busy_ref = Rc::clone(rules_busy);
        let rt_base = runtime.clone();
        let slot_weak = rebuild_slot_weak.clone();
        let coord_base = coord.clone();
        let status_weak = rules_status_lbl.downgrade();
        let validate_weak = Rc::downgrade(validate_inputs);

        Rc::new(move || {
            let Some(list_container) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_container);
            let snapshot = state_ref.borrow().clone();
            if snapshot.is_empty() {
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无自定义通知过滤规则，可在上方输入应用或标题正则快速添加。",
                    "No custom notification rules configured yet. Add an application or summary rule above.",
                )));
                empty_lbl.add_css_class("nd-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                list_container.append(&empty_lbl);
                return;
            }

            let total = snapshot.len();
            let ro = rt_base.read_only_mode;
            let is_busy = busy_ref.get();
            let rules_list = build_list();
            for (idx, rule) in snapshot.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let (disp_title, title_is_user, disp_pattern, pat_is_user) =
                    localize_rule_title_and_pattern(rule, idx, loc);

                let sw = gtk4::Switch::new();
                sw.set_active(rule.enabled);
                sw.set_valign(gtk4::Align::Center);
                let sw_a11y = if loc.is_zh() {
                    format!("启用通知规则 {disp_title}")
                } else {
                    format!("Enable notification rule {disp_title}")
                };
                sw.update_property(&[gtk4::accessible::Property::Label(&sw_a11y)]);
                set_pointer(&sw);
                if ro || is_busy {
                    sw.set_sensitive(false);
                    if ro {
                        sw.set_tooltip_text(Some(ro_tip));
                    }
                }

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nd-row-title");
                if title_is_user {
                    t_lbl.add_css_class("nd-user-content");
                }
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 40);

                let p_lbl = gtk4::Label::new(Some(&disp_pattern));
                p_lbl.add_css_class("nd-caption");
                if pat_is_user {
                    p_lbl.add_css_class("nd-user-content");
                }
                p_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&p_lbl, 56);

                text_col.append(&t_lbl);
                text_col.append(&p_lbl);

                let act_badge = gtk4::Label::new(Some(rule_action_label(rule.action, loc)));
                act_badge.add_css_class("nd-badge");
                act_badge.add_css_class("nd-badge-accent");
                act_badge.set_valign(gtk4::Align::Center);

                let up_tip = tr(loc, "上移规则优先级", "Move rule up");
                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("nd-icon-btn");
                up_btn.set_valign(gtk4::Align::Center);
                up_btn.set_tooltip_text(Some(if ro { ro_tip } else { up_tip }));
                let up_a11y = if loc.is_zh() {
                    format!("上移通知规则 {disp_title}")
                } else {
                    format!("Move notification rule {disp_title} up")
                };
                up_btn.update_property(&[gtk4::accessible::Property::Label(&up_a11y)]);
                up_btn.set_sensitive(!ro && !is_busy && idx > 0);
                set_pointer(&up_btn);

                let down_tip = tr(loc, "下移规则优先级", "Move rule down");
                let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("nd-icon-btn");
                down_btn.set_valign(gtk4::Align::Center);
                down_btn.set_tooltip_text(Some(if ro { ro_tip } else { down_tip }));
                let down_a11y = if loc.is_zh() {
                    format!("下移通知规则 {disp_title}")
                } else {
                    format!("Move notification rule {disp_title} down")
                };
                down_btn.update_property(&[gtk4::accessible::Property::Label(&down_a11y)]);
                down_btn.set_sensitive(!ro && !is_busy && idx + 1 < total);
                set_pointer(&down_btn);

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nd-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                let del_a11y = if loc.is_zh() {
                    format!("删除通知规则 {disp_title}")
                } else {
                    format!("Delete notification rule {disp_title}")
                };
                del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
                set_pointer(&del_btn);
                if ro || is_busy {
                    del_btn.set_sensitive(false);
                    if ro {
                        del_btn.set_tooltip_text(Some(ro_tip));
                    }
                }

                // Toggle enabled: clone candidate, commit only on persistence success (full rollback on Err).
                let rule_id_toggle = rule.id.clone();
                let st_toggle = Rc::clone(&state_ref);
                let busy_toggle = Rc::clone(&busy_ref);
                let rt_toggle = rt_base.clone();
                let slot_toggle = slot_weak.clone();
                let coord_toggle = coord_base.clone();
                let status_toggle = status_weak.clone();
                let val_toggle = validate_weak.clone();
                sw.connect_state_set(move |sw_ref, enabled| {
                    if rt_toggle.read_only_mode || busy_toggle.get() {
                        return glib::Propagation::Stop;
                    }
                    let Some(status_lbl) = status_toggle.upgrade() else {
                        return glib::Propagation::Stop;
                    };
                    let mut candidate = st_toggle.borrow().clone();
                    let mut found = false;
                    if let Some(target) = candidate.iter_mut().find(|r| r.id == rule_id_toggle) {
                        target.enabled = enabled;
                        found = true;
                    }
                    if !found {
                        return glib::Propagation::Stop;
                    }
                    // Disable switch in-place without destroying it inside its own `state-set` handler.
                    busy_toggle.set(true);
                    sw_ref.set_sensitive(false);
                    if let Some(v) = val_toggle.upgrade() {
                        v();
                    }

                    let candidate_done = candidate.clone();
                    let st_done = Rc::clone(&st_toggle);
                    let busy_done = Rc::clone(&busy_toggle);
                    let slot_done = slot_toggle.clone();
                    let val_done = val_toggle.clone();
                    persist_notification_rules_with_feedback(
                        &rt_toggle,
                        candidate,
                        &coord_toggle,
                        &status_lbl,
                        None,
                        loc,
                        move |persisted| {
                            busy_done.set(false);
                            if persisted {
                                *st_done.borrow_mut() = candidate_done;
                            }
                            if let Some(v) = val_done.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        },
                    );
                    glib::Propagation::Proceed
                });

                // Priority move up: commit only on persistence success.
                let rule_id_up = rule.id.clone();
                let st_up = Rc::clone(&state_ref);
                let busy_up = Rc::clone(&busy_ref);
                let rt_up = rt_base.clone();
                let slot_up = slot_weak.clone();
                let coord_up = coord_base.clone();
                let status_up = status_weak.clone();
                let val_up = validate_weak.clone();
                up_btn.connect_clicked(move |_| {
                    if rt_up.read_only_mode || busy_up.get() {
                        return;
                    }
                    let Some(status_lbl) = status_up.upgrade() else {
                        return;
                    };
                    let mut candidate = st_up.borrow().clone();
                    let moved = if let Some(pos) = candidate.iter().position(|r| r.id == rule_id_up)
                        && pos > 0
                    {
                        candidate.swap(pos, pos - 1);
                        true
                    } else {
                        false
                    };
                    if !moved {
                        return;
                    }
                    busy_up.set(true);
                    if let Some(v) = val_up.upgrade() {
                        v();
                    }
                    if let Some(slot) = slot_up.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }

                    let candidate_done = candidate.clone();
                    let st_done = Rc::clone(&st_up);
                    let busy_done = Rc::clone(&busy_up);
                    let slot_done = slot_up.clone();
                    let val_done = val_up.clone();
                    persist_notification_rules_with_feedback(
                        &rt_up,
                        candidate,
                        &coord_up,
                        &status_lbl,
                        Some(tr(
                            loc,
                            "已上移通知规则优先级。",
                            "Moved notification rule higher in priority.",
                        )),
                        loc,
                        move |persisted| {
                            busy_done.set(false);
                            if persisted {
                                *st_done.borrow_mut() = candidate_done;
                            }
                            if let Some(v) = val_done.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        },
                    );
                });

                // Priority move down: commit only on persistence success.
                let rule_id_down = rule.id.clone();
                let st_down = Rc::clone(&state_ref);
                let busy_down = Rc::clone(&busy_ref);
                let rt_down = rt_base.clone();
                let slot_down = slot_weak.clone();
                let coord_down = coord_base.clone();
                let status_down = status_weak.clone();
                let val_down = validate_weak.clone();
                down_btn.connect_clicked(move |_| {
                    if rt_down.read_only_mode || busy_down.get() {
                        return;
                    }
                    let Some(status_lbl) = status_down.upgrade() else {
                        return;
                    };
                    let mut candidate = st_down.borrow().clone();
                    let moved = if let Some(pos) = candidate.iter().position(|r| r.id == rule_id_down)
                        && pos + 1 < candidate.len()
                    {
                        candidate.swap(pos, pos + 1);
                        true
                    } else {
                        false
                    };
                    if !moved {
                        return;
                    }
                    busy_down.set(true);
                    if let Some(v) = val_down.upgrade() {
                        v();
                    }
                    if let Some(slot) = slot_down.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }

                    let candidate_done = candidate.clone();
                    let st_done = Rc::clone(&st_down);
                    let busy_done = Rc::clone(&busy_down);
                    let slot_done = slot_down.clone();
                    let val_done = val_down.clone();
                    persist_notification_rules_with_feedback(
                        &rt_down,
                        candidate,
                        &coord_down,
                        &status_lbl,
                        Some(tr(
                            loc,
                            "已下移通知规则优先级。",
                            "Moved notification rule lower in priority.",
                        )),
                        loc,
                        move |persisted| {
                            busy_done.set(false);
                            if persisted {
                                *st_done.borrow_mut() = candidate_done;
                            }
                            if let Some(v) = val_done.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        },
                    );
                });

                // Delete rule: confirm first, commit only on persistence success.
                let rule_id_del = rule.id.clone();
                let rule_title_del = disp_title.clone();
                let st_del = Rc::clone(&state_ref);
                let busy_del = Rc::clone(&busy_ref);
                let rt_del = rt_base.clone();
                let slot_del = slot_weak.clone();
                let coord_del = coord_base.clone();
                let status_del = status_weak.clone();
                let val_del = validate_weak.clone();
                del_btn.connect_clicked(move |btn| {
                    if rt_del.read_only_mode || busy_del.get() {
                        return;
                    }
                    let heading = tr(loc, "确认删除该通知规则？", "Delete notification rule?");
                    let body = if loc.is_zh() {
                        format!("即将永久删除规则“{rule_title_del}”，删除后将立即刷新通知守护进程。")
                    } else {
                        format!("Permanently delete rule \"{rule_title_del}\" and reload the notification daemon?")
                    };
                    let accept = tr(loc, "删除规则", "Delete Rule");
                    let rule_id_ok = rule_id_del.clone();
                    let st_ok = Rc::clone(&st_del);
                    let busy_ok = Rc::clone(&busy_del);
                    let rt_ok = rt_del.clone();
                    let slot_ok = slot_del.clone();
                    let coord_ok = coord_del.clone();
                    let status_ok = status_del.clone();
                    let val_ok = val_del.clone();
                    confirm_destructive(Some(btn), heading, &body, accept, move || {
                        if rt_ok.read_only_mode || busy_ok.get() {
                            return;
                        }
                        let Some(status_lbl) = status_ok.upgrade() else {
                            return;
                        };
                        let mut candidate = st_ok.borrow().clone();
                        candidate.retain(|r| r.id != rule_id_ok);
                        busy_ok.set(true);
                        if let Some(v) = val_ok.upgrade() {
                            v();
                        }
                        if let Some(slot) = slot_ok.upgrade()
                            && let Some(ref cb) = *slot.borrow()
                        {
                            cb();
                        }

                        let candidate_done = candidate.clone();
                        let st_done = Rc::clone(&st_ok);
                        let busy_done = Rc::clone(&busy_ok);
                        let slot_done = slot_ok.clone();
                        let val_done = val_ok.clone();
                        persist_notification_rules_with_feedback(
                            &rt_ok,
                            candidate,
                            &coord_ok,
                            &status_lbl,
                            Some(tr(
                                loc,
                                "已删除通知过滤规则。",
                                "Deleted notification rule.",
                            )),
                            loc,
                            move |persisted| {
                                busy_done.set(false);
                                if persisted {
                                    *st_done.borrow_mut() = candidate_done;
                                }
                                if let Some(v) = val_done.upgrade() {
                                    v();
                                }
                                if let Some(slot) = slot_done.upgrade()
                                    && let Some(ref cb) = *slot.borrow()
                                {
                                    cb();
                                }
                            },
                        );
                    });
                });

                row.append(&sw);
                row.append(&text_col);
                row.append(&act_badge);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&del_btn);
                rules_list.append(&row);
            }
            list_container.append(&rules_list);
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    {
        // Clear the slot on card destroy so closures held inside it drop immediately.
        let slot_destroy = Rc::clone(&rebuild_slot);
        rules_card.connect_destroy(move |_| {
            *slot_destroy.borrow_mut() = None;
        });
    }
    rebuild_rules_fn();

    validate_inputs();
    {
        let v = Rc::clone(validate_inputs);
        app_entry.connect_changed(move |_| v());
    }
    {
        let v = Rc::clone(validate_inputs);
        summary_entry.connect_changed(move |_| v());
    }

    for entry in [&name_entry, &app_entry, &summary_entry] {
        let btn_act = btn_add_rule.clone();
        entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }

    {
        let st_add = Rc::clone(rules_state);
        let busy_add = Rc::clone(rules_busy);
        let rt_add = runtime.clone();
        let slot_add = rebuild_slot_weak;
        let ne = name_entry.clone();
        let ae = app_entry.clone();
        let se = summary_entry.clone();
        let dd = action_dd.clone();
        let status_c = rules_status_lbl.clone();
        let coord_add = coord.clone();
        let val_add = Rc::clone(validate_inputs);

        btn_add_rule.connect_clicked(move |_| {
            if rt_add.read_only_mode || busy_add.get() {
                return;
            }
            let app_pat = ae.text().trim().to_string();
            let sum_pat = se.text().trim().to_string();
            if app_pat.is_empty() && sum_pat.is_empty() {
                status_c.add_css_class("error");
                status_c.set_text(tr(
                    loc,
                    "请至少填写应用匹配正则或标题匹配正则中的一项。",
                    "Please enter at least an application regex or summary regex.",
                ));
                return;
            }
            if let Err(err) = validate_notification_regex(&app_pat)
                .and_then(|()| validate_notification_regex(&sum_pat))
            {
                status_c.add_css_class("error");
                let base = tr(
                    loc,
                    "正则表达式语法无效，请检查括号、转义符或不支持的扩展语法。",
                    "Invalid regular expression syntax; check brackets, escapes, or unsupported extensions.",
                );
                status_c.set_text(&format!("{base} ({err})"));
                return;
            }
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let raw_title = ne.text().trim().to_string();
            let next_idx = st_add.borrow().len() + 1;
            let rule_name = if !raw_title.is_empty() {
                raw_title
            } else if loc.is_zh() {
                format!("通知过滤规则 #{next_idx:02}")
            } else {
                format!("Notification Rule #{next_idx:02}")
            };

            let new_rule = NotificationRule {
                id: format!("rule-{ts}"),
                name: rule_name,
                enabled: true,
                app_name_regex: (!app_pat.is_empty()).then_some(app_pat),
                summary_regex: (!sum_pat.is_empty()).then_some(sum_pat),
                body_regex: None,
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: index_to_rule_action(dd.selected()),
            };

            let mut candidate = st_add.borrow().clone();
            candidate.push(new_rule);

            busy_add.set(true);
            val_add();
            if let Some(slot) = slot_add.upgrade()
                && let Some(ref cb) = *slot.borrow()
            {
                cb();
            }

            let candidate_done = candidate.clone();
            let st_done = Rc::clone(&st_add);
            let busy_done = Rc::clone(&busy_add);
            let slot_done = slot_add.clone();
            let val_done = Rc::clone(&val_add);
            let ne_done = ne.downgrade();
            let ae_done = ae.downgrade();
            let se_done = se.downgrade();
            persist_notification_rules_with_feedback(
                &rt_add,
                candidate,
                &coord_add,
                &status_c,
                Some(tr(
                    loc,
                    "已保存新通知过滤规则并写入本地数据库。",
                    "Saved notification rule to persistent store.",
                )),
                loc,
                move |persisted| {
                    busy_done.set(false);
                    if persisted {
                        *st_done.borrow_mut() = candidate_done;
                        if let Some(e) = ne_done.upgrade() {
                            e.set_text("");
                        }
                        if let Some(e) = ae_done.upgrade() {
                            e.set_text("");
                        }
                        if let Some(e) = se_done.upgrade() {
                            e.set_text("");
                        }
                    }
                    val_done();
                    if let Some(slot) = slot_done.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }
                },
            );
        });
    }

}
