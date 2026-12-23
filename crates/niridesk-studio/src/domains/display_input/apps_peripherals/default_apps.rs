//! Core 4 and extended 5 XDG default application role cards (`"default-apps"` and
//! `"default-apps-media"`) plus candidate filtering helpers.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DefaultAppRole, DesktopAppEntry, ExtendedMimeRole, categories_match_extended_role,
    collect_extended_role_candidate_ids, query_extended_default_apps, set_default_app,
    set_extended_default_app,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_form_grid, build_list, build_list_row, build_section_card,
    set_badge_state, set_pointer,
};
use crate::i18n_helpers::{default_app_role_copy, format_desktop_app_label};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) const CORE_DEFAULT_APP_ROLES: [DefaultAppRole; 4] = [
    DefaultAppRole::Browser,
    DefaultAppRole::FileManager,
    DefaultAppRole::Terminal,
    DefaultAppRole::Editor,
];

/// Pure single-language title, MIME hint caption, and symbolic icon for [`ExtendedMimeRole`].
pub(super) fn extended_mime_role_copy(
    role: ExtendedMimeRole,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match role {
        ExtendedMimeRole::ImageViewer => (
            tr(loc, "图片查看器", "Image Viewer"),
            tr(loc, "PNG / JPEG / WEBP 图片", "image/png · image/jpeg · image/webp"),
            "image-x-generic-symbolic",
        ),
        ExtendedMimeRole::VideoPlayer => (
            tr(loc, "视频播放器", "Video Player"),
            tr(loc, "MP4 / MKV / WEBM 视频", "video/mp4 · video/x-matroska · video/webm"),
            "video-x-generic-symbolic",
        ),
        ExtendedMimeRole::AudioPlayer => (
            tr(loc, "音频播放器", "Audio Player"),
            tr(loc, "FLAC 无损与常见音频", "audio/mpeg · audio/flac · audio/ogg"),
            "audio-x-generic-symbolic",
        ),
        ExtendedMimeRole::PdfViewer => (
            tr(loc, "PDF 阅读器", "PDF Viewer"),
            tr(loc, "PDF 电子文档", "application/pdf"),
            "x-office-document-symbolic",
        ),
        ExtendedMimeRole::ArchiveManager => (
            tr(loc, "压缩归档管理", "Archive Manager"),
            tr(loc, "ZIP 压缩归档包", "application/zip · .tar · .7z"),
            "package-x-generic-symbolic",
        ),
    }
}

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

        let ids_owned: Vec<String> = candidates.into_iter().map(|(id, _)| id).collect();
        let rt_c = runtime.clone();
        let badge_c = apps_status_badge.clone();
        let coord_c = coord.clone();
        dd.connect_selected_notify(move |dropdown| {
            if rt_c.read_only_mode {
                return;
            }
            let pos = dropdown.selected() as usize;
            let Some(desktop_id) = ids_owned.get(pos).cloned() else {
                return;
            };
            let badge_done = badge_c.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    set_default_app(role, &desktop_id)
                        .await
                        .map(|()| desktop_id)
                        .map_err(|e| e.to_string())
                },
                move |res| match res {
                    Ok(id) => {
                        set_badge_state(&badge_done, BadgeKind::Ok, &id);
                        badge_done.set_tooltip_text(Some(&id));
                        coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("已更新默认应用：{id}"),
                            UiLocale::EnUs => format!("Default app updated: {id}"),
                        });
                    }
                    Err(err) => {
                        set_badge_state(
                            &badge_done,
                            BadgeKind::Err,
                            tr(loc, "更新失败", "Update Failed"),
                        );
                        badge_done.set_tooltip_text(Some(&err));
                        coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("更新默认应用失败：{err}"),
                            UiLocale::EnUs => format!("Failed updating default app: {err}"),
                        });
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

    struct ExtendedRoleRow {
        role: ExtendedMimeRole,
        dd: gtk4::DropDown,
        model: gtk4::StringList,
        ids: Rc<RefCell<Vec<String>>>,
    }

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
            let badge_c = status_badge.clone();
            let coord_c = coord.clone();
            let ids_ref = Rc::clone(&ids_cell);
            let sync_c = Rc::clone(&syncing);
            dd.connect_selected_notify(move |dropdown| {
                if sync_c.get() || rt_c.read_only_mode {
                    return;
                }
                let pos = dropdown.selected() as usize;
                let Some(desktop_id) = ids_ref.borrow().get(pos).cloned() else {
                    return;
                };
                let badge_done = badge_c.clone();
                let coord_done = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        set_extended_default_app(role, &desktop_id)
                            .await
                            .map(|()| desktop_id)
                            .map_err(|e| e.to_string())
                    },
                    move |res| match res {
                        Ok(id) => {
                            set_badge_state(&badge_done, BadgeKind::Ok, &id);
                            badge_done.set_tooltip_text(Some(&id));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("已更新默认关联：{id}"),
                                UiLocale::EnUs => format!("Default association updated: {id}"),
                            });
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "更新失败", "Update Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("更新默认关联失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating default app: {err}"),
                            });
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

        role_widgets.push(ExtendedRoleRow {
            role,
            dd,
            model,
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
        let badge_c = status_badge;
        let r_btn = refresh_btn.clone();
        let probing_c = Rc::clone(&probing);

        Rc::new(move |show_toast: bool| {
            if probing_c.replace(true) {
                return;
            }
            r_btn.set_sensitive(false);

            let app_tuples: Vec<(String, PathBuf, Vec<String>)> = apps_c
                .iter()
                .map(|a| (a.desktop_id.clone(), a.desktop_path.clone(), a.categories.clone()))
                .collect();

            let widgets_done = Rc::clone(&widgets_c);
            let apps_done = Rc::clone(&apps_c);
            let sync_done = Rc::clone(&sync_c);
            let badge_done = badge_c.clone();
            let r_done = r_btn.clone();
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
                    r_done.set_sensitive(true);
                    sync_done.set(true);

                    let mut assigned = 0_usize;
                    for row in widgets_done.iter() {
                        let role = row.role;
                        let current_id = defaults.get(&role).and_then(Clone::clone);
                        if current_id.is_some() {
                            assigned += 1;
                        }
                        let matched_ids = candidate_map.get(&role).cloned().unwrap_or_default();
                        let pairs = assemble_extended_candidate_labels(
                            &apps_done,
                            &matched_ids,
                            current_id.as_deref(),
                            loc,
                        );
                        populate_extended_dropdown_model(&row.model, &row.ids, &pairs, loc);
                        let has_candidates = !row.ids.borrow().is_empty();
                        row.dd.set_sensitive(!ro_mode && has_candidates);
                        if let Some(ref cur) = current_id
                            && let Some(pos) = row.ids.borrow().iter().position(|id| id == cur)
                        {
                            row.dd.set_selected(pos as u32);
                        } else if has_candidates {
                            row.dd.set_selected(0);
                        }
                    }
                    sync_done.set(false);

                    let badge_txt = match loc {
                        UiLocale::ZhCn => format!("xdg-mime · {assigned}/5 已关联"),
                        UiLocale::EnUs => format!("xdg-mime · {assigned}/5 Assigned"),
                    };
                    set_badge_state(
                        &badge_done,
                        if assigned > 0 {
                            BadgeKind::Ok
                        } else {
                            BadgeKind::Neutral
                        },
                        &badge_txt,
                    );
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

pub(super) fn filter_apps_for_core_role(
    all_apps: &[DesktopAppEntry],
    role: DefaultAppRole,
    current_id: Option<&str>,
    locale: UiLocale,
) -> Vec<(String, String)> {
    let cat_needle = match role {
        DefaultAppRole::Browser => "WebBrowser",
        DefaultAppRole::FileManager => "FileManager",
        DefaultAppRole::Terminal => "TerminalEmulator",
        DefaultAppRole::Editor => "TextEditor",
        DefaultAppRole::ImageViewer => "Viewer",
        DefaultAppRole::VideoPlayer => "Video",
    };

    let label_for_id = |id: &str| -> String {
        if let Some(entry) = all_apps.iter().find(|a| a.desktop_id == id) {
            format_desktop_app_label(entry, locale)
        } else {
            id.to_string()
        }
    };

    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(cur) = current_id
        && !cur.is_empty()
        && cur.ends_with(".desktop")
    {
        out.push((cur.to_string(), label_for_id(cur)));
    }

    for app in all_apps {
        if app.categories.iter().any(|c| c.contains(cat_needle))
            && !out.iter().any(|(id, _)| id == &app.desktop_id)
        {
            out.push((
                app.desktop_id.clone(),
                format_desktop_app_label(app, locale),
            ));
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

fn build_initial_extended_candidates(
    all_apps: &[DesktopAppEntry],
    role: ExtendedMimeRole,
    current_id: Option<&str>,
    locale: UiLocale,
) -> Vec<(String, String)> {
    let matched_ids: Vec<String> = all_apps
        .iter()
        .filter(|app| categories_match_extended_role(&app.categories, role))
        .take(12)
        .map(|app| app.desktop_id.clone())
        .collect();
    assemble_extended_candidate_labels(all_apps, &matched_ids, current_id, locale)
}

pub(super) fn assemble_extended_candidate_labels(
    all_apps: &[DesktopAppEntry],
    matched_ids: &[String],
    current_id: Option<&str>,
    locale: UiLocale,
) -> Vec<(String, String)> {
    let label_for_id = |id: &str| -> String {
        if let Some(entry) = all_apps.iter().find(|a| a.desktop_id == id) {
            format_desktop_app_label(entry, locale)
        } else {
            id.to_string()
        }
    };

    let mut out = Vec::new();
    if let Some(cur) = current_id
        && !cur.is_empty()
        && cur.ends_with(".desktop")
    {
        out.push((cur.to_string(), label_for_id(cur)));
    }
    for id in matched_ids {
        if !out.iter().any(|(existing, _)| existing == id) {
            out.push((id.clone(), label_for_id(id)));
            if out.len() >= 14 {
                break;
            }
        }
    }
    out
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
    let mut ids = ids_cell.borrow_mut();
    ids.clear();
    if pairs.is_empty() {
        model.append(tr(loc, "未找到候选应用", "No candidates found"));
    } else {
        for (id, disp) in pairs {
            ids.push(id.clone());
            model.append(disp);
        }
    }
}

// ============================================================================
// Hardware Lighting & Peripherals (`niridesk-rgb` ARGB + Razer)
