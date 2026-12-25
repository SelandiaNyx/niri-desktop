//! Card `"default-apps"`: 4 core XDG desktop roles configured asynchronously via `xdg-mime`.
//!
//! - **Owns**: Building the 2-column core default apps card and wiring selection callbacks.
//! - **Does NOT own**: Extended MIME roles (`extended_card.rs`) or candidate matching rules
//!   (`candidates.rs`).
//! - **Safety**: Holds only `glib::WeakRef<gtk4::Label>` inside selection/async callbacks so card
//!   teardown never waits on or mutates a destroyed badge widget. Passes untouched raw `.desktop`
//!   IDs to `set_default_app` while sanitizing all displayed badge/tooltip/toast strings.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::set_default_app;

use super::candidates::{CORE_DEFAULT_APP_ROLES, filter_apps_for_core_role};
use super::sanitize::{format_default_app_err_feedback, format_default_app_ok_feedback};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_form_grid, build_list, build_list_row, build_section_card,
    set_badge_state, set_pointer,
};
use crate::i18n_helpers::default_app_role_copy;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"default-apps"` (4 core desktop roles via `xdg-mime`).
pub(in crate::domains::display_input) fn build_core_default_apps_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (apps_card, apps_actions, apps_body) = build_section_card(
        tr(loc, "核心默认应用程序", "Core Default Applications"),
        Some(tr(
            loc,
            "通过 xdg-mime 设置网页、文件管理、终端与文本编辑的默认关联程序。",
            "Assign default applications for web links, directories, terminal, and plain text via xdg-mime.",
        )),
    );

    let apps_status_badge = gtk4::Label::new(Some("xdg-mime"));
    apps_status_badge.add_css_class("nd-badge");
    apps_actions.append(&apps_status_badge);

    let apps_grid = build_form_grid();
    let left_list = build_list();
    let right_list = build_list();

    for (r_idx, role) in CORE_DEFAULT_APP_ROLES.into_iter().enumerate() {
        let (role_title, icon_name) = default_app_role_copy(role, loc);
        let current_id = initial.default_apps.get(&role).and_then(Clone::clone);
        let candidates =
            filter_apps_for_core_role(&initial.desktop_apps, role, current_id.as_deref(), loc);

        let row = build_list_row(Some(icon_name), role_title, None, false);
        let target_list = if r_idx % 2 == 0 {
            &left_list
        } else {
            &right_list
        };

        if candidates.is_empty() {
            let empty_dd =
                gtk4::DropDown::from_strings(&[tr(loc, "未找到候选应用", "No candidates found")]);
            empty_dd.set_sensitive(false);
            empty_dd.set_tooltip_text(Some(tr(
                loc,
                "系统中未检测到匹配此角色的桌面应用",
                "No desktop application candidates detected for this role",
            )));
            row.trailing.append(&empty_dd);
            target_list.append(&row.root);
            continue;
        }

        let display_names: Vec<String> = candidates.iter().map(|(_, disp)| disp.clone()).collect();
        let display_refs: Vec<&str> = display_names.iter().map(String::as_str).collect();
        let model = gtk4::StringList::new(&display_refs);
        let expr = gtk4::PropertyExpression::new(
            gtk4::StringObject::static_type(),
            gtk4::Expression::NONE,
            "string",
        );
        let dd = gtk4::DropDown::new(Some(model), Some(expr));
        dd.set_enable_search(true);
        dd.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
        dd.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            row.title.upcast_ref(),
        ])]);
        set_pointer(&dd);
        if runtime.read_only_mode {
            dd.set_sensitive(false);
            dd.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
        if let Some(ref cur) = current_id
            && let Some(pos) = candidates.iter().position(|(id, _)| id == cur)
        {
            dd.set_selected(pos as u32);
        }

        // Preserve raw `.desktop` IDs for `xdg-mime`; downgrade badge handle to avoid retention.
        let ids_owned: Vec<String> = candidates.into_iter().map(|(id, _)| id).collect();
        let rt_c = runtime.clone();
        let badge_w = apps_status_badge.downgrade();
        let coord_c = coord.clone();
        let req_gen = Rc::new(Cell::new(0_u64));
        let gen_destroy = Rc::clone(&req_gen);
        dd.connect_destroy(move |_| {
            gen_destroy.set(gen_destroy.get().wrapping_add(1));
        });
        dd.connect_selected_notify(move |dropdown| {
            if rt_c.read_only_mode {
                return;
            }
            let pos = dropdown.selected() as usize;
            let Some(desktop_id) = ids_owned.get(pos).cloned() else {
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
                    set_default_app(role, &desktop_id)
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
                                format_default_app_ok_feedback(&id, loc, false);
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(&badge_done, BadgeKind::Ok, &safe_id);
                                badge_done.set_tooltip_text(Some(&safe_id));
                            }
                            coord_done.toast(&toast_msg);
                        }
                        Err(err) => {
                            let (safe_err, toast_msg) =
                                format_default_app_err_feedback(&err, loc, false);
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

        row.trailing.append(&dd);
        target_list.append(&row.root);
    }

    apps_grid.attach(&left_list, 0, 0, 1, 1);
    apps_grid.attach(&right_list, 1, 0, 1, 1);
    apps_body.append(&apps_grid);
    apps_card
}
