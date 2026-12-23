//! Async custom window rules initial loader, Add/Save rule validator & persister,
//! and companion Card 2 `"niri-live-windows"` live Niri window picker.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, NiriAction, NiriWindow, load_custom_window_rules,
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY,
    save_custom_window_rules_validated, validate_custom_window_rule, validate_window_rule_regex,
};

use super::composer_ui::RulesComposerUi;
use super::templates_helpers::{
    escape_exact_regex_anchor, format_live_windows_badge, format_picked_window_status,
    resolve_window_rule_name, round_rule_ratio,
};
use crate::domains::{
    DomainCoordinator, build_empty_state, build_list, build_section_card, clear_box_children,
    configure_ellipsize, make_pill_button, set_disclosure_expanded,
};
use crate::runtime::StudioRuntime;

pub(super) fn wire_rules_load_and_save(
    ui: &RulesComposerUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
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
    let width_scale = ui.width_scale.clone();
    let status_lbl = ui.status_lbl.clone();
    let btn_save_rule = ui.btn_save_rule.clone();
    let rules_state = ui.rules_state.clone();
    let rules_loading = ui.rules_loading.clone();
    let editing_rule_id = ui.editing_rule_id.clone();
    let save_busy = ui.save_busy.clone();
    let niri_dir = ui.niri_dir.clone();
    let rebuild_slot_weak = ui.rebuild_slot_weak.clone();
    let reset_form_fn = ui.reset_form_fn.clone();
    let validate_live = ui.validate_live.clone();

    // Load custom window rules asynchronously off the GTK main thread.
    {
        let dir_init = niri_dir.clone();
        let st_init = Rc::clone(&rules_state);
        let loading_init = Rc::clone(&rules_loading);
        let slot_init = rebuild_slot_weak.clone();
        let val_init = Rc::clone(&validate_live);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || load_custom_window_rules(&dir_init))
                    .await
                    .unwrap_or_default()
            },
            move |loaded| {
                loading_init.set(false);
                *st_init.borrow_mut() = loaded;
                val_init();
                if let Some(slot) = slot_init.upgrade()
                    && let Some(ref cb) = *slot.borrow()
                {
                    cb();
                }
            },
        );
    }

    for entry in [&name_entry, &app_id_entry, &title_entry, &workspace_entry] {
        let b = btn_save_rule.clone();
        entry.connect_activate(move |_| {
            if b.is_sensitive() {
                b.emit_clicked();
            }
        });
    }

    // Add / Save Rule handler
    {
        let rt_s = runtime.clone();
        let coord_s = coord.clone();
        let state_s = Rc::clone(&rules_state);
        let loading_s = Rc::clone(&rules_loading);
        let edit_id_s = Rc::clone(&editing_rule_id);
        let busy_s = Rc::clone(&save_busy);
        let ne = name_entry;
        let ae = app_id_entry;
        let te = title_entry;
        let wse = workspace_entry;
        let fl = floating_sw;
        let mx = maximized_sw;
        let fs_w = fullscreen_sw;
        let pr = privacy_sw;
        let op_sw = opacity_sw;
        let op_sc = opacity_scale;
        let wd_sw = width_sw;
        let wd_sc = width_scale;
        let st_lbl = status_lbl;
        let btn_s = btn_save_rule;
        let rst_s = Rc::clone(&reset_form_fn);
        let rows_s = rebuild_slot_weak;
        let val_s = validate_live;
        let dir_s = niri_dir;

        btn_s.clone().connect_clicked(move |_| {
            if rt_s.read_only_mode || loading_s.get() || busy_s.get() {
                return;
            }
            ae.remove_css_class("error");
            te.remove_css_class("error");

            let app_pat = ae.text().trim().to_string();
            if app_pat.is_empty() || validate_window_rule_regex(&app_pat).is_err() {
                ae.add_css_class("error");
                st_lbl.add_css_class("error");
                let msg = tr(
                    loc,
                    "请填写有效的应用标识正则表达式。",
                    "Please enter a valid application ID regex.",
                );
                st_lbl.set_text(msg);
                coord_s.toast(msg);
                return;
            }
            let title_pat_raw = te.text().trim().to_string();
            if !title_pat_raw.is_empty() && validate_window_rule_regex(&title_pat_raw).is_err() {
                te.add_css_class("error");
                st_lbl.add_css_class("error");
                let msg = tr(
                    loc,
                    "窗口标题正则表达式语法无效。",
                    "Window title regular expression is invalid.",
                );
                st_lbl.set_text(msg);
                coord_s.toast(msg);
                return;
            }

            let editing_existing_id = edit_id_s.borrow().clone();
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let id = editing_existing_id
                .clone()
                .unwrap_or_else(|| format!("winrule-{ts}"));
            let (existing_enabled, existing_name) = {
                let guard = state_s.borrow();
                editing_existing_id
                    .as_deref()
                    .and_then(|eid| guard.iter().find(|r| r.id == eid))
                    .map_or((true, None), |r| (r.enabled, Some(r.name.clone())))
            };

            let raw_name = ne.text();
            let next_idx = state_s.borrow().len() + 1;
            let rule_name = resolve_window_rule_name(
                &raw_name,
                existing_name.as_deref(),
                &app_pat,
                next_idx,
                loc,
            );

            let opacity = op_sw.is_active().then(|| {
                round_rule_ratio(
                    op_sc.value(),
                    MIN_WINDOW_RULE_OPACITY,
                    MAX_WINDOW_RULE_OPACITY,
                )
            });
            let width_prop = wd_sw.is_active().then(|| {
                round_rule_ratio(
                    wd_sc.value(),
                    MIN_WINDOW_RULE_COLUMN_PROPORTION,
                    MAX_WINDOW_RULE_COLUMN_PROPORTION,
                )
            });
            let ws_raw = wse.text().trim().to_string();

            let candidate = CustomWindowRule {
                id: id.clone(),
                name: rule_name,
                app_id_regex: app_pat,
                title_regex: (!title_pat_raw.is_empty()).then_some(title_pat_raw),
                open_floating: fl.is_active(),
                open_maximized: mx.is_active(),
                open_fullscreen: fs_w.is_active(),
                opacity,
                block_out_from_screencast: pr.is_active(),
                default_column_width_proportion: width_prop,
                open_on_workspace: (!ws_raw.is_empty()).then_some(ws_raw),
                enabled: existing_enabled,
            };

            let validated = match validate_custom_window_rule(&candidate) {
                Ok(v) => v,
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "窗口规则参数校验失败，请检查工作区名称或输入是否包含非法换行。",
                        "Window rule validation failed; check workspace name or remove control characters.",
                    );
                    st_lbl.set_text(msg);
                    coord_s.toast(msg);
                    return;
                }
            };

            let mut next_rules = state_s.borrow().clone();
            if let Some(existing) = next_rules.iter_mut().find(|r| r.id == validated.id) {
                *existing = validated;
            } else {
                next_rules.push(validated);
            }

            busy_s.set(true);
            val_s();
            if let Some(slot) = rows_s.upgrade()
                && let Some(ref cb) = *slot.borrow()
            {
                cb();
            }
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在执行 Niri 配置语法校验并写入 custom-window-rules.kdl…",
                "Validating Niri configuration and writing custom-window-rules.kdl…",
            ));

            let next_bg = next_rules;
            let dir_bg = dir_s.clone();
            let niri_client = rt_s.niri.clone();
            let state_done = Rc::clone(&state_s);
            let busy_done = Rc::clone(&busy_s);
            let val_done = Rc::clone(&val_s);
            let st_done = st_lbl.clone();
            let coord_done = coord_s.clone();
            let rst_done = Rc::clone(&rst_s);
            let rows_done = rows_s.clone();
            let was_edit = editing_existing_id.is_some();

            coord_s.spawn_scoped(
                &rt_s,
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
                    Ok::<(Vec<CustomWindowRule>, Option<String>), String>((next_bg, reload_err))
                },
                move |res| {
                    busy_done.set(false);
                    match res {
                        Ok((saved, reload_err)) => {
                            *state_done.borrow_mut() = saved;
                            rst_done();
                            val_done();
                            if let Some(re) = reload_err {
                                st_done.add_css_class("error");
                                let base = tr(
                                    loc,
                                    "窗口规则已保存至 custom-window-rules.kdl，但 Niri 热重载失败",
                                    "Window rule saved to custom-window-rules.kdl, but Niri reload failed",
                                );
                                let msg = format!("{base} ({re})");
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            } else {
                                st_done.remove_css_class("error");
                                let msg = if was_edit {
                                    tr(
                                        loc,
                                        "窗口规则修改已通过校验并保存至 custom-window-rules.kdl。",
                                        "Window rule updated, validated, and saved to custom-window-rules.kdl.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "新窗口规则已通过校验并保存至 custom-window-rules.kdl。",
                                        "Custom window rule validated and saved to custom-window-rules.kdl.",
                                    )
                                };
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            if let Some(slot) = rows_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        }
                        Err(err) => {
                            val_done();
                            st_done.add_css_class("error");
                            let base = tr(
                                loc,
                                "Niri 配置校验失败，已拦截写入并保留原有 custom-window-rules.kdl。",
                                "Niri config validation failed; custom-window-rules.kdl left unchanged.",
                            );
                            let msg = format!("{base} ({err})");
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                            if let Some(slot) = rows_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        }
                    }
                },
            );
        });
    }

}

