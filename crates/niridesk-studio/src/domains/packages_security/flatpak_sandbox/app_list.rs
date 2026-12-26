//! Async permission loader, searchable Flatpak app list, and full report renderer.
//!
//! - **What this file owns**: `build_load_permissions`, `build_render_list`, and
//!   `build_render_all` (read-only/scanning/missing-Flatpak/empty/split-pane states).
//! - **Explicitly does NOT touch**: Does not construct the permission switch grid (`inspector.rs`)
//!   or outer card action buttons (`card_build.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FlatpakScope, probe_flatpak_permissions};

use crate::domains::{
    app_icon_widget, clear_box_children, configure_ellipsize, make_pill_button, safe_icon,
    set_pointer,
};

use super::helpers::{
    FlatpakSandboxState, MAX_FLATPAK_ERROR_CHARS, MAX_FLATPAK_LABEL_CHARS, filter_flatpak_apps,
    format_flatpak_count_badge, format_flatpak_scope_label, sanitize_flatpak_single_line,
};

pub(super) fn build_load_permissions(
    state: &FlatpakSandboxState,
    render_inspector: &Rc<dyn Fn()>,
    loc: UiLocale,
) -> Rc<dyn Fn(String)> {
    let rt_c = state.runtime.clone();
    let coord_c = state.coord.clone();
    let perms_ref = Rc::clone(&state.selected_perms);
    let sel_ref = Rc::clone(&state.selected_app);
    let insp_render = Rc::clone(render_inspector);
    Rc::new(move |app_id: String| {
        *perms_ref.borrow_mut() = None;
        insp_render();
        if rt_c.read_only_mode {
            return;
        }
        let id_bg = app_id.clone();
        let id_done = app_id;
        let perms_done = Rc::clone(&perms_ref);
        let sel_done = Rc::clone(&sel_ref);
        let coord_done = coord_c.clone();
        let insp_done = Rc::clone(&insp_render);
        coord_c.spawn_scoped(
            &rt_c,
            async move { probe_flatpak_permissions(&id_bg).await },
            move |res| {
                let still_selected = sel_done
                    .borrow()
                    .as_ref()
                    .is_some_and(|(id, _)| id == &id_done);
                if !still_selected {
                    return;
                }
                match res {
                    Ok(perms) => {
                        *perms_done.borrow_mut() = Some(perms);
                        insp_done();
                    }
                    Err(err) => {
                        let err_txt = sanitize_flatpak_single_line(
                            &err.to_string(),
                            MAX_FLATPAK_ERROR_CHARS,
                        );
                        let msg = match loc {
                            UiLocale::ZhCn => format!("读取 Flatpak 权限失败：{err_txt}"),
                            UiLocale::EnUs => {
                                format!("Failed reading Flatpak permissions: {err_txt}")
                            }
                        };
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    })
}

pub(super) fn build_render_list(
    state: &FlatpakSandboxState,
    load_permissions: &Rc<dyn Fn(String)>,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rep_ref = Rc::clone(&state.report_state);
    let sel_ref = Rc::clone(&state.selected_app);
    let query_ref = Rc::clone(&state.filter_query);
    let list_slot = Rc::clone(&state.list_host);
    let load_fn = Rc::clone(load_permissions);
    type SelBtnMap = Rc<RefCell<Vec<(String, FlatpakScope, glib::WeakRef<gtk4::Button>)>>>;
    let sel_btn_map: SelBtnMap = Rc::new(RefCell::new(Vec::new()));

    Rc::new(move || {
        let Some(list_box) = list_slot.borrow().as_ref().and_then(glib::WeakRef::upgrade) else {
            return;
        };
        clear_box_children(&list_box);
        sel_btn_map.borrow_mut().clear();

        let rep = rep_ref.borrow();
        let q = query_ref.borrow().clone();
        let filtered = filter_flatpak_apps(&rep.apps, &q);
        if filtered.is_empty() {
            let empty = gtk4::Label::new(Some(tr(
                loc,
                "未找到匹配的 Flatpak 应用。",
                "No matching Flatpak applications found.",
            )));
            empty.add_css_class("nd-caption");
            empty.set_halign(gtk4::Align::Start);
            list_box.append(&empty);
            return;
        }

        let cur_sel = sel_ref.borrow().clone();
        for app in filtered {
            let is_sel = cur_sel
                .as_ref()
                .is_some_and(|(id, sc)| id == &app.app_id && *sc == app.scope);

            let row_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let ic = app_icon_widget(
                Some(app.app_id.as_str()),
                "application-x-executable-symbolic",
                24,
            );
            row_inner.append(&ic);

            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
            col.add_css_class("nd-user-content");
            col.set_hexpand(true);
            let safe_name = sanitize_flatpak_single_line(&app.name, MAX_FLATPAK_LABEL_CHARS);
            let n_lbl = gtk4::Label::new(Some(&safe_name));
            n_lbl.add_css_class("nd-row-title");
            n_lbl.add_css_class("nd-user-content");
            n_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&n_lbl, 22);

            let safe_id = sanitize_flatpak_single_line(&app.app_id, MAX_FLATPAK_LABEL_CHARS);
            let id_lbl = gtk4::Label::new(Some(&safe_id));
            id_lbl.add_css_class("nd-caption");
            id_lbl.add_css_class("nd-user-content");
            id_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&id_lbl, 26);

            col.append(&n_lbl);
            col.append(&id_lbl);
            row_inner.append(&col);

            let sc_badge = gtk4::Label::new(Some(format_flatpak_scope_label(app.scope, loc)));
            sc_badge.add_css_class("nd-badge");
            sc_badge.set_valign(gtk4::Align::Center);
            row_inner.append(&sc_badge);

            let btn = gtk4::Button::builder().child(&row_inner).build();
            btn.add_css_class("nd-tile");
            if is_sel {
                btn.add_css_class("selected");
            }
            set_pointer(&btn);

            sel_btn_map
                .borrow_mut()
                .push((app.app_id.clone(), app.scope, btn.downgrade()));

            let target_id = app.app_id.clone();
            let target_scope = app.scope;
            let sel_c = Rc::clone(&sel_ref);
            let load_c = Rc::clone(&load_fn);
            let map_c = Rc::clone(&sel_btn_map);
            btn.connect_clicked(move |_| {
                *sel_c.borrow_mut() = Some((target_id.clone(), target_scope));
                for (id, sc, b_weak) in map_c.borrow().iter() {
                    if let Some(b) = b_weak.upgrade() {
                        if *id == target_id && *sc == target_scope {
                            b.add_css_class("selected");
                        } else {
                            b.remove_css_class("selected");
                        }
                    }
                }
                load_c(target_id.clone());
            });

            list_box.append(&btn);
        }
    })
}

pub(super) fn build_render_all(
    state: &FlatpakSandboxState,
    render_list: &Rc<dyn Fn()>,
    render_inspector: &Rc<dyn Fn()>,
    load_permissions: &Rc<dyn Fn(String)>,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt_c = state.runtime.clone();
    let coord_c = state.coord.clone();
    let rep_ref = Rc::clone(&state.report_state);
    let probed_ref = Rc::clone(&state.probed_once);
    let sel_ref = Rc::clone(&state.selected_app);
    let perms_ref = Rc::clone(&state.selected_perms);
    let query_ref = Rc::clone(&state.filter_query);
    let busy_ref = Rc::clone(&state.busy_flag);
    let badge_w = state.count_badge_weak.clone();
    let upd_w = state.update_all_weak.clone();
    let host = state.content_host_weak.clone();
    let insp_slot = Rc::clone(&state.inspector_host);
    let list_slot = Rc::clone(&state.list_host);
    let list_render = Rc::clone(render_list);
    let insp_render = Rc::clone(render_inspector);
    let load_fn = Rc::clone(load_permissions);

    Rc::new(move || {
        let (Some(badge_w), Some(upd_w), Some(host)) =
            (badge_w.upgrade(), upd_w.upgrade(), host.upgrade())
        else {
            return;
        };
        let rep = rep_ref.borrow().clone();
        let probed = probed_ref.get();
        if !probed && rt_c.read_only_mode {
            badge_w.set_text(tr(loc, "只读预览", "Read-only"));
            badge_w.remove_css_class("nd-badge-accent");
            upd_w.set_sensitive(false);
            upd_w.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            clear_box_children(&host);
            *insp_slot.borrow_mut() = None;
            *list_slot.borrow_mut() = None;
            let note = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            note.add_css_class("nd-inset");
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "只读预览模式：已跳过实时 Flatpak 扫描。",
                "Read-only preview: live Flatpak scan skipped.",
            )));
            lbl.add_css_class("nd-caption");
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_wrap(true);
            note.append(&lbl);
            host.append(&note);
            return;
        }
        if !probed {
            badge_w.set_text(tr(loc, "扫描中…", "Scanning…"));
            badge_w.remove_css_class("nd-badge-accent");
            upd_w.set_sensitive(false);
            clear_box_children(&host);
            *insp_slot.borrow_mut() = None;
            *list_slot.borrow_mut() = None;
            let note = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            note.add_css_class("nd-inset");
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "正在后台扫描已安装的 Flatpak 应用…",
                "Scanning installed Flatpak applications in the background...",
            )));
            lbl.add_css_class("nd-caption");
            lbl.set_halign(gtk4::Align::Start);
            note.append(&lbl);
            host.append(&note);
            return;
        }
        badge_w.set_text(&format_flatpak_count_badge(&rep, loc));
        if rep.flatpak_installed && !rep.apps.is_empty() {
            badge_w.add_css_class("nd-badge-accent");
        } else {
            badge_w.remove_css_class("nd-badge-accent");
        }

        if rt_c.read_only_mode {
            upd_w.set_sensitive(false);
            upd_w.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            upd_w.set_sensitive(
                rep.flatpak_installed && !rep.apps.is_empty() && !busy_ref.get(),
            );
        }

        clear_box_children(&host);
        *insp_slot.borrow_mut() = None;
        *list_slot.borrow_mut() = None;

        if !rep.flatpak_installed {
            let guide = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            guide.add_css_class("nd-inset");
            let ic = safe_icon(Some("package-x-generic-symbolic"), "emblem-system-symbolic");
            ic.set_pixel_size(24);
            ic.set_valign(gtk4::Align::Center);
            guide.append(&ic);

            let txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            txt_col.set_hexpand(true);
            let h_lbl = gtk4::Label::new(Some(tr(
                loc,
                "当前系统尚未安装 Flatpak 运行时",
                "Flatpak is not installed on this system",
            )));
            h_lbl.add_css_class("nd-row-title");
            h_lbl.set_halign(gtk4::Align::Start);

            let d_lbl = gtk4::Label::new(Some(tr(
                loc,
                "如需运行沙盒化桌面软件并在此管理权限，可前往仓库与滚更工作区搜索安装 flatpak 软件包，随后点击刷新。",
                "To run sandboxed desktop apps and toggle permissions here, install the flatpak package from Repos & Upgrade and click Refresh.",
            )));
            d_lbl.add_css_class("nd-caption");
            d_lbl.set_halign(gtk4::Align::Start);
            d_lbl.set_wrap(true);
            d_lbl.set_xalign(0.0);
            txt_col.append(&h_lbl);
            txt_col.append(&d_lbl);
            guide.append(&txt_col);

            let jump_btn = make_pill_button(tr(loc, "前往搜索安装", "Open Repo Search"), false);
            jump_btn.set_tooltip_text(Some(tr(
                loc,
                "跳转到软件仓库搜索安装 flatpak 软件包",
                "Switch to Repo Search to install flatpak package",
            )));
            let coord_j = coord_c.clone();
            jump_btn.connect_clicked(move |_| {
                coord_j.navigate_to(
                    niridesk_ipc::StudioTab::PackagesSecurity,
                    "pkg-repo-search",
                );
            });
            guide.append(&jump_btn);
            host.append(&guide);
            return;
        }

        if let Some(ref err) = rep.error {
            let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            err_box.add_css_class("nd-inset");
            let safe_err = sanitize_flatpak_single_line(err, MAX_FLATPAK_ERROR_CHARS);
            let err_lbl = if safe_err.is_empty() {
                gtk4::Label::new(Some(tr(
                    loc,
                    "读取 Flatpak 应用列表失败。",
                    "Failed to list Flatpak applications.",
                )))
            } else {
                let lbl = gtk4::Label::new(Some(&safe_err));
                lbl.add_css_class("nd-user-content");
                lbl
            };
            err_lbl.add_css_class("nd-caption");
            err_lbl.set_halign(gtk4::Align::Start);
            err_lbl.set_wrap(true);
            err_box.append(&err_lbl);
            host.append(&err_box);
            return;
        }

        if rep.apps.is_empty() {
            let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            empty_box.add_css_class("nd-inset");
            let empty_lbl = gtk4::Label::new(Some(tr(
                loc,
                "已检测到 Flatpak 运行时，当前尚未安装任何应用。",
                "Flatpak runtime detected, with no Flatpak applications installed yet.",
            )));
            empty_lbl.add_css_class("nd-caption");
            empty_lbl.set_halign(gtk4::Align::Start);
            empty_lbl.set_wrap(true);
            empty_box.append(&empty_lbl);
            host.append(&empty_box);
            return;
        }

        // Ensure valid selection after uninstalls or external removals on Refresh
        let sel_still_exists = sel_ref.borrow().as_ref().is_some_and(|(id, sc)| {
            rep.apps.iter().any(|a| &a.app_id == id && a.scope == *sc)
        });
        if !sel_still_exists {
            *sel_ref.borrow_mut() = None;
            *perms_ref.borrow_mut() = None;
        }
        if sel_ref.borrow().is_none()
            && let Some(first) = rep.apps.first()
        {
            *sel_ref.borrow_mut() = Some((first.app_id.clone(), first.scope));
            load_fn(first.app_id.clone());
        }

        let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        split.set_hexpand(true);

        let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        left_col.set_size_request(220, -1);

        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text(tr(
                loc,
                "筛选 Flatpak 应用名称或标识…",
                "Filter Flatpak apps by name or ID...",
            ))
            .text(query_ref.borrow().as_str())
            .build();
        left_col.append(&search_entry);

        let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        let list_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(300)
            .max_content_height(460)
            .child(&list_box)
            .build();
        left_col.append(&list_scroll);

        let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        right_col.set_hexpand(true);

        *list_slot.borrow_mut() = Some(list_box.downgrade());
        *insp_slot.borrow_mut() = Some(right_col.downgrade());

        {
            let q_ref = Rc::clone(&query_ref);
            let rl = Rc::clone(&list_render);
            search_entry.connect_search_changed(move |entry| {
                *q_ref.borrow_mut() = entry.text().to_string();
                rl();
            });
        }

        split.append(&left_col);
        split.append(&right_col);
        host.append(&split);

        list_render();
        insp_render();
    })
}
