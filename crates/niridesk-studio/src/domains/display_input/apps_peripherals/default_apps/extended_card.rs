//! Card `"default-apps-media"`: 5 extended Media, PDF & Archive MIME associations via `xdg-mime`.
//!
//! - **Owns**: Building the extended default apps card, async MIME probing (with candidate
//!   scanning offloaded via `tokio::task::spawn_blocking`), and dropdown model synchronization.
//! - **Does NOT own**: Core 4 roles (`core_card.rs`) or category matching helpers (`candidates.rs`).
//! - **Safety**: Breaks the `refresh_btn -> connect_clicked -> trigger_probe -> refresh_btn` and
//!   row-widget retention cycles by storing ONLY `glib::WeakRef` handles (`DropDown`, `StringList`,
//!   `Label`, `Button`) inside `ExtendedRoleRow` and async callbacks. Passes raw `.desktop` IDs to
//!   `set_extended_default_app` while sanitizing all displayed badge/tooltip/toast strings.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DefaultAppRole, ExtendedMimeRole, collect_extended_role_candidate_ids,
    query_extended_default_apps, set_extended_default_app,
};

use super::candidates::{
    assemble_extended_candidate_labels, build_initial_extended_candidates, extended_mime_role_copy,
};
use super::sanitize::{format_default_app_err_feedback, format_default_app_ok_feedback};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_form_grid, build_list, build_list_row, build_section_card,
    set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

struct ExtendedRoleRow {
    role: ExtendedMimeRole,
    dd: glib::WeakRef<gtk4::DropDown>,
    model: glib::WeakRef<gtk4::StringList>,
    ids: Rc<RefCell<Vec<String>>>,
}

