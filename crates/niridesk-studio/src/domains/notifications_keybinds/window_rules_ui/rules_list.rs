//! Saved custom window rules list renderer (`wire_rules_list_builder`) with edit,
//! toggle, delete, reorder, and staged `niri validate` hot-reload.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomWindowRule, NiriAction, save_custom_window_rules_validated};

use super::super::set_flow_children_unfocusable;
use super::composer_ui::{RebuildFn, RulesComposerUi};
use super::templates_helpers::{
    format_opacity_badge, format_rules_badge, format_width_badge, format_workspace_badge,
};
use crate::domains::{
    DomainCoordinator, build_list, clear_box_children, configure_ellipsize, confirm_destructive,
    make_pill_button, set_disclosure_expanded, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) fn wire_rules_list_builder(
    ui: &RulesComposerUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let card = ui.card.clone();
    let builder_disc = ui.builder_disc.clone();
    let count_badge = ui.count_badge.clone();
    let rules_list_box = ui.rules_list_box.clone();
    let name_entry = ui.name_entry.clone();
    let app_id_entry = ui.app_id_entry.clone();
    let title_entry = ui.title_entry.clone();
    let workspace_entry = ui.workspace_entry.clone();
    let floating_sw = ui.floating_sw.clone();
    let maximized_sw = ui.maximized_sw.clone();
    let fullscreen_sw = ui.fullscreen_sw.clone();
    let privacy_sw = ui.privacy_sw.clone();
    let opacity_sw = ui.opacity_sw.clone();
    let width_sw = ui.width_sw.clone();
    let opacity_scale = ui.opacity_scale.clone();
    let opacity_ro = ui.opacity_ro.clone();
    let width_scale = ui.width_scale.clone();
    let width_ro = ui.width_ro.clone();
    let status_lbl = ui.status_lbl.clone();
    let btn_save_rule = ui.btn_save_rule.clone();
    let btn_cancel_edit = ui.btn_cancel_edit.clone();
    let rules_state = ui.rules_state.clone();
    let rules_loading = ui.rules_loading.clone();
    let editing_rule_id = ui.editing_rule_id.clone();
    let save_busy = ui.save_busy.clone();
    let niri_dir = ui.niri_dir.clone();
    let rebuild_slot = ui.rebuild_slot.clone();
    let rebuild_slot_weak = ui.rebuild_slot_weak.clone();
    let reset_form_fn = ui.reset_form_fn.clone();
    let validate_live = ui.validate_live.clone();
    let ro_tip = ui.ro_tip;
    let rebuild_rules_fn: RebuildFn = {
        let list_weak = rules_list_box.downgrade();
        let state_ref = Rc::clone(&rules_state);
        let loading_ref = Rc::clone(&rules_loading);
        let badge_weak = count_badge.downgrade();
        let rt_base = runtime.clone();
        let coord_base = coord.clone();
        let status_weak = status_lbl.downgrade();
        let busy_base = Rc::clone(&save_busy);
        let save_btn_weak = btn_save_rule.downgrade();
        let slot_weak = rebuild_slot_weak.clone();
        let dir_base = niri_dir.clone();

        let edit_id_ref = Rc::clone(&editing_rule_id);
        let ne_edit = name_entry.downgrade();
        let ae_edit = app_id_entry.downgrade();
        let te_edit = title_entry.downgrade();
        let wse_edit = workspace_entry.downgrade();
        let fl_edit = floating_sw.downgrade();
        let mx_edit = maximized_sw.downgrade();
        let fs_edit = fullscreen_sw.downgrade();
        let pr_edit = privacy_sw.downgrade();
        let op_sw_edit = opacity_sw.downgrade();
        let op_sc_edit = opacity_scale.downgrade();
        let op_ro_edit = opacity_ro.downgrade();
        let wd_sw_edit = width_sw.downgrade();
        let wd_sc_edit = width_scale.downgrade();
        let wd_ro_edit = width_ro.downgrade();
        let b_cancel_edit = btn_cancel_edit.downgrade();
        let builder_disc_edit = builder_disc.clone();
        let rst_edit = Rc::clone(&reset_form_fn);
        let val_edit = Rc::downgrade(&validate_live);

        Rc::new(move || {
            let Some(list_w) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            if loading_ref.get() {
                if let Some(bw) = badge_weak.upgrade() {
                    bw.set_text(tr(loc, "读取中…", "Loading…"));
                }
                let loading_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在读取自定义窗口规则配置…",
                    "Loading custom window rules…",
                )));
                loading_lbl.add_css_class("nd-caption");
                loading_lbl.set_halign(gtk4::Align::Start);
                list_w.append(&loading_lbl);
                return;
            }
            let snapshot = state_ref.borrow().clone();
            if let Some(bw) = badge_weak.upgrade() {
                bw.set_text(&format_rules_badge(&snapshot, loc));
            }

            if snapshot.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无自定义窗口规则，可在上方填写应用正则与窗口属性后校验添加。",
                    "No custom window rules configured yet. Fill in an app regex and properties above.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_wrap(true);
                list_w.append(&empty);
                return;
            }

            let ro = rt_base.read_only_mode;
            let is_busy = busy_base.get();
            let rules_list = build_list();

            for rule in snapshot {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let title_str = if rule.name.trim().is_empty() {
                    rule.app_id_regex.clone()
                } else {
                    rule.name.trim().to_string()
                };

                let sw = gtk4::Switch::new();
                sw.set_active(rule.enabled);
                sw.set_valign(gtk4::Align::Center);
                let sw_a11y = if loc.is_zh() {
                    format!("启用窗口规则 {title_str}")
                } else {
                    format!("Enable window rule {title_str}")
                };
                sw.update_property(&[gtk4::accessible::Property::Label(&sw_a11y)]);
                set_pointer(&sw);
                if ro || is_busy {
                    sw.set_sensitive(false);
                    if ro {
                        sw.set_tooltip_text(Some(ro_tip));
                    }
                }

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                text_col.set_hexpand(true);

                let t_lbl = gtk4::Label::new(Some(&title_str));
                t_lbl.add_css_class("nd-row-title");
                t_lbl.add_css_class("nd-user-content");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 40);
                text_col.append(&t_lbl);

                let pat_str = match rule.title_regex.as_deref().map(str::trim) {
                    Some(t) if !t.is_empty() => format!("{}  |  {t}", rule.app_id_regex),
                    _ => rule.app_id_regex.clone(),
                };
                let p_lbl = gtk4::Label::new(Some(&pat_str));
                p_lbl.add_css_class("nd-caption");
                p_lbl.add_css_class("nd-tabular");
                p_lbl.add_css_class("nd-user-content");
                p_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&p_lbl, 56);
                text_col.append(&p_lbl);

                // Feature badges row (wrapping FlowBox so multi-badge rules never clip)
                let badges_row = gtk4::FlowBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .homogeneous(false)
                    .max_children_per_line(8)
                    .column_spacing(6)
                    .row_spacing(4)
                    .build();
                let add_badge = |txt: &str, extra_cls: Option<&str>, user_content: bool| {
                    let b = gtk4::Label::new(Some(txt));
                    b.add_css_class("nd-badge");
                    if let Some(c) = extra_cls {
                        b.add_css_class(c);
                    }
                    if user_content {
                        b.add_css_class("nd-user-content");
                    }
                    badges_row.insert(&b, -1);
                };
                if rule.open_floating {
                    add_badge(tr(loc, "悬浮", "Floating"), Some("nd-badge-accent"), false);
                }
                if rule.open_maximized {
                    add_badge(tr(loc, "最大化", "Maximized"), Some("nd-badge-accent"), false);
                }
                if rule.open_fullscreen {
                    add_badge(tr(loc, "全屏", "Fullscreen"), Some("nd-badge-accent"), false);
                }
                if rule.block_out_from_screencast {
                    add_badge(
                        tr(loc, "防录屏隐私", "Screencast Block"),
                        Some("nd-badge-ok"),
                        false,
                    );
                }
                if let Some(op) = rule.opacity {
                    add_badge(&format_opacity_badge(op, loc), None, false);
                }
                if let Some(wp) = rule.default_column_width_proportion {
                    add_badge(&format_width_badge(wp, loc), None, false);
                }
                if let Some(ref ws) = rule.open_on_workspace
                    && !ws.trim().is_empty()
                {
                    add_badge(&format_workspace_badge(ws.trim(), loc), None, true);
                }
                if badges_row.first_child().is_some() {
                    set_flow_children_unfocusable(&badges_row);
                    text_col.append(&badges_row);
                }

                row.append(&sw);
                row.append(&text_col);

                let edit_btn = make_pill_button(tr(loc, "编辑", "Edit"), false);
                edit_btn.set_valign(gtk4::Align::Center);
                let edit_a11y = if loc.is_zh() {
                    format!("编辑窗口规则 {title_str}")
                } else {
                    format!("Edit window rule {title_str}")
                };
                edit_btn.update_property(&[gtk4::accessible::Property::Label(&edit_a11y)]);
                if ro || is_busy {
                    edit_btn.set_sensitive(false);
                    if ro {
                        edit_btn.set_tooltip_text(Some(ro_tip));
                    }
                }

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nd-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                let del_a11y = if loc.is_zh() {
                    format!("删除窗口规则 {title_str}")
                } else {
                    format!("Delete window rule {title_str}")
                };
                del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
                set_pointer(&del_btn);
                if ro || is_busy {
                    del_btn.set_sensitive(false);
                    if ro {
                        del_btn.set_tooltip_text(Some(ro_tip));
                    }
                }

                // Edit handler
                {
                    let rule_c = rule.clone();
                    let eid = Rc::clone(&edit_id_ref);
                    let ne = ne_edit.clone();
                    let ae = ae_edit.clone();
                    let te = te_edit.clone();
                    let wse = wse_edit.clone();
                    let fl = fl_edit.clone();
                    let mx = mx_edit.clone();
                    let fs_w = fs_edit.clone();
                    let pr = pr_edit.clone();
                    let op_s = op_sw_edit.clone();
                    let op_sc = op_sc_edit.clone();
                    let op_r = op_ro_edit.clone();
                    let wd_s = wd_sw_edit.clone();
                    let wd_sc = wd_sc_edit.clone();
                    let wd_r = wd_ro_edit.clone();
                    let b_save = save_btn_weak.clone();
                    let b_cancel = b_cancel_edit.clone();
                    let st_lbl = status_weak.clone();
                    let disc_w = builder_disc_edit.downgrade();
                    let ro_e = ro;

                    edit_btn.connect_clicked(move |_| {
                        if ro_e {
                            return;
                        }
                        if let Some(d) = disc_w.upgrade() {
                            set_disclosure_expanded(&d, true);
                        }
                        *eid.borrow_mut() = Some(rule_c.id.clone());
                        if let Some(w) = ne.upgrade() {
                            w.set_text(&rule_c.name);
                        }
                        if let Some(w) = ae.upgrade() {
                            w.set_text(&rule_c.app_id_regex);
                            let _ = w.grab_focus();
                        }
                        if let Some(w) = te.upgrade() {
                            w.set_text(rule_c.title_regex.as_deref().unwrap_or(""));
                        }
                        if let Some(w) = wse.upgrade() {
                            w.set_text(rule_c.open_on_workspace.as_deref().unwrap_or(""));
                        }
                        if let Some(w) = fl.upgrade() {
                            w.set_active(rule_c.open_floating);
                        }
                        if let Some(w) = mx.upgrade() {
                            w.set_active(rule_c.open_maximized);
                        }
                        if let Some(w) = fs_w.upgrade() {
                            w.set_active(rule_c.open_fullscreen);
                        }
                        if let Some(w) = pr.upgrade() {
                            w.set_active(rule_c.block_out_from_screencast);
                        }

                        if let Some(op) = rule_c.opacity {
                            if let Some(w) = op_s.upgrade() {
                                w.set_active(true);
                            }
                            if let Some(w) = op_sc.upgrade() {
                                w.set_sensitive(true);
                                w.set_value(f64::from(op));
                            }
                            if let Some(w) = op_r.upgrade() {
                                w.set_text(&format!("{op:.2}"));
                            }
                        } else {
                            if let Some(w) = op_s.upgrade() {
                                w.set_active(false);
                            }
                            if let Some(w) = op_sc.upgrade() {
                                w.set_sensitive(false);
                            }
                        }
                        if let Some(wp) = rule_c.default_column_width_proportion {
                            if let Some(w) = wd_s.upgrade() {
                                w.set_active(true);
                            }
                            if let Some(w) = wd_sc.upgrade() {
                                w.set_sensitive(true);
                                w.set_value(f64::from(wp));
                            }
                            if let Some(w) = wd_r.upgrade() {
                                w.set_text(&format!("{wp:.2}"));
                            }
                        } else {
                            if let Some(w) = wd_s.upgrade() {
                                w.set_active(false);
                            }
                            if let Some(w) = wd_sc.upgrade() {
                                w.set_sensitive(false);
                            }
                        }

                        if let Some(w) = b_save.upgrade() {
                            w.set_label(tr(loc, "校验并保存修改", "Validate & Save Changes"));
                            w.set_sensitive(true);
                        }
                        if let Some(w) = b_cancel.upgrade() {
                            w.set_visible(true);
                        }
                        if let Some(w) = st_lbl.upgrade() {
                            w.remove_css_class("error");
                            w.set_text(tr(
                                loc,
                                "正在编辑已选窗口规则，完成后点击校验并保存修改。",
                                "Editing selected window rule; click Validate & Save Changes when ready.",
                            ));
                        }
                    });
                }

                // Toggle enabled handler (never destroy Switch inside its own `state-set` handler)
                {
                    let rule_id = rule.id.clone();
                    let st_tg = Rc::clone(&state_ref);
                    let rt_tg = rt_base.clone();
                    let coord_tg = coord_base.clone();
                    let status_tg = status_weak.clone();
                    let busy_tg = Rc::clone(&busy_base);
                    let val_tg = val_edit.clone();
                    let slot_tg = slot_weak.clone();
                    let dir_tg = dir_base.clone();

                    sw.connect_state_set(move |sw_ref, enabled| {
                        if rt_tg.read_only_mode || busy_tg.get() {
                            return glib::Propagation::Stop;
                        }
                        let mut next_rules = st_tg.borrow().clone();
                        if let Some(target) = next_rules.iter_mut().find(|r| r.id == rule_id) {
                            target.enabled = enabled;
                        }
                        busy_tg.set(true);
                        sw_ref.set_sensitive(false);
                        if let Some(v) = val_tg.upgrade() {
                            v();
                        }

                        let next_bg = next_rules.clone();
                        let dir_bg = dir_tg.clone();
                        let niri_client = rt_tg.niri.clone();
                        let st_done = Rc::clone(&st_tg);
                        let busy_done = Rc::clone(&busy_tg);
                        let val_done = val_tg.clone();
                        let status_done = status_tg.clone();
                        let coord_done = coord_tg.clone();
                        let slot_done = slot_tg.clone();

                        coord_tg.spawn_scoped(
                            &rt_tg,
                            async move {
                                save_custom_window_rules_validated(&dir_bg, &next_bg)
                                    .await
                                    .map_err(|e| e.to_string())?;
                                let reload_err = if let Some(client) = niri_client {
                                    client
                                        .action(NiriAction::LoadConfigFile { path: None })
                                        .await
                                        .err()
                                        .map(|e| e.to_string())
                                } else {
                                    None
                                };
                                Ok::<(Vec<CustomWindowRule>, Option<String>), String>((
                                    next_bg, reload_err,
                                ))
                            },
                            move |res| {
                                busy_done.set(false);
                                if let Some(v) = val_done.upgrade() {
                                    v();
                                }
                                match res {
                                    Ok((saved, reload_err)) => {
                                        *st_done.borrow_mut() = saved;
                                        if let Some(re) = reload_err {
                                            let base = tr(
                                                loc,
                                                "窗口规则已保存，但 Niri 热重载失败",
                                                "Window rule saved, but Niri reload failed",
                                            );
                                            let msg = format!("{base} ({re})");
                                            if let Some(sl) = status_done.upgrade() {
                                                sl.add_css_class("error");
                                                sl.set_text(&msg);
                                            }
                                            coord_done.toast(&msg);
                                        } else {
                                            let msg = if enabled {
                                                tr(
                                                    loc,
                                                    "已启用应用窗口规则并刷新 Niri 配置。",
                                                    "Enabled window rule and reloaded Niri config.",
                                                )
                                            } else {
                                                tr(
                                                    loc,
                                                    "已停用应用窗口规则并刷新 Niri 配置。",
                                                    "Disabled window rule and reloaded Niri config.",
                                                )
                                            };
                                            if let Some(sl) = status_done.upgrade() {
                                                sl.remove_css_class("error");
                                                sl.set_text(msg);
                                            }
                                            coord_done.toast(msg);
                                        }
                                    }
                                    Err(err) => {
                                        let base = tr(
                                            loc,
                                            "更新窗口规则失败，已保留原有 custom-window-rules.kdl。",
                                            "Failed updating window rule; custom-window-rules.kdl unchanged.",
                                        );
                                        let msg = format!("{base} ({err})");
                                        if let Some(sl) = status_done.upgrade() {
                                            sl.add_css_class("error");
                                            sl.set_text(&msg);
                                        }
                                        coord_done.toast(&msg);
                                    }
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
                }

                // Delete handler (confirm before removing)
                {
                    let rule_id = rule.id.clone();
                    let rule_title_del = title_str.clone();
                    let eid_del = Rc::clone(&edit_id_ref);
                    let rst_del = Rc::clone(&rst_edit);
                    let st_del = Rc::clone(&state_ref);
                    let rt_del = rt_base.clone();
                    let coord_del = coord_base.clone();
                    let status_del = status_weak.clone();
                    let busy_del = Rc::clone(&busy_base);
                    let val_del = val_edit.clone();
                    let slot_del = slot_weak.clone();
                    let dir_del = dir_base.clone();

                    del_btn.connect_clicked(move |btn| {
                        if rt_del.read_only_mode || busy_del.get() {
                            return;
                        }
                        let heading = tr(loc, "确认删除该窗口规则？", "Delete window rule?");
                        let body = if loc.is_zh() {
                            format!(
                                "即将从 custom-window-rules.kdl 删除“{rule_title_del}”并校验热重载 Niri 配置。"
                            )
                        } else {
                            format!(
                                "Remove \"{rule_title_del}\" from custom-window-rules.kdl and validate/reload Niri config?"
                            )
                        };
                        let accept = tr(loc, "删除规则", "Delete Rule");

                        let rule_id_ok = rule_id.clone();
                        let eid_ok = Rc::clone(&eid_del);
                        let rst_ok = Rc::clone(&rst_del);
                        let st_ok = Rc::clone(&st_del);
                        let rt_ok = rt_del.clone();
                        let coord_ok = coord_del.clone();
                        let status_ok = status_del.clone();
                        let busy_ok = Rc::clone(&busy_del);
                        let val_ok = val_del.clone();
                        let slot_ok = slot_del.clone();
                        let dir_ok = dir_del.clone();

                        confirm_destructive(Some(btn), heading, &body, accept, move || {
                            if rt_ok.read_only_mode || busy_ok.get() {
                                return;
                            }
                            let mut next_rules = st_ok.borrow().clone();
                            next_rules.retain(|r| r.id != rule_id_ok);

                            busy_ok.set(true);
                            if let Some(v) = val_ok.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_ok.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                            if let Some(sl) = status_ok.upgrade() {
                                sl.remove_css_class("error");
                                sl.set_text(tr(
                                    loc,
                                    "正在校验并更新 custom-window-rules.kdl…",
                                    "Validating and updating custom-window-rules.kdl…",
                                ));
                            }

                            let next_bg = next_rules.clone();
                            let dir_bg = dir_ok.clone();
                            let niri_client = rt_ok.niri.clone();
                            let st_done = Rc::clone(&st_ok);
                            let busy_done = Rc::clone(&busy_ok);
                            let val_done = val_ok.clone();
                            let status_done = status_ok.clone();
                            let coord_done = coord_ok.clone();
                            let slot_done = slot_ok.clone();
                            let eid_done = eid_ok;
                            let rst_done = rst_ok;
                            let deleted_id = rule_id_ok;

                            coord_ok.spawn_scoped(
                                &rt_ok,
                                async move {
                                    save_custom_window_rules_validated(&dir_bg, &next_bg)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    let reload_err = if let Some(client) = niri_client {
                                        client
                                            .action(NiriAction::LoadConfigFile { path: None })
                                            .await
                                            .err()
                                            .map(|e| e.to_string())
                                    } else {
                                        None
                                    };
                                    Ok::<(Vec<CustomWindowRule>, Option<String>), String>((
                                        next_bg, reload_err,
                                    ))
                                },
                                move |res| {
                                    busy_done.set(false);
                                    if let Some(v) = val_done.upgrade() {
                                        v();
                                    }
                                    match res {
                                        Ok((saved, reload_err)) => {
                                            *st_done.borrow_mut() = saved;
                                            if eid_done.borrow().as_deref()
                                                == Some(deleted_id.as_str())
                                            {
                                                rst_done();
                                            }
                                            if let Some(re) = reload_err {
                                                let base = tr(
                                                    loc,
                                                    "已删除窗口规则，但 Niri 热重载失败",
                                                    "Deleted window rule, but Niri reload failed",
                                                );
                                                let msg = format!("{base} ({re})");
                                                if let Some(sl) = status_done.upgrade() {
                                                    sl.add_css_class("error");
                                                    sl.set_text(&msg);
                                                }
                                                coord_done.toast(&msg);
                                            } else {
                                                let msg = tr(
                                                    loc,
                                                    "已删除窗口规则并热重载 Niri 配置。",
                                                    "Deleted window rule and reloaded Niri config.",
                                                );
                                                if let Some(sl) = status_done.upgrade() {
                                                    sl.remove_css_class("error");
                                                    sl.set_text(msg);
                                                }
                                                coord_done.toast(msg);
                                            }
                                        }
                                        Err(err) => {
                                            let base = tr(
                                                loc,
                                                "删除窗口规则失败，已保留原有 custom-window-rules.kdl。",
                                                "Failed removing window rule; custom-window-rules.kdl unchanged.",
                                            );
                                            let msg = format!("{base} ({err})");
                                            if let Some(sl) = status_done.upgrade() {
                                                sl.add_css_class("error");
                                                sl.set_text(&msg);
                                            }
                                            coord_done.toast(&msg);
                                        }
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
                }

                row.append(&edit_btn);
                row.append(&del_btn);
                rules_list.append(&row);
            }
            list_w.append(&rules_list);
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    {
        let slot_destroy = Rc::clone(&rebuild_slot);
        card.connect_destroy(move |_| {
            *slot_destroy.borrow_mut() = None;
        });
    }
    rebuild_rules_fn();
}