pub(super) fn build_live_windows_card(
    ui: &RulesComposerUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = ui.ro_tip;
    // Companion Card 2 ("niri-live-windows"): Live Running Niri Window Picker
    // Lets users pick any currently open window to auto-fill exact `^app_id$` without opening a terminal,
    // and naturally fills the lower viewport of the Window Rules sub-tab.
    let (live_card, live_hdr, live_body) = build_section_card(
        tr(loc, "当前运行窗口一键取样", "Pick from Running Niri Windows"),
        Some(tr(
            loc,
            "无需打开终端查询应用标识，直接从当前打开的 Niri 窗口中点击「填入规则」即可自动生成精确正则。",
            "Inspect live Niri windows and click Fill Rule to populate exact app-id regex without opening a terminal.",
        )),
    );
    live_card.set_vexpand(true);
    live_body.set_vexpand(true);

    let live_count_badge = gtk4::Label::new(Some(&format_live_windows_badge(0, loc)));
    live_count_badge.add_css_class("nd-badge");
    live_count_badge.add_css_class("nd-tabular");
    let live_refresh_btn = make_pill_button(tr(loc, "刷新窗口列表", "Refresh Windows"), false);
    live_hdr.append(&live_count_badge);
    live_hdr.append(&live_refresh_btn);

    let live_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    live_list_box.set_hexpand(true);
    live_list_box.set_vexpand(true);
    let live_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(180)
        .hexpand(true)
        .vexpand(true)
        .child(&live_list_box)
        .build();
    live_body.append(&live_scroll);

    let render_live_windows: Rc<dyn Fn(Result<Vec<NiriWindow>, String>)> = {
        let list_w = live_list_box;
        let badge_w = live_count_badge;
        let ne = ui.name_entry.clone();
        let ae = ui.app_id_entry.clone();
        let te = ui.title_entry.clone();
        let wse = ui.workspace_entry.clone();
        let b_save = ui.btn_save_rule.clone();
        let b_cancel = ui.btn_cancel_edit.clone();
        let st_lbl = ui.status_lbl.clone();
        let disc_w = ui.builder_disc.clone();
        let edit_id = ui.editing_rule_id.clone();
        let busy_r = ui.save_busy.clone();
        let val_fn = ui.validate_live.clone();
        let reset_form_fn = ui.reset_form_fn.clone();
        let rst_fn = Rc::clone(&reset_form_fn);
        let coord_p = coord.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |res: Result<Vec<NiriWindow>, String>| {
            clear_box_children(&list_w);
            match res {
                Ok(mut windows) => {
                    windows.retain(|w| {
                        w.app_id
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                    });
                    windows.sort_by(|a, b| {
                        b.is_focused
                            .cmp(&a.is_focused)
                            .then_with(|| a.app_id.cmp(&b.app_id))
                            .then_with(|| a.id.cmp(&b.id))
                    });
                    badge_w.set_text(&format_live_windows_badge(windows.len(), loc));
                    if windows.is_empty() {
                        let empty = build_empty_state(
                            "preferences-system-windows-symbolic",
                            tr(loc, "当前没有检测到运行中的窗口", "No Running Windows Detected"),
                            tr(
                                loc,
                                "打开需要定制规则的应用后点击「刷新窗口列表」，即可一键提取精确的应用标识。",
                                "Open an application you want to customize and click Refresh Windows to pick its exact app-id.",
                            ),
                        );
                        empty.set_vexpand(true);
                        empty.set_valign(gtk4::Align::Center);
                        list_w.append(&empty);
                        return;
                    }

                    let win_list = build_list();
                    for win in windows {
                        let app_id = win.app_id.unwrap_or_default();
                        let title = win.title.unwrap_or_default();

                        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                        row.add_css_class("nd-row");
                        row.add_css_class("compact");
                        row.set_hexpand(true);

                        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                        col.set_hexpand(true);

                        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                        let id_lbl = gtk4::Label::new(Some(&app_id));
                        id_lbl.add_css_class("nd-row-title");
                        id_lbl.add_css_class("nd-user-content");
                        id_lbl.set_halign(gtk4::Align::Start);
                        configure_ellipsize(&id_lbl, 38);
                        title_row.append(&id_lbl);

                        if win.is_floating {
                            let fl_b = gtk4::Label::new(Some(tr(loc, "悬浮", "Floating")));
                            fl_b.add_css_class("nd-badge");
                            fl_b.add_css_class("nd-badge-accent");
                            title_row.append(&fl_b);
                        }
                        if win.is_focused {
                            let foc_b = gtk4::Label::new(Some(tr(loc, "当前焦点", "Focused")));
                            foc_b.add_css_class("nd-badge");
                            foc_b.add_css_class("nd-badge-ok");
                            title_row.append(&foc_b);
                        }
                        col.append(&title_row);

                        if !title.trim().is_empty() {
                            let t_lbl = gtk4::Label::new(Some(title.trim()));
                            t_lbl.add_css_class("nd-caption");
                            t_lbl.add_css_class("nd-user-content");
                            t_lbl.set_halign(gtk4::Align::Start);
                            t_lbl.set_tooltip_text(Some(title.trim()));
                            configure_ellipsize(&t_lbl, 56);
                            col.append(&t_lbl);
                        }

                        let pick_btn = make_pill_button(tr(loc, "填入规则", "Fill Rule"), false);
                        pick_btn.set_valign(gtk4::Align::Center);
                        if ro {
                            pick_btn.set_sensitive(false);
                            pick_btn.set_tooltip_text(Some(ro_tip));
                        } else {
                            let app_id_c = app_id.clone();
                            let ne_c = ne.clone();
                            let ae_c = ae.clone();
                            let te_c = te.clone();
                            let wse_c = wse.clone();
                            let bs_c = b_save.clone();
                            let bc_c = b_cancel.clone();
                            let st_c = st_lbl.clone();
                            let disc_c = disc_w.clone();
                            let eid_c = Rc::clone(&edit_id);
                            let busy_c = Rc::clone(&busy_r);
                            let val_c = Rc::clone(&val_fn);
                            let rst_c = Rc::clone(&rst_fn);
                            let coord_c = coord_p.clone();
                            pick_btn.connect_clicked(move |_| {
                                if busy_c.get() {
                                    return;
                                }
                                rst_c();
                                set_disclosure_expanded(&disc_c, true);
                                *eid_c.borrow_mut() = None;
                                ne_c.set_text(&app_id_c);
                                ae_c.set_text(&escape_exact_regex_anchor(&app_id_c));
                                te_c.set_text("");
                                wse_c.set_text("");
                                bs_c.set_label(tr(loc, "校验并添加规则", "Validate & Add Rule"));
                                bc_c.set_visible(false);
                                val_c();
                                let msg = format_picked_window_status(&app_id_c, loc);
                                st_c.remove_css_class("error");
                                st_c.set_text(&msg);
                                coord_c.toast(&msg);
                                let _ = ae_c.grab_focus();
                            });
                        }

                        row.append(&col);
                        row.append(&pick_btn);
                        win_list.append(&row);
                    }
                    list_w.append(&win_list);
                }
                Err(_) => {
                    badge_w.set_text(&format_live_windows_badge(0, loc));
                    let empty = build_empty_state(
                        "preferences-system-windows-symbolic",
                        tr(loc, "当前未连接实时 Niri 会话", "Live Niri Session Unavailable"),
                        tr(
                            loc,
                            "预览模式或未检测到 Niri 会话总线，可直接在上方的输入框或模板中手动配置窗口规则。",
                            "Live Niri IPC is unavailable in preview mode; you can still author rules directly above.",
                        ),
                    );
                    empty.set_vexpand(true);
                    empty.set_valign(gtk4::Align::Center);
                    list_w.append(&empty);
                }
            }
        })
    };

    let fetch_live_windows: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_f = coord.clone();
        let render_f = Rc::clone(&render_live_windows);
        let btn_f = live_refresh_btn.clone();
        Rc::new(move || {
            let Some(client) = rt.niri.clone() else {
                render_f(Err("no niri client".into()));
                return;
            };
            btn_f.set_sensitive(false);
            let btn_done = btn_f.clone();
            let render_done = Rc::clone(&render_f);
            coord_f.spawn_scoped(
                &rt,
                async move { client.windows().await.map_err(|e| e.to_string()) },
                move |res| {
                    btn_done.set_sensitive(true);
                    render_done(res);
                },
            );
        })
    };
    {
        let f = Rc::clone(&fetch_live_windows);
        live_refresh_btn.connect_clicked(move |_| f());
    }
    fetch_live_windows();
    live_card
}
