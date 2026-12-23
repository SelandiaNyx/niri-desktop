//! Card `"configs-user-env"`: symlink-safe atomic `0600` editor for
//! `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, UserEnvEntry, curated_user_env_presets, default_user_env_dropin_path,
    load_user_env_vars, save_user_env_vars, validate_env_value, validate_posix_env_key,
};

use super::super::{ConfigsAuditHooks, VoidSyncHook, set_flow_children_unfocusable};
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, configure_ellipsize,
    confirm_destructive, make_pill_button,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::configs_audit) fn format_user_env_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 项变量")
    } else {
        format!("{count} Vars")
    }
}

/// Build Card `"configs-user-env"` managing `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.
pub(in crate::domains::configs_audit) fn build_user_env_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "用户会话环境变量", "Session Environment Variables"),
        Some(tr(
            loc,
            "为桌面登录后的所有程序统一设置全局运行参数（如默认编辑器、游戏或软件的 Wayland 兼容开关）；日常保持默认即可，有调优需求时可点击下方预设一键填入。",
            "Set global login variables inherited by desktop apps (such as default editor or Wayland compatibility flags for games and apps). Leave empty for normal use, or click a preset below when needed.",
        )),
    );

    let dropin_path_lbl = gtk4::Label::new(Some(&default_user_env_dropin_path().display().to_string()));
    dropin_path_lbl.add_css_class("nd-caption");
    dropin_path_lbl.add_css_class("nd-user-content");
    dropin_path_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&dropin_path_lbl, 64);
    body.append(&dropin_path_lbl);

    let count_badge = gtk4::Label::new(Some(&format_user_env_count_badge(0, loc)));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    // Quick preset hints strip
    let preset_hdr = gtk4::Label::new(Some(tr(
        loc,
        "常用会话变量预设快捷填入：",
        "Quick-fill common session environment presets:",
    )));
    preset_hdr.add_css_class("nd-caption");
    preset_hdr.set_halign(gtk4::Align::Start);
    body.append(&preset_hdr);

    let preset_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    body.append(&preset_flow);

    // Editor input row
    let form_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let key_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入大写环境变量名",
            "Variable KEY (e.g. EDITOR)",
        ))
        .width_chars(18)
        .build();
    key_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量键名",
        "Environment variable key",
    ))]);
    let val_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入变量值（禁止换行与控制字符）",
            "Variable VALUE (e.g. nvim)",
        ))
        .hexpand(true)
        .build();
    val_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量值",
        "Environment variable value",
    ))]);
    let btn_save_var = make_pill_button(tr(loc, "添加或更新", "Add / Update"), true);
    if runtime.read_only_mode {
        key_entry.set_sensitive(false);
        val_entry.set_sensitive(false);
        btn_save_var.set_sensitive(false);
        key_entry.set_tooltip_text(Some(ro_tip));
        val_entry.set_tooltip_text(Some(ro_tip));
        btn_save_var.set_tooltip_text(Some(ro_tip));
    }
    form_row.append(&key_entry);
    form_row.append(&val_entry);
    form_row.append(&btn_save_var);
    body.append(&form_row);

    let mut preset_btns: Vec<gtk4::Button> = Vec::new();
    for preset in curated_user_env_presets() {
        let lbl = gtk4::Label::new(Some(preset.key));
        lbl.add_css_class("nd-user-content");
        let p_btn = gtk4::Button::builder().child(&lbl).build();
        p_btn.add_css_class("nd-pill-btn");
        // Keep `ZhCn` preset tooltip wording strictly within `niridesk-design`'s Latin allowlist
        // because `niridesk-sys`'s `desc_zh` names brands (Electron/SDL/Firefox/Mozilla) outside it.
        p_btn.set_tooltip_text(Some(if loc.is_zh() {
            match preset.key {
                "EDITOR" => "终端与工具默认文本编辑器",
                "PROTON_ENABLE_WAYLAND" => "启用 Proton 原生 Wayland 驱动",
                "ELECTRON_OZONE_PLATFORM_HINT" => "桌面跨平台应用优先使用原生 Wayland",
                "SDL_VIDEODRIVER" => "游戏多媒体框架优先使用 Wayland 视频后端",
                "MOZ_ENABLE_WAYLAND" => "主流浏览器原生启用 Wayland 渲染",
                "QT_QPA_PLATFORM" => "Qt 应用优先 Wayland 并保留兼容回退",
                _ => preset.desc_zh,
            }
        } else {
            preset.desc_en
        }));
        crate::domains::set_pointer(&p_btn);
        if runtime.read_only_mode {
            p_btn.set_sensitive(false);
        } else {
            let k_w = key_entry.clone();
            let v_w = val_entry.clone();
            let k_str = preset.key;
            let v_str = preset.suggested_value;
            p_btn.connect_clicked(move |_| {
                k_w.set_text(k_str);
                v_w.set_text(v_str);
            });
        }
        preset_flow.insert(&p_btn, -1);
        preset_btns.push(p_btn);
    }
    set_flow_children_unfocusable(&preset_flow);
    let preset_btns_rc = Rc::new(preset_btns);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改仅作用于 61-niridesk-user-env.conf，新启动应用与下次登录会话生效。",
        "Changes write solely to $XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf for new launches and logins.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(110)
        .max_content_height(250)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    let vars_state: Rc<RefCell<Vec<UserEnvEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));
    let busy_flag = Rc::new(Cell::new(false));
    let render_slot: VoidSyncHook = Rc::new(RefCell::new(None));
    // Weak reference breaks `render_slot -> render_fn -> lb -> row -> del_btn -> persist_r`.
    let weak_render_slot = Rc::downgrade(&render_slot);

    type ClearEntriesPair = (glib::WeakRef<gtk4::Entry>, glib::WeakRef<gtk4::Entry>);
    type PersistVarsFn = Rc<dyn Fn(Vec<UserEnvEntry>, &'static str, Option<ClearEntriesPair>)>;
    let persist_vars: PersistVarsFn = {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let vars_r = Rc::clone(&vars_state);
        let busy_r = Rc::clone(&busy_flag);
        let st_lbl = status_lbl.clone();
        let hooks_p = hooks.clone();
        let r_weak = weak_render_slot.clone();

        Rc::new(
            move |next_vars: Vec<UserEnvEntry>,
                  ok_toast: &'static str,
                  clear_on_success: Option<ClearEntriesPair>| {
                if rt.read_only_mode || busy_r.get() {
                    return;
                }
                busy_r.set(true);
                if let Some(slot_rc) = r_weak.upgrade()
                    && let Some(ref f) = *slot_rc.borrow()
                {
                    f();
                }
                st_lbl.remove_css_class("error");
                let vars_done = Rc::clone(&vars_r);
                let busy_done = Rc::clone(&busy_r);
                let st_done = st_lbl.clone();
                let coord_done = coord_p.clone();
                let hooks_done = hooks_p.clone();
                let r_done = r_weak.clone();
                let vars_to_save = next_vars;

                coord_p.spawn_scoped(
                    &rt,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            save_user_env_vars(&vars_to_save)?;
                            load_user_env_vars()
                        })
                        .await
                        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?
                    },
                    move |res| {
                        busy_done.set(false);
                        match res {
                            Ok(reloaded) => {
                                *vars_done.borrow_mut() = reloaded;
                                if let Some((k_weak, v_weak)) = clear_on_success {
                                    if let Some(k) = k_weak.upgrade() {
                                        k.set_text("");
                                    }
                                    if let Some(v) = v_weak.upgrade() {
                                        v.set_text("");
                                    }
                                }
                                if let Some(slot_rc) = r_done.upgrade()
                                    && let Some(ref f) = *slot_rc.borrow()
                                {
                                    f();
                                }
                                hooks_done.trigger_refresh_editor_catalog();
                                st_done.remove_css_class("error");
                                st_done.set_text(ok_toast);
                                coord_done.toast(ok_toast);
                            }
                            Err(err) => {
                                if let Some(slot_rc) = r_done.upgrade()
                                    && let Some(ref f) = *slot_rc.borrow()
                                {
                                    f();
                                }
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("保存环境变量失败：{err}"),
                                    UiLocale::EnUs => {
                                        format!("Failed saving environment drop-in: {err}")
                                    }
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            },
        )
    };

    let render_fn: Rc<dyn Fn()> = {
        let lb = list_box;
        let vars_r = Rc::clone(&vars_state);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&busy_flag);
        let ref_btn_w = refresh_btn.clone();
        let btn_save_w = btn_save_var.clone();
        let presets_w = preset_btns_rc;
        let badge_w = count_badge;
        let k_w = key_entry.clone();
        let v_w = val_entry.clone();
        let persist_r = Rc::clone(&persist_vars);
        let ro = runtime.read_only_mode;

        Rc::new(move || {
            let is_busy = busy_r.get();
            let busy_tip = tr(loc, "正在保存会话环境变量，请稍候", "Saving session environment variables");
            ref_btn_w.set_sensitive(!is_busy);
            k_w.set_sensitive(!ro && !is_busy);
            v_w.set_sensitive(!ro && !is_busy);
            btn_save_w.set_sensitive(!ro && !is_busy);
            for p_btn in presets_w.iter() {
                p_btn.set_sensitive(!ro && !is_busy);
            }

            clear_box_children(&lb);
            if !probed_r.get() {
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在读取 61-niridesk-user-env.conf…",
                    "Reading $XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf...",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                lb.append(&lbl);
                return;
            }
            let list = vars_r.borrow().clone();
            badge_w.set_text(&format_user_env_count_badge(list.len(), loc));

            if list.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前尚未配置自定义会话环境变量，点击上方预设或直接输入键值即可添加。",
                    "No custom session environment variables configured yet. Click a preset above or enter a KEY=VALUE pair.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            let env_list = build_list();
            for item in &list {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let key_badge = gtk4::Label::new(Some(&item.key));
                key_badge.add_css_class("nd-badge");
                key_badge.add_css_class("nd-badge-accent");
                key_badge.add_css_class("nd-user-content");
                row.append(&key_badge);

                let eq_lbl = gtk4::Label::new(Some("="));
                eq_lbl.add_css_class("nd-caption");
                row.append(&eq_lbl);

                let val_lbl = gtk4::Label::new(Some(&item.value));
                val_lbl.add_css_class("nd-caption");
                val_lbl.add_css_class("nd-tabular");
                val_lbl.add_css_class("nd-user-content");
                val_lbl.set_halign(gtk4::Align::Start);
                val_lbl.set_hexpand(true);
                val_lbl.set_tooltip_text(Some(&item.value));
                configure_ellipsize(&val_lbl, 48);
                row.append(&val_lbl);

                let edit_btn = make_pill_button(tr(loc, "编辑", "Edit"), false);
                let edit_a11y = if loc.is_zh() {
                    format!("编辑环境变量 {}", item.key)
                } else {
                    format!("Edit environment variable {}", item.key)
                };
                edit_btn.update_property(&[gtk4::accessible::Property::Label(&edit_a11y)]);

                let del_btn = make_pill_button(tr(loc, "删除", "Delete"), false);
                del_btn.add_css_class("nd-action-danger");
                let del_a11y = if loc.is_zh() {
                    format!("删除环境变量 {}", item.key)
                } else {
                    format!("Delete environment variable {}", item.key)
                };
                del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);

                if ro {
                    edit_btn.set_sensitive(false);
                    del_btn.set_sensitive(false);
                    edit_btn.set_tooltip_text(Some(ro_tip));
                    del_btn.set_tooltip_text(Some(ro_tip));
                } else if is_busy {
                    edit_btn.set_sensitive(false);
                    del_btn.set_sensitive(false);
                    edit_btn.set_tooltip_text(Some(busy_tip));
                    del_btn.set_tooltip_text(Some(busy_tip));
                } else {
                    {
                        let k_in = k_w.clone();
                        let v_in = v_w.clone();
                        let k_s = item.key.clone();
                        let v_s = item.value.clone();
                        edit_btn.connect_clicked(move |_| {
                            k_in.set_text(&k_s);
                            v_in.set_text(&v_s);
                        });
                    }
                    {
                        let key_del = item.key.clone();
                        let vars_del = Rc::clone(&vars_r);
                        let busy_del = Rc::clone(&busy_r);
                        let p_fn = Rc::clone(&persist_r);
                        del_btn.connect_clicked(move |btn| {
                            if ro || busy_del.get() {
                                return;
                            }
                            let key_owned = key_del.clone();
                            let vars_run = Rc::clone(&vars_del);
                            let busy_run = Rc::clone(&busy_del);
                            let p_run = Rc::clone(&p_fn);
                            let body = if loc.is_zh() {
                                format!(
                                    "确定从 61-niridesk-user-env.conf 删除会话环境变量“{key_owned}”吗？"
                                )
                            } else {
                                format!(
                                    "Delete session environment variable \"{key_owned}\" from 61-niridesk-user-env.conf?"
                                )
                            };
                            confirm_destructive(
                                Some(btn),
                                tr(loc, "删除会话环境变量", "Delete Environment Variable"),
                                &body,
                                tr(loc, "确认删除", "Delete"),
                                move || {
                                    if busy_run.get() {
                                        return;
                                    }
                                    let next: Vec<UserEnvEntry> = vars_run
                                        .borrow()
                                        .iter()
                                        .filter(|e| e.key != key_owned)
                                        .cloned()
                                        .collect();
                                    p_run(
                                        next,
                                        tr(
                                            loc,
                                            "已删除会话环境变量并更新 61-niridesk-user-env.conf。",
                                            "Removed environment variable and updated 61-niridesk-user-env.conf.",
                                        ),
                                        None,
                                    );
                                },
                            );
                        });
                    }
                }

                row.append(&edit_btn);
                row.append(&del_btn);
                env_list.append(&row);
            }
            lb.append(&env_list);
        })
    };

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    {
        let slot_clear = Rc::clone(&render_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    render_fn();

    // Wire Add / Update button (clear inputs ONLY after save succeeds!)
    {
        let rt_ro = runtime.read_only_mode;
        let k_w = key_entry.clone();
        let v_w = val_entry.clone();
        let vars_r = Rc::clone(&vars_state);
        let busy_a = Rc::clone(&busy_flag);
        let st_lbl = status_lbl.clone();
        let coord_a = coord.clone();
        let persist_r = persist_vars;
        let btn_sv = btn_save_var.clone();

        btn_save_var.connect_clicked(move |_| {
            if rt_ro || busy_a.get() {
                return;
            }
            let raw_k = k_w.text();
            let raw_v = v_w.text();
            let key = match validate_posix_env_key(&raw_k) {
                Ok(k) => k,
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "变量名无效：仅允许 1 至 64 位大写字母、数字或下划线，且不能以数字开头。",
                        "Invalid key: must match ^[A-Z_][A-Z0-9_]{0,63}$.",
                    );
                    st_lbl.set_text(msg);
                    coord_a.toast(msg);
                    return;
                }
            };
            let value = match validate_env_value(&raw_v) {
                Ok(v) => v,
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "变量值无效：不能为空且禁止包含换行符或控制字符。",
                        "Invalid value: must be non-empty without newlines or control chars.",
                    );
                    st_lbl.set_text(msg);
                    coord_a.toast(msg);
                    return;
                }
            };

            let mut next = vars_r.borrow().clone();
            if let Some(existing) = next.iter_mut().find(|e| e.key == key) {
                existing.value = value;
            } else {
                next.push(UserEnvEntry { key, value });
            }
            persist_r(
                next,
                tr(
                    loc,
                    "已保存会话环境变量至 61-niridesk-user-env.conf。",
                    "Saved session environment variable to 61-niridesk-user-env.conf.",
                ),
                Some((k_w.downgrade(), v_w.downgrade())),
            );
        });

        let v_focus = val_entry.clone();
        let btn_sv_k = btn_sv.clone();
        key_entry.connect_activate(move |_| {
            if v_focus.text().trim().is_empty() {
                let _ = v_focus.grab_focus();
            } else if btn_sv_k.is_sensitive() {
                btn_sv_k.emit_clicked();
            }
        });

        val_entry.connect_activate(move |_| {
            if btn_sv.is_sensitive() {
                btn_sv.emit_clicked();
            }
        });
    }

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let vars_r = Rc::clone(&vars_state);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = render_fn;
        let ref_w = refresh_btn.clone();
        let st_lbl = status_lbl;

        Rc::new(move |notify_toast: bool| {
            if busy_r.get() {
                return;
            }
            ref_w.set_sensitive(false);
            let vars_done = Rc::clone(&vars_r);
            let probed_done = Rc::clone(&probed_r);
            let busy_done = Rc::clone(&busy_r);
            let r_done = Rc::clone(&r_fn);
            let ref_done = ref_w.clone();
            let st_done = st_lbl.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(load_user_env_vars)
                        .await
                        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?
                },
                move |res| {
                    ref_done.set_sensitive(!busy_done.get());
                    probed_done.set(true);
                    match res {
                        Ok(loaded) => {
                            *vars_done.borrow_mut() = loaded;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新会话环境变量配置。",
                                    "Refreshed session environment variables.",
                                ));
                            }
                        }
                        Err(err) => {
                            r_done();
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取会话环境变量失败：{err}"),
                                UiLocale::EnUs => format!("Failed loading environment drop-in: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let tl = Rc::clone(&trigger_load);
        refresh_btn.connect_clicked(move |_| tl(true));
    }
    trigger_load(false);

    card
}