/// Build Card `"default-apps-media"` (Extended Media, PDF & Archive MIME associations).
pub(in crate::domains::display_input) fn build_extended_default_apps_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "媒体与文档默认应用", "Media & Document Default Apps"),
        Some(tr(
            loc,
            "管理图片查看、视频播放、音频播放、PDF 阅读与压缩归档的默认关联程序。",
            "Assign default handlers for images, videos, audio tracks, PDF documents, and archive files via xdg-mime.",
        )),
    );

    let status_badge = gtk4::Label::new(Some(tr(loc, "正在检测…", "Probing…")));
    status_badge.add_css_class("nd-badge");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新关联", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&status_badge);
    actions.append(&refresh_btn);

    let grid = build_form_grid();
    let left_list = build_list();
    left_list.set_valign(gtk4::Align::Start);
    let right_list = build_list();
    right_list.set_valign(gtk4::Align::Start);

    let syncing = Rc::new(Cell::new(false));
    let mut role_widgets: Vec<ExtendedRoleRow> = Vec::with_capacity(ExtendedMimeRole::ALL.len());
    let desktop_apps = Rc::new(initial.desktop_apps.clone());

    for (r_idx, role) in ExtendedMimeRole::ALL.into_iter().enumerate() {
        let (title_txt, mime_cap_txt, icon_name) = extended_mime_role_copy(role, loc);
        let seeded_id = match role {
            ExtendedMimeRole::ImageViewer => initial
                .default_apps
                .get(&DefaultAppRole::ImageViewer)
                .and_then(Clone::clone),
            ExtendedMimeRole::VideoPlayer => initial
                .default_apps
                .get(&DefaultAppRole::VideoPlayer)
                .and_then(Clone::clone),
            _ => None,
        };

        let row = build_list_row(Some(icon_name), title_txt, Some(mime_cap_txt), false);
        let initial_candidates = build_initial_extended_candidates(
            &desktop_apps,
            role,
            seeded_id.as_deref(),
            loc,
        );
        let model = gtk4::StringList::new(&[]);
        let ids_cell: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        populate_extended_dropdown_model(&model, &ids_cell, &initial_candidates, loc);

        let expr = gtk4::PropertyExpression::new(
            gtk4::StringObject::static_type(),
            gtk4::Expression::NONE,
            "string",
        );
        let dd = gtk4::DropDown::new(Some(model.clone()), Some(expr));
        dd.set_enable_search(true);
        dd.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
        dd.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            row.title.upcast_ref(),
        ])]);
        set_pointer(&dd);
        if runtime.read_only_mode || ids_cell.borrow().is_empty() {
            dd.set_sensitive(false);
        }
        if runtime.read_only_mode {
            dd.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }

        if let Some(ref cur) = seeded_id
            && let Some(pos) = ids_cell.borrow().iter().position(|id| id == cur)
        {
            dd.set_selected(pos as u32);
        }

        {
            let rt_c = runtime.clone();
            let badge_w = status_badge.downgrade();
            let coord_c = coord.clone();
            let ids_ref = Rc::clone(&ids_cell);
            let sync_c = Rc::clone(&syncing);
            let req_gen = Rc::new(Cell::new(0_u64));
            let gen_destroy = Rc::clone(&req_gen);
            dd.connect_destroy(move |_| {
                gen_destroy.set(gen_destroy.get().wrapping_add(1));
            });
            dd.connect_selected_notify(move |dropdown| {
                if sync_c.get() || rt_c.read_only_mode {
                    return;
                }
                let pos = dropdown.selected() as usize;
                let Some(desktop_id) = ids_ref.borrow().get(pos).cloned() else {
                    return;
                };
                let my_gen = req_gen.get().wrapping_add(1);
                req_gen.set(my_gen);
                let gen_done = Rc::clone(&req_gen);
                let badge_done_w = badge_w.clone();
                let coord_done = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        set_extended_default_app(role, &desktop_id)
                            .await
                            .map(|()| desktop_id)
                            .map_err(|e| e.to_string())
                    },
                    move |res| {
                        if gen_done.get() != my_gen {
                            return;
                        }
                        match res {
                            Ok(id) => {
                                let (safe_id, toast_msg) =
                                    format_default_app_ok_feedback(&id, loc, true);
                                if let Some(badge_done) = badge_done_w.upgrade() {
                                    set_badge_state(&badge_done, BadgeKind::Ok, &safe_id);
                                    badge_done.set_tooltip_text(Some(&safe_id));
                                }
                                coord_done.toast(&toast_msg);
                            }
                            Err(err) => {
                                let (safe_err, toast_msg) =
                                    format_default_app_err_feedback(&err, loc, true);
                                if let Some(badge_done) = badge_done_w.upgrade() {
                                    set_badge_state(
                                        &badge_done,
                                        BadgeKind::Err,
                                        tr(loc, "更新失败", "Update Failed"),
                                    );
                                    badge_done.set_tooltip_text(Some(&safe_err));
                                }
                                coord_done.toast(&toast_msg);
                            }
                        }
                    },
                );
            });
        }

        row.trailing.append(&dd);
        if r_idx < 3 {
            left_list.append(&row.root);
        } else {
            right_list.append(&row.root);
        }

        // Store weak handles so `trigger_probe` never keeps destroyed widgets alive.
        role_widgets.push(ExtendedRoleRow {
            role,
            dd: dd.downgrade(),
            model: model.downgrade(),
            ids: ids_cell,
        });
    }

    grid.attach(&left_list, 0, 0, 1, 1);
    grid.attach(&right_list, 1, 0, 1, 1);
    body.append(&grid);

    let role_widgets_rc = Rc::new(role_widgets);
    let probing = Rc::new(Cell::new(false));
    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apps_c = Rc::clone(&desktop_apps);
        let widgets_c = Rc::clone(&role_widgets_rc);
        let sync_c = Rc::clone(&syncing);
        let badge_w = status_badge.downgrade();
        let r_btn_w = refresh_btn.downgrade();
        let probing_c = Rc::clone(&probing);

        Rc::new(move |show_toast: bool| {
            if probing_c.replace(true) {
                return;
            }
            if let Some(r_btn) = r_btn_w.upgrade() {
                r_btn.set_sensitive(false);
            }

            let app_tuples: Vec<(String, PathBuf, Vec<String>)> = apps_c
                .iter()
                .map(|a| {
                    (
                        a.desktop_id.clone(),
                        a.desktop_path.clone(),
                        a.categories.clone(),
                    )
                })
                .collect();

            let widgets_done = Rc::clone(&widgets_c);
            let apps_done = Rc::clone(&apps_c);
            let sync_done = Rc::clone(&sync_c);
            let badge_done_w = badge_w.clone();
            let r_done_w = r_btn_w.clone();
            let probing_done = Rc::clone(&probing_c);
            let coord_done = coord_c.clone();
            let ro_mode = rt.read_only_mode;

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let defaults = query_extended_default_apps().await;
                    let candidate_map = tokio::task::spawn_blocking(move || {
                        let mut m = HashMap::new();
                        for role in ExtendedMimeRole::ALL {
                            m.insert(role, collect_extended_role_candidate_ids(&app_tuples, role));
                        }
                        m
                    })
                    .await
                    .unwrap_or_default();
                    (defaults, candidate_map)
                },
                move |(defaults, candidate_map)| {
                    probing_done.set(false);
                    if let Some(r_done) = r_done_w.upgrade() {
                        r_done.set_sensitive(true);
                    }
                    sync_done.set(true);

                    let mut assigned = 0_usize;
                    for row in widgets_done.iter() {
                        let role = row.role;
                        let current_id = defaults.get(&role).and_then(Clone::clone);
                        if current_id.is_some() {
                            assigned += 1;
                        }
                        let (Some(model), Some(dd)) = (row.model.upgrade(), row.dd.upgrade())
                        else {
                            continue;
                        };
                        let matched_ids = candidate_map.get(&role).cloned().unwrap_or_default();
                        let pairs = assemble_extended_candidate_labels(
                            &apps_done,
                            &matched_ids,
                            current_id.as_deref(),
                            loc,
                        );
                        populate_extended_dropdown_model(&model, &row.ids, &pairs, loc);
                        let has_candidates = !row.ids.borrow().is_empty();
                        dd.set_sensitive(!ro_mode && has_candidates);
                        let cur_pos = current_id
                            .as_ref()
                            .and_then(|cur| row.ids.borrow().iter().position(|id| id == cur));
                        if let Some(pos) = cur_pos {
                            dd.set_selected(pos as u32);
                        } else if has_candidates {
                            dd.set_selected(0);
                        }
                    }
                    sync_done.set(false);

                    let badge_txt = match loc {
                        UiLocale::ZhCn => format!("xdg-mime · {assigned}/5 已关联"),
                        UiLocale::EnUs => format!("xdg-mime · {assigned}/5 Assigned"),
                    };
                    if let Some(badge_done) = badge_done_w.upgrade() {
                        set_badge_state(
                            &badge_done,
                            if assigned > 0 {
                                BadgeKind::Ok
                            } else {
                                BadgeKind::Neutral
                            },
                            &badge_txt,
                        );
                    }
                    if show_toast {
                        coord_done.toast(&badge_txt);
                    }
                },
            );
        })
    };

    {
        let probe = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| probe(true));
    }
    trigger_probe(false);

    card
}

fn populate_extended_dropdown_model(
    model: &gtk4::StringList,
    ids_cell: &Rc<RefCell<Vec<String>>>,
    pairs: &[(String, String)],
    loc: UiLocale,
) {
    while model.n_items() > 0 {
        model.remove(0);
    }
    {
        let mut ids = ids_cell.borrow_mut();
        ids.clear();
        for (id, _) in pairs {
            ids.push(id.clone());
        }
    }
    if pairs.is_empty() {
        model.append(tr(loc, "未找到候选应用", "No candidates found"));
    } else {
        for (_, disp) in pairs {
            model.append(disp);
        }
    }
}
