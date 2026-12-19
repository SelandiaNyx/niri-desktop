//! Domain 3 Submodule — Core & Extended XDG Default Applications + Hardware RGB / Razer
//! Peripherals (Sub-Tab 5 `"apps-rgb"`).
//!
//! - **What this file owns**:
//!   1. Card `"default-apps"`: Core 4 XDG default application roles (`Browser`, `FileManager`,
//!      `Terminal`, `Editor`) via `DefaultAppRole` + `xdg-mime`.
//!   2. Card `"default-apps-media"`: Extended 5 media/document/archive default application roles
//!      (`ImageViewer`, `VideoPlayer`, `AudioPlayer`, `PdfViewer`, `ArchiveManager`) powered by
//!      `selandia_sys::ExtendedMimeRole`, `query_extended_default_apps`, and `set_extended_default_app`.
//!   3. Card `"hardware-rgb-peripherals"`: Direct Linux `hidraw` control via `selandia_rgb` for
//!      motherboard ENE MS-ARGB (`0cf2:7750`) theme-accent sync & Razer DeathAdder V3 HyperSpeed
//!      (`1532:00c5`) DPI/polling/idle-sleep/battery telemetry, gracefully hiding each hardware
//!      subsection when that hardware is absent on the host.
//! - **Explicitly does NOT touch**: Never writes `/etc` files, never performs HID writes on page
//!   load or in `read_only_mode`, and never executes `xdg-mime default` during unit tests.
//! - **Fault-isolation & safety boundaries**: Async probes and `xdg-mime` mutations run off-thread
//!   via `coord.spawn_scoped` with explicit `syncing` flags preventing re-entrant dropdown callbacks.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_rgb::{
    AccessStatus, BatteryStatus, DpiPair, EneArgbController, EneArgbPlan, HidrawDevice,
    HidrawDeviceInfo, KnownDriver, MouseStatus, PollingRate, RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS,
    RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS, RazerMouseController, RgbColor, RgbError, RgbMode,
    ThemeRgbColors, find_ene_ms_argb_device, find_razer_control_device, load_active_theme_colors,
    probe_hidraw_devices,
};
use selandia_sys::{
    DefaultAppRole, DesktopAppEntry, ExtendedMimeRole, categories_match_extended_role,
    collect_extended_role_candidate_ids, query_extended_default_apps, set_default_app,
    set_extended_default_app,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, confirm_action, make_pill_button, safe_icon,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{default_app_role_copy, format_desktop_app_label};
use crate::runtime::{StudioInitialData, StudioRuntime};

const RAZER_DPI_PRESETS: [u16; 5] = [400, 800, 1600, 3200, 6400];
const DEFAULT_ENE_ARGB_LEDS: u8 = 16;

const CORE_DEFAULT_APP_ROLES: [DefaultAppRole; 4] = [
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
pub(super) fn build_core_default_apps_card(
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
    apps_status_badge.add_css_class("nyx-badge");
    apps_actions.append(&apps_status_badge);

    let apps_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    for (r_idx, role) in CORE_DEFAULT_APP_ROLES.into_iter().enumerate() {
        let (role_title, icon_name) = default_app_role_copy(role, loc);
        let current_id = initial.default_apps.get(&role).and_then(Clone::clone);
        let candidates =
            filter_apps_for_core_role(&initial.desktop_apps, role, current_id.as_deref(), loc);

        let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row_box.add_css_class("nyx-subcard");

        let icon = safe_icon(Some(icon_name), "applications-system-symbolic");
        let lbl = gtk4::Label::new(Some(role_title));
        lbl.add_css_class("nyx-nav-title");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_hexpand(true);

        if candidates.is_empty() {
            let empty_dd =
                gtk4::DropDown::from_strings(&[tr(loc, "未找到候选应用", "No candidates found")]);
            empty_dd.set_sensitive(false);
            empty_dd.set_tooltip_text(Some(tr(
                loc,
                "系统中未检测到匹配此角色的桌面应用 (.desktop)",
                "No desktop application candidates detected for this role",
            )));
            row_box.append(&icon);
            row_box.append(&lbl);
            row_box.append(&empty_dd);
            apps_grid.attach(&row_box, (r_idx % 2) as i32, (r_idx / 2) as i32, 1, 1);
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
            lbl.upcast_ref(),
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

        row_box.append(&icon);
        row_box.append(&lbl);
        row_box.append(&dd);
        apps_grid.attach(&row_box, (r_idx % 2) as i32, (r_idx / 2) as i32, 1, 1);
    }

    apps_body.append(&apps_grid);
    apps_card
}

/// Build Card `"default-apps-media"` (Extended Media, PDF & Archive MIME associations).
pub(super) fn build_extended_default_apps_card(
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
    status_badge.add_css_class("nyx-badge");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新关联", "Refresh"));
    refresh_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&status_badge);
    actions.append(&refresh_btn);

    let grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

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

        let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row_box.add_css_class("nyx-subcard");

        let icon = safe_icon(Some(icon_name), "applications-multimedia-symbolic");
        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        text_col.set_hexpand(true);
        let lbl = gtk4::Label::new(Some(title_txt));
        lbl.add_css_class("nyx-nav-title");
        lbl.set_halign(gtk4::Align::Start);
        let sub = gtk4::Label::new(Some(mime_cap_txt));
        sub.add_css_class("nyx-caption");
        sub.set_halign(gtk4::Align::Start);
        text_col.append(&lbl);
        text_col.append(&sub);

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
            lbl.upcast_ref(),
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

        row_box.append(&icon);
        row_box.append(&text_col);
        row_box.append(&dd);
        grid.attach(&row_box, (r_idx % 2) as i32, (r_idx / 2) as i32, 1, 1);

        role_widgets.push(ExtendedRoleRow {
            role,
            dd,
            model,
            ids: ids_cell,
        });
    }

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

fn filter_apps_for_core_role(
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

fn assemble_extended_candidate_labels(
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
// Hardware Lighting & Peripherals (`selandia-rgb` ARGB + Razer)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArgbColorSource {
    ThemeAccent,
    ThemeSecondary,
    WarmWhite,
}

fn select_ene_argb_device(devices: &[HidrawDeviceInfo]) -> Option<&HidrawDeviceInfo> {
    devices
        .iter()
        .find(|d| d.driver == KnownDriver::EneMsArgb && d.is_control_interface)
}

fn select_razer_control_device(devices: &[HidrawDeviceInfo]) -> Option<&HidrawDeviceInfo> {
    devices
        .iter()
        .find(|d| d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed && d.is_control_interface)
}

fn format_rgb_summary_badge(
    devices: Option<&[HidrawDeviceInfo]>,
    locale: UiLocale,
) -> (BadgeKind, String) {
    let Some(list) = devices else {
        return (
            BadgeKind::Neutral,
            tr(locale, "正在检测外设…", "Probing Devices…").to_string(),
        );
    };
    let count = usize::from(select_ene_argb_device(list).is_some())
        + usize::from(select_razer_control_device(list).is_some());
    if count > 0 {
        let txt = match locale {
            UiLocale::ZhCn => format!("selandia-rgb · 已检测 {count} 台设备"),
            UiLocale::EnUs => format!(
                "selandia-rgb · {count} {} Detected",
                if count == 1 { "Device" } else { "Devices" }
            ),
        };
        (BadgeKind::Ok, txt)
    } else {
        (
            BadgeKind::Neutral,
            tr(locale, "selandia-rgb · 未检测到设备", "selandia-rgb · No Devices").to_string(),
        )
    }
}

fn format_ene_status_badge(
    dev: Option<&HidrawDeviceInfo>,
    locale: UiLocale,
) -> (BadgeKind, String, String) {
    match dev {
        Some(d) if d.permissions.status == AccessStatus::ReadWrite => {
            let path = d.dev_path.display().to_string();
            let text = match locale {
                UiLocale::ZhCn => format!("已就绪 · {path}"),
                UiLocale::EnUs => format!("Ready · {path}"),
            };
            let tip = match locale {
                UiLocale::ZhCn => format!("主板 ARGB 控制接口已就绪 ({path})，支持即时写入灯效。"),
                UiLocale::EnUs => {
                    format!("ENE MS-ARGB (0cf2:7750) control interface ready at {path}.")
                }
            };
            (BadgeKind::Ok, text, tip)
        }
        Some(d)
            if matches!(
                d.permissions.status,
                AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly
            ) =>
        {
            let path = d.dev_path.display().to_string();
            let text = tr(
                locale,
                "需要权限 · 65-selandia-rgb.rules",
                "Needs udev · 65-selandia-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "已检测到主板 ARGB 控制器 ({path})，请点击右上角「安装权限规则」一键授予访问权限。"
                ),
                UiLocale::EnUs => format!(
                    "ENE MS-ARGB (0cf2:7750) detected at {path}; click Install udev Rule above for write access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(_) | None => (
            BadgeKind::Neutral,
            tr(locale, "未检测到设备", "Not Detected").to_string(),
            tr(
                locale,
                "未在 /sys/class/hidraw 中发现主板 ARGB 控制器。",
                "ENE MS-ARGB (0cf2:7750) controller not detected in /sys/class/hidraw.",
            )
            .to_string(),
        ),
    }
}

fn format_razer_status_badge(
    dev: Option<&HidrawDeviceInfo>,
    locale: UiLocale,
) -> (BadgeKind, String, String) {
    match dev {
        Some(d) if d.permissions.status == AccessStatus::ReadWrite => {
            let path = d.dev_path.display().to_string();
            let text = match locale {
                UiLocale::ZhCn => format!("已就绪 · {path}"),
                UiLocale::EnUs => format!("Ready · {path}"),
            };
            let tip = match locale {
                UiLocale::ZhCn => format!("Razer 无线鼠标控制接口已就绪 ({path})。"),
                UiLocale::EnUs => {
                    format!("Razer DeathAdder V3 HyperSpeed (1532:00c5) ready at {path}.")
                }
            };
            (BadgeKind::Ok, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::RootOnlyNeedsUdev => {
            let path = d.dev_path.display().to_string();
            let text = tr(
                locale,
                "需配置权限 · 65-selandia-rgb.rules",
                "Needs udev · 65-selandia-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "已检测到 Razer 鼠标 ({path})，当前节点受限，请点击右上角「安装权限规则」一键授权。"
                ),
                UiLocale::EnUs => format!(
                    "Razer mouse detected at {path} (root-only); click Install udev Rule above for user access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::ReadOnly => {
            let path = d.dev_path.display().to_string();
            let text = tr(
                locale,
                "仅只读 · 65-selandia-rgb.rules",
                "Read-Only · 65-selandia-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "当前对 {path} 仅有只读权限，请点击右上角「安装权限规则」一键启用写入。"
                ),
                UiLocale::EnUs => format!(
                    "Read-only access on {path}; click Install udev Rule above for write access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(_) | None => (
            BadgeKind::Neutral,
            tr(locale, "未检测到鼠标", "Not Detected").to_string(),
            tr(
                locale,
                "未在 /sys/class/hidraw 中发现 Razer 鼠标控制接口。",
                "Razer DeathAdder V3 HyperSpeed (1532:00c5 / 00c4) not found in /sys/class/hidraw.",
            )
            .to_string(),
        ),
    }
}

fn format_razer_battery_badge(
    battery: Option<BatteryStatus>,
    access: Option<AccessStatus>,
    locale: UiLocale,
) -> (BadgeKind, String) {
    if let Some(b) = battery {
        let kind = if b.charging || b.percent >= 25 {
            BadgeKind::Ok
        } else if b.percent >= 10 {
            BadgeKind::Warn
        } else {
            BadgeKind::Err
        };
        let text = match (b.charging, locale) {
            (true, UiLocale::ZhCn) => format!("电量 {}% · 充电中", b.percent),
            (false, UiLocale::ZhCn) => format!("电量 {}%", b.percent),
            (true, UiLocale::EnUs) => format!("Battery {}% · Charging", b.percent),
            (false, UiLocale::EnUs) => format!("Battery {}%", b.percent),
        };
        return (kind, text);
    }
    match access {
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly) => (
            BadgeKind::Neutral,
            tr(locale, "电量：需配置权限规则", "Battery: Needs udev Rule").to_string(),
        ),
        Some(AccessStatus::ReadWrite) => (
            BadgeKind::Neutral,
            tr(locale, "电量：待读取", "Battery: Unread").to_string(),
        ),
        Some(AccessStatus::MissingNode) | None => (
            BadgeKind::Neutral,
            tr(locale, "电量：不可用", "Battery: Unavailable").to_string(),
        ),
    }
}

fn razer_udev_permission_hint(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "设备节点当前写入权限受限，点击上方「安装权限规则」即可通过系统授权一键写入 65-selandia-rgb.rules 并重载 udev。",
        "Write access to this device node is restricted. Click Install udev Rule above to authorize and apply 65-selandia-rgb.rules automatically.",
    )
}

fn format_idle_sleep_label(secs: u16, locale: UiLocale) -> String {
    let clamped = secs.clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
    if clamped.is_multiple_of(60) {
        let mins = clamped / 60;
        match locale {
            UiLocale::ZhCn => format!("{clamped}s（{mins} 分钟）"),
            UiLocale::EnUs => format!("{clamped}s ({mins}m)"),
        }
    } else {
        format!("{clamped}s")
    }
}

fn format_rgb_mode_label(mode: RgbMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (RgbMode::Static, UiLocale::ZhCn) => "静态常亮",
        (RgbMode::Breath, UiLocale::ZhCn) => "呼吸灯效",
        (RgbMode::Off, UiLocale::ZhCn) => "关闭灯光",
        (RgbMode::Direct, UiLocale::ZhCn) => "直连流式",
        (RgbMode::Static, UiLocale::EnUs) => "Static",
        (RgbMode::Breath, UiLocale::EnUs) => "Breath",
        (RgbMode::Off, UiLocale::EnUs) => "Off",
        (RgbMode::Direct, UiLocale::EnUs) => "Direct",
    }
}

fn format_rgb_error_copy(err: &RgbError, locale: UiLocale) -> String {
    match err {
        RgbError::PermissionDenied { path } => match locale {
            UiLocale::ZhCn => format!(
                "权限不足，无法访问 {}：请安装 /etc/udev/rules.d/65-selandia-rgb.rules 规则。",
                path.display()
            ),
            UiLocale::EnUs => format!(
                "Permission denied on {}: install /etc/udev/rules.d/65-selandia-rgb.rules and reload udev.",
                path.display()
            ),
        },
        RgbError::DeviceNotFound(_) => tr(
            locale,
            "未检测到受支持的硬件外设，请检查 USB 连接后重新扫描。",
            "Supported hardware device not found; check USB connection and rescan.",
        )
        .to_string(),
        RgbError::RazerBusy { attempts } => match locale {
            UiLocale::ZhCn => format!("Razer 鼠标正忙（已重试 {attempts} 次），请稍后再试。"),
            UiLocale::EnUs => {
                format!("Razer mouse remained busy after {attempts} attempts; please try again.")
            }
        },
        RgbError::Timeout { .. } => tr(
            locale,
            "硬件通信超时，请确认无线鼠标已唤醒并靠近接收器。",
            "Hardware communication timed out; ensure the wireless mouse is awake.",
        )
        .to_string(),
        RgbError::OutOfRange { .. } | RgbError::UnsupportedPollingRate(_) => match locale {
            UiLocale::ZhCn => "参数超出硬件支持范围，请检查输入数值。".to_string(),
            UiLocale::EnUs => format!("Parameter out of supported range: {err}"),
        },
        _ => match locale {
            UiLocale::ZhCn => {
                "硬件操作失败，请检查设备连接与权限规则 65-selandia-rgb.rules。".to_string()
            }
            UiLocale::EnUs => format!("Hardware operation failed: {err}"),
        },
    }
}

fn apply_ene_argb_blocking(
    cached_path: Option<PathBuf>,
    mode: RgbMode,
    color: RgbColor,
    brightness: u8,
) -> Result<EneArgbPlan, RgbError> {
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_ene_ms_argb_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = EneArgbController::new(hid);
    ctrl.apply_mode(0, mode, color, brightness, DEFAULT_ENE_ARGB_LEDS)
}

fn apply_ene_theme_sync_blocking(
    cached_path: Option<PathBuf>,
    mode: RgbMode,
    brightness: u8,
) -> Result<(ThemeRgbColors, EneArgbPlan), RgbError> {
    let theme_colors = load_active_theme_colors();
    let effective_mode = if mode == RgbMode::Off {
        RgbMode::Static
    } else {
        mode
    };
    let plan = apply_ene_argb_blocking(cached_path, effective_mode, theme_colors.accent, brightness)?;
    Ok((theme_colors, plan))
}

fn read_razer_status_blocking(cached_path: Option<PathBuf>) -> Result<MouseStatus, RgbError> {
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_razer_control_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = RazerMouseController::new(hid);
    ctrl.query_status()
}

struct RazerApplySummary {
    dpi: DpiPair,
    polling_rate: PollingRate,
    idle_sleep_seconds: u16,
    battery: Option<BatteryStatus>,
}

fn apply_razer_settings_blocking(
    cached_path: Option<PathBuf>,
    dpi: u16,
    polling_rate: PollingRate,
    idle_sleep_seconds: u16,
) -> Result<RazerApplySummary, RgbError> {
    let pair = DpiPair::uniform(dpi)?;
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_razer_control_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = RazerMouseController::new(hid);
    let applied_dpi = ctrl.set_dpi(pair)?;
    let applied_rate = ctrl.set_polling_rate(polling_rate)?;
    let applied_sleep = ctrl.set_idle_time(idle_sleep_seconds)?;
    let battery = ctrl.get_battery().ok();
    Ok(RazerApplySummary {
        dpi: applied_dpi,
        polling_rate: applied_rate,
        idle_sleep_seconds: applied_sleep,
        battery,
    })
}

/// Build Card `"hardware-rgb-peripherals"` (`selandia-rgb` ARGB & Razer mouse controls with
/// graceful hide when each hardware device is absent on the host).
pub(super) fn build_hardware_rgb_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (rgb_card, rgb_actions, rgb_body) = build_section_card(
        tr(loc, "硬件灯效与外设", "Hardware Lighting & Peripherals"),
        Some(tr(
            loc,
            "通过 selandia-rgb 直连控制主板 ARGB 灯光并与当前 Selandia 主题强调色同步，配置 Razer 无线鼠标 DPI、回报率与无线休眠。",
            "Direct Linux hidraw control via selandia-rgb for ENE MS-ARGB motherboard lighting (0cf2:7750) with theme sync and Razer DeathAdder V3 HyperSpeed (1532:00c5) settings.",
        )),
    );

    let (sum_kind, sum_txt) = format_rgb_summary_badge(initial.hidraw_devices.as_deref(), loc);
    let summary_badge = gtk4::Label::new(None);
    set_badge_state(&summary_badge, sum_kind, &sum_txt);
    rgb_actions.append(&summary_badge);

    let init_ene = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_ene_argb_device);
    let init_razer = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_razer_control_device);

    let needs_udev_rule = |ene: Option<AccessStatus>, rz: Option<AccessStatus>| {
        matches!(
            ene,
            Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
        ) || matches!(
            rz,
            Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
        )
    };
    let install_udev_btn =
        gtk4::Button::with_label(tr(loc, "安装权限规则", "Install udev Rule"));
    install_udev_btn.add_css_class("nyx-action-primary");
    install_udev_btn.set_tooltip_text(Some(tr(
        loc,
        "通过 Polkit 一键安装 /etc/udev/rules.d/65-selandia-rgb.rules 并重新加载 udev",
        "Install /etc/udev/rules.d/65-selandia-rgb.rules and reload udev via Polkit",
    )));
    install_udev_btn.set_visible(needs_udev_rule(
        init_ene.map(|d| d.permissions.status),
        init_razer.map(|d| d.permissions.status),
    ));
    install_udev_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&install_udev_btn);
    rgb_actions.append(&install_udev_btn);

    let rescan_btn = gtk4::Button::with_label(tr(loc, "重新扫描", "Rescan"));
    rescan_btn.add_css_class("nyx-pill-btn");
    rescan_btn.set_tooltip_text(Some(tr(
        loc,
        "只读重新探测 /sys/class/hidraw 外设与权限状态（不向硬件写入任何数据）",
        "Read-only rescan of /sys/class/hidraw devices and udev permissions (zero hardware writes)",
    )));
    set_pointer(&rescan_btn);
    rgb_actions.append(&rescan_btn);

    let ene_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_ene.map(|d| d.dev_path.clone())));
    let ene_access: Rc<Cell<Option<AccessStatus>>> =
        Rc::new(Cell::new(init_ene.map(|d| d.permissions.status)));
    let razer_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_razer.map(|d| d.dev_path.clone())));
    let razer_access: Rc<Cell<Option<AccessStatus>>> =
        Rc::new(Cell::new(init_razer.map(|d| d.permissions.status)));

    // Graceful empty-hardware notice shown when neither ENE ARGB nor Razer mouse is attached
    let empty_hw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    empty_hw_box.add_css_class("nyx-subcard");
    let empty_hw_icon = safe_icon(
        Some("preferences-desktop-peripherals-symbolic"),
        "emblem-system-symbolic",
    );
    let empty_hw_lbl = gtk4::Label::new(Some(tr(
        loc,
        "当前主机未检测到受支持的直连主板 ARGB 控制器或 Razer 无线鼠标；连接对应设备后点击「重新扫描」即可显示专属控制面板。",
        "No supported direct-HID motherboard ARGB controller or Razer wireless mouse detected on this host; click Rescan after connecting compatible hardware.",
    )));
    empty_hw_lbl.add_css_class("nyx-caption");
    empty_hw_lbl.set_halign(gtk4::Align::Start);
    empty_hw_lbl.set_wrap(true);
    empty_hw_lbl.set_xalign(0.0);
    empty_hw_box.append(&empty_hw_icon);
    empty_hw_box.append(&empty_hw_lbl);
    empty_hw_box.set_visible(init_ene.is_none() && init_razer.is_none());
    rgb_body.append(&empty_hw_box);

    // ========================================================================
    // Subsection A: Motherboard ARGB (`0cf2:7750` ENE MS-ARGB)
    // ========================================================================
    let ene_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    ene_box.add_css_class("nyx-subcard");
    ene_box.set_visible(init_ene.is_some());

    let ene_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ene_icon = safe_icon(Some("preferences-color-symbolic"), "weather-clear-symbolic");
    let ene_title = gtk4::Label::new(Some(tr(
        loc,
        "主板 ARGB 灯效",
        "Motherboard ARGB (0cf2:7750 ENE MS-ARGB)",
    )));
    ene_title.add_css_class("nyx-nav-title");
    ene_title.set_halign(gtk4::Align::Start);
    ene_title.set_hexpand(true);

    let (ene_kind, ene_txt, ene_tip) = format_ene_status_badge(init_ene, loc);
    let ene_status_badge = gtk4::Label::new(None);
    set_badge_state(&ene_status_badge, ene_kind, &ene_txt);
    ene_status_badge.set_tooltip_text(Some(&ene_tip));

    ene_hdr.append(&ene_icon);
    ene_hdr.append(&ene_title);
    ene_hdr.append(&ene_status_badge);
    ene_box.append(&ene_hdr);

    let init_accent = RgbColor::from(runtime.theme_state.borrow().resolved.roles.accent);
    let argb_color: Rc<Cell<RgbColor>> = Rc::new(Cell::new(init_accent));
    let argb_color_src: Rc<Cell<ArgbColorSource>> = Rc::new(Cell::new(ArgbColorSource::ThemeAccent));
    let argb_mode: Rc<Cell<RgbMode>> = Rc::new(Cell::new(RgbMode::Static));
    let argb_brightness: Rc<Cell<u8>> = Rc::new(Cell::new(80));

    let ene_color_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let color_lbl = gtk4::Label::new(Some(tr(loc, "灯光颜色：", "Color:")));
    color_lbl.add_css_class("nyx-caption");

    let argb_swatch = gtk4::DrawingArea::builder()
        .content_width(22)
        .content_height(22)
        .valign(gtk4::Align::Center)
        .build();
    {
        let c_ref = Rc::clone(&argb_color);
        argb_swatch.set_draw_func(move |_, cr, w, h| {
            let c = c_ref.get();
            cr.set_source_rgb(
                f64::from(c.r) / 255.0,
                f64::from(c.g) / 255.0,
                f64::from(c.b) / 255.0,
            );
            cr.rectangle(
                1.0,
                1.0,
                (f64::from(w) - 2.0).max(2.0),
                (f64::from(h) - 2.0).max(2.0),
            );
            let _ = cr.fill();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.28);
            cr.set_line_width(1.0);
            cr.rectangle(
                0.5,
                0.5,
                (f64::from(w) - 1.0).max(2.0),
                (f64::from(h) - 1.0).max(2.0),
            );
            let _ = cr.stroke();
        });
    }

    let argb_hex_lbl = gtk4::Label::new(Some(&init_accent.to_hex()));
    argb_hex_lbl.add_css_class("nyx-badge");
    argb_hex_lbl.add_css_class("nyx-tabular");

    let src_choices = [
        (ArgbColorSource::ThemeAccent, tr(loc, "主题强调色", "Theme Accent")),
        (ArgbColorSource::ThemeSecondary, tr(loc, "主题辅助色", "Theme Secondary")),
        (ArgbColorSource::WarmWhite, tr(loc, "纯净暖白", "Warm White")),
    ];
    let src_btns: Rc<RefCell<Vec<(ArgbColorSource, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let src_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    for (src, lbl) in src_choices {
        let btn = make_pill_button(lbl, src == ArgbColorSource::ThemeAccent);
        src_box.append(&btn);
        src_btns.borrow_mut().push((src, btn));
    }

    let mode_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    mode_spacer.set_hexpand(true);

    let mode_lbl = gtk4::Label::new(Some(tr(loc, "灯效模式：", "Mode:")));
    mode_lbl.add_css_class("nyx-caption");

    let mode_choices = [RgbMode::Static, RgbMode::Breath, RgbMode::Off];
    let mode_btns: Rc<RefCell<Vec<(RgbMode, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let mode_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    for m in mode_choices {
        let btn = make_pill_button(format_rgb_mode_label(m, loc), m == RgbMode::Static);
        mode_box.append(&btn);
        mode_btns.borrow_mut().push((m, btn));
    }

    ene_color_row.append(&color_lbl);
    ene_color_row.append(&argb_swatch);
    ene_color_row.append(&argb_hex_lbl);
    ene_color_row.append(&src_box);
    ene_color_row.append(&mode_spacer);
    ene_color_row.append(&mode_lbl);
    ene_color_row.append(&mode_box);
    ene_box.append(&ene_color_row);

    let ene_bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let ene_bright_lbl = gtk4::Label::new(Some(tr(loc, "灯光亮度：", "Brightness:")));
    ene_bright_lbl.add_css_class("nyx-caption");
    ene_bright_lbl.set_width_chars(11);
    ene_bright_lbl.set_xalign(0.0);

    let ene_bright_adj = gtk4::Adjustment::new(80.0, 0.0, 100.0, 1.0, 10.0, 0.0);
    let ene_bright_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&ene_bright_adj));
    ene_bright_scale.add_css_class("nyx-tactile-slider");
    ene_bright_scale.set_draw_value(false);
    ene_bright_scale.set_hexpand(true);
    ene_bright_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "主板 ARGB 灯光亮度",
        "Motherboard ARGB Brightness",
    ))]);
    ene_bright_scale.set_tooltip_text(Some(tr(
        loc,
        "调节主板 ARGB 灯光输出亮度 (0%–100%)",
        "Adjust motherboard ARGB LED brightness (0%–100%)",
    )));
    set_pointer(&ene_bright_scale);

    let ene_bright_ro = gtk4::Label::new(Some("80%"));
    ene_bright_ro.add_css_class("nyx-metric-sm");
    ene_bright_ro.add_css_class("nyx-tabular");
    ene_bright_ro.set_width_chars(5);
    ene_bright_ro.set_xalign(1.0);

    ene_bright_row.append(&ene_bright_lbl);
    ene_bright_row.append(&ene_bright_scale);
    ene_bright_row.append(&ene_bright_ro);
    ene_box.append(&ene_bright_row);

    let ene_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ene_feedback = gtk4::Label::new(Some(tr(
        loc,
        "仅在点击同步或应用时向硬件发送灯效指令，页面加载保持完全只读。",
        "Read-only on load; packets are sent only when you click Sync or Apply.",
    )));
    ene_feedback.add_css_class("nyx-caption");
    ene_feedback.set_halign(gtk4::Align::Start);
    ene_feedback.set_hexpand(true);
    ene_feedback.set_wrap(true);
    ene_feedback.set_xalign(0.0);

    let sync_theme_btn = gtk4::Button::with_label(tr(
        loc,
        "同步当前 Selandia 主题强调色",
        "Sync Selandia Theme Accent",
    ));
    sync_theme_btn.add_css_class("nyx-pill-btn");
    set_pointer(&sync_theme_btn);

    let apply_ene_btn = gtk4::Button::with_label(tr(loc, "应用灯效", "Apply Lighting"));
    apply_ene_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_ene_btn);

    let ene_writable = !runtime.read_only_mode && ene_access.get() == Some(AccessStatus::ReadWrite);
    sync_theme_btn.set_sensitive(ene_writable);
    apply_ene_btn.set_sensitive(ene_writable);
    if runtime.read_only_mode {
        sync_theme_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        apply_ene_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else if ene_access.get() != Some(AccessStatus::ReadWrite) {
        let udev_tip = razer_udev_permission_hint(loc);
        sync_theme_btn.set_tooltip_text(Some(udev_tip));
        apply_ene_btn.set_tooltip_text(Some(udev_tip));
    } else {
        sync_theme_btn.set_tooltip_text(Some(tr(
            loc,
            "读取当前 Selandia 主题强调色并一键写入主板 ARGB 控制器",
            "Load the active Selandia theme accent and apply it directly to ENE MS-ARGB",
        )));
        apply_ene_btn.set_tooltip_text(Some(tr(
            loc,
            "将所选颜色、模式与亮度写入主板 ARGB 控制器",
            "Write selected color, mode, and brightness to the motherboard ARGB controller",
        )));
    }

    ene_act_row.append(&ene_feedback);
    ene_act_row.append(&sync_theme_btn);
    ene_act_row.append(&apply_ene_btn);
    ene_box.append(&ene_act_row);
    rgb_body.append(&ene_box);

    for (src, btn) in src_btns.borrow().iter() {
        let target_src = *src;
        let all_s = Rc::clone(&src_btns);
        let src_state = Rc::clone(&argb_color_src);
        let c_state = Rc::clone(&argb_color);
        let swatch = argb_swatch.clone();
        let hex_lbl = argb_hex_lbl.clone();
        let rt_c = runtime.clone();
        btn.connect_clicked(move |_| {
            src_state.set(target_src);
            for (s, b) in all_s.borrow().iter() {
                set_pill_active(b, *s == target_src);
            }
            let next_color = match target_src {
                ArgbColorSource::ThemeAccent => {
                    RgbColor::from(rt_c.theme_state.borrow().resolved.roles.accent)
                }
                ArgbColorSource::ThemeSecondary => {
                    RgbColor::from(rt_c.theme_state.borrow().resolved.roles.secondary)
                }
                ArgbColorSource::WarmWhite => RgbColor::new(0xF4, 0xF4, 0xF0),
            };
            c_state.set(next_color);
            hex_lbl.set_text(&next_color.to_hex());
            swatch.queue_draw();
        });
    }
    {
        let src_state = Rc::clone(&argb_color_src);
        let c_state = Rc::clone(&argb_color);
        let swatch_weak = argb_swatch.downgrade();
        let hex_weak = argb_hex_lbl.downgrade();
        coord.on_theme_changed(move |new_cfg| {
            let next = match src_state.get() {
                ArgbColorSource::ThemeAccent => Some(RgbColor::from(new_cfg.resolved.roles.accent)),
                ArgbColorSource::ThemeSecondary => {
                    Some(RgbColor::from(new_cfg.resolved.roles.secondary))
                }
                ArgbColorSource::WarmWhite => None,
            };
            if let Some(col) = next {
                c_state.set(col);
                if let Some(lbl) = hex_weak.upgrade() {
                    lbl.set_text(&col.to_hex());
                }
                if let Some(sw) = swatch_weak.upgrade() {
                    sw.queue_draw();
                }
            }
        });
    }
    for (mode_val, btn) in mode_btns.borrow().iter() {
        let target_mode = *mode_val;
        let all_m = Rc::clone(&mode_btns);
        let m_state = Rc::clone(&argb_mode);
        let br_scale = ene_bright_scale.clone();
        btn.connect_clicked(move |_| {
            m_state.set(target_mode);
            for (m, b) in all_m.borrow().iter() {
                set_pill_active(b, *m == target_mode);
            }
            br_scale.set_opacity(if target_mode == RgbMode::Off { 0.5 } else { 1.0 });
        });
    }
    {
        let br_state = Rc::clone(&argb_brightness);
        let ro = ene_bright_ro;
        ene_bright_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 100.0) as u8;
            br_state.set(pct);
            ro.set_text(&format!("{pct}%"));
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let src_state = Rc::clone(&argb_color_src);
        let all_s = Rc::clone(&src_btns);
        let all_m = Rc::clone(&mode_btns);
        let swatch = argb_swatch.clone();
        let hex_lbl = argb_hex_lbl.clone();
        let br_scale = ene_bright_scale.clone();
        let fb_lbl = ene_feedback.clone();
        let apply_b = apply_ene_btn.clone();
        let ene_acc_c = Rc::clone(&ene_access);

        sync_theme_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || ene_acc_c.get() != Some(AccessStatus::ReadWrite) {
                return;
            }
            let req_mode = m_state.get();
            let effective_mode = if req_mode == RgbMode::Off {
                RgbMode::Static
            } else {
                req_mode
            };
            let brightness = br_state.get();
            let cached_path = path_ref.borrow().clone();

            btn.set_sensitive(false);
            apply_b.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在同步当前 Selandia 主题强调色至主板 ARGB…",
                "Syncing active Selandia theme accent to motherboard ARGB…",
            ));

            let btn_done = btn.clone();
            let apply_done = apply_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            let c_done = Rc::clone(&c_state);
            let src_done = Rc::clone(&src_state);
            let m_done = Rc::clone(&m_state);
            let all_s_done = Rc::clone(&all_s);
            let all_m_done = Rc::clone(&all_m);
            let swatch_done = swatch.clone();
            let hex_done = hex_lbl.clone();
            let br_scale_done = br_scale.clone();
            let ene_acc_done = Rc::clone(&ene_acc_c);
            let ro_done = rt.read_only_mode;

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_ene_theme_sync_blocking(cached_path, effective_mode, brightness)
                    })
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    let writable = !ro_done && ene_acc_done.get() == Some(AccessStatus::ReadWrite);
                    btn_done.set_sensitive(writable);
                    apply_done.set_sensitive(writable);
                    match res {
                        Ok((theme_colors, plan)) => {
                            c_done.set(theme_colors.accent);
                            src_done.set(ArgbColorSource::ThemeAccent);
                            m_done.set(plan.mode);
                            for (s, b) in all_s_done.borrow().iter() {
                                set_pill_active(b, *s == ArgbColorSource::ThemeAccent);
                            }
                            for (m, b) in all_m_done.borrow().iter() {
                                set_pill_active(b, *m == plan.mode);
                            }
                            br_scale_done.set_opacity(1.0);
                            hex_done.set_text(&theme_colors.accent_hex);
                            swatch_done.queue_draw();
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已同步主题强调色 {}（{}，亮度 {}%）。",
                                    theme_colors.accent_hex,
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.brightness
                                ),
                                UiLocale::EnUs => format!(
                                    "Synced Selandia theme accent {} ({}, {}% brightness).",
                                    theme_colors.accent_hex,
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.brightness
                                ),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&ene_dev_path);
        let m_state = Rc::clone(&argb_mode);
        let br_state = Rc::clone(&argb_brightness);
        let c_state = Rc::clone(&argb_color);
        let fb_lbl = ene_feedback;
        let sync_b = sync_theme_btn.clone();
        let ene_acc_c = Rc::clone(&ene_access);

        apply_ene_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || ene_acc_c.get() != Some(AccessStatus::ReadWrite) {
                return;
            }
            let mode = m_state.get();
            let color = c_state.get();
            let brightness = br_state.get();
            let cached_path = path_ref.borrow().clone();

            btn.set_sensitive(false);
            sync_b.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在应用主板 ARGB 灯效参数…",
                "Applying motherboard ARGB lighting…",
            ));

            let btn_done = btn.clone();
            let sync_done = sync_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            let ene_acc_done = Rc::clone(&ene_acc_c);
            let ro_done = rt.read_only_mode;

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_ene_argb_blocking(cached_path, mode, color, brightness)
                    })
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    let writable = !ro_done && ene_acc_done.get() == Some(AccessStatus::ReadWrite);
                    btn_done.set_sensitive(writable);
                    sync_done.set_sensitive(writable);
                    match res {
                        Ok(plan) => {
                            let msg = match (plan.mode, loc) {
                                (RgbMode::Off, UiLocale::ZhCn) => {
                                    "已关闭主板 ARGB 灯光。".to_string()
                                }
                                (RgbMode::Off, UiLocale::EnUs) => {
                                    "Motherboard ARGB lighting turned off.".to_string()
                                }
                                (_, UiLocale::ZhCn) => format!(
                                    "已应用主板 ARGB：{} · {} · 亮度 {}%。",
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.requested_color.to_hex(),
                                    plan.brightness
                                ),
                                (_, UiLocale::EnUs) => format!(
                                    "Applied ARGB: {} · {} · {}% brightness.",
                                    format_rgb_mode_label(plan.mode, loc),
                                    plan.requested_color.to_hex(),
                                    plan.brightness
                                ),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // ========================================================================
    // Subsection B: Razer DeathAdder V3 HyperSpeed (`1532:00c5`)
    // ========================================================================
    let razer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    razer_box.add_css_class("nyx-subcard");
    razer_box.set_visible(init_razer.is_some());

    let razer_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let razer_icon = safe_icon(
        Some("input-mouse-symbolic"),
        "preferences-desktop-peripherals-symbolic",
    );
    let razer_title = gtk4::Label::new(Some(tr(
        loc,
        "Razer 炼狱蝰蛇 V3 极速版",
        "Razer DeathAdder V3 HyperSpeed (1532:00c5)",
    )));
    razer_title.add_css_class("nyx-nav-title");
    razer_title.set_halign(gtk4::Align::Start);
    razer_title.set_hexpand(true);

    let (batt_kind, batt_txt) = format_razer_battery_badge(None, razer_access.get(), loc);
    let razer_batt_badge = gtk4::Label::new(None);
    set_badge_state(&razer_batt_badge, batt_kind, &batt_txt);
    razer_batt_badge.add_css_class("nyx-tabular");
    razer_batt_badge.set_visible(init_razer.is_some());

    let (rz_kind, rz_txt, rz_tip) = format_razer_status_badge(init_razer, loc);
    let razer_status_badge = gtk4::Label::new(None);
    set_badge_state(&razer_status_badge, rz_kind, &rz_txt);
    razer_status_badge.set_tooltip_text(Some(&rz_tip));

    razer_hdr.append(&razer_icon);
    razer_hdr.append(&razer_title);
    razer_hdr.append(&razer_batt_badge);
    razer_hdr.append(&razer_status_badge);
    razer_box.append(&razer_hdr);

    let razer_udev_hint = gtk4::Label::new(Some(razer_udev_permission_hint(loc)));
    razer_udev_hint.add_css_class("nyx-badge");
    razer_udev_hint.add_css_class("nyx-badge-warn");
    razer_udev_hint.set_halign(gtk4::Align::Start);
    razer_udev_hint.set_wrap(true);
    razer_udev_hint.set_xalign(0.0);
    razer_udev_hint.set_visible(matches!(
        razer_access.get(),
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
    ));
    razer_box.append(&razer_udev_hint);

    let razer_dpi: Rc<Cell<u16>> = Rc::new(Cell::new(1600));
    let razer_polling: Rc<Cell<PollingRate>> = Rc::new(Cell::new(PollingRate::Hz1000));
    let razer_sleep: Rc<Cell<u16>> = Rc::new(Cell::new(300));
    let suppress_razer_ui: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let dpi_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let dpi_lbl = gtk4::Label::new(Some(tr(loc, "传感器 DPI：", "Sensor DPI:")));
    dpi_lbl.add_css_class("nyx-caption");
    dpi_lbl.set_width_chars(11);
    dpi_lbl.set_xalign(0.0);

    let dpi_preset_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let dpi_preset_btns: Rc<RefCell<Vec<(u16, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for preset in RAZER_DPI_PRESETS {
        let btn = make_pill_button(&preset.to_string(), preset == 1600);
        btn.add_css_class("nyx-tabular");
        dpi_preset_box.append(&btn);
        dpi_preset_btns.borrow_mut().push((preset, btn));
    }

    let dpi_adj = gtk4::Adjustment::new(
        1600.0,
        f64::from(RAZER_MIN_DPI),
        f64::from(RAZER_MAX_DPI),
        50.0,
        200.0,
        0.0,
    );
    let dpi_spin = gtk4::SpinButton::builder()
        .adjustment(&dpi_adj)
        .climb_rate(50.0)
        .digits(0)
        .numeric(true)
        .width_chars(6)
        .build();
    dpi_spin.add_css_class("nyx-tabular");
    dpi_spin.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Razer 鼠标传感器 DPI",
        "Razer Mouse Sensor DPI",
    ))]);
    dpi_spin.set_tooltip_text(Some(tr(
        loc,
        "精确设置 Razer 鼠标传感器 DPI (100–26000)",
        "Set exact Razer mouse sensor DPI (100–26000)",
    )));

    let poll_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    poll_spacer.set_hexpand(true);

    let poll_lbl = gtk4::Label::new(Some(tr(loc, "USB 回报率：", "Polling Rate:")));
    poll_lbl.add_css_class("nyx-caption");

    let poll_choices = [PollingRate::Hz125, PollingRate::Hz500, PollingRate::Hz1000];
    let poll_btns: Rc<RefCell<Vec<(PollingRate, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let poll_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    for rate in poll_choices {
        let btn = make_pill_button(&format!("{} Hz", rate.as_hz()), rate == PollingRate::Hz1000);
        btn.add_css_class("nyx-tabular");
        poll_box.append(&btn);
        poll_btns.borrow_mut().push((rate, btn));
    }

    dpi_row.append(&dpi_lbl);
    dpi_row.append(&dpi_preset_box);
    dpi_row.append(&dpi_spin);
    dpi_row.append(&poll_spacer);
    dpi_row.append(&poll_lbl);
    dpi_row.append(&poll_box);
    razer_box.append(&dpi_row);

    let sleep_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let sleep_lbl = gtk4::Label::new(Some(tr(loc, "无线休眠延时：", "Idle Sleep:")));
    sleep_lbl.add_css_class("nyx-caption");
    sleep_lbl.set_width_chars(11);
    sleep_lbl.set_xalign(0.0);

    let sleep_adj = gtk4::Adjustment::new(
        300.0,
        f64::from(RAZER_MIN_IDLE_SECS),
        f64::from(RAZER_MAX_IDLE_SECS),
        30.0,
        60.0,
        0.0,
    );
    let sleep_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&sleep_adj));
    sleep_scale.add_css_class("nyx-tactile-slider");
    sleep_scale.set_draw_value(false);
    sleep_scale.set_hexpand(true);
    sleep_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Razer 无线鼠标休眠延时",
        "Razer Wireless Mouse Idle Sleep Timeout",
    ))]);
    sleep_scale.set_tooltip_text(Some(tr(
        loc,
        "设置鼠标无操作进入无线低功耗休眠的等待时间 (60s–900s)",
        "Set wireless idle sleep timeout before power saving (60s–900s)",
    )));
    set_pointer(&sleep_scale);

    let sleep_ro = gtk4::Label::new(Some(&format_idle_sleep_label(300, loc)));
    sleep_ro.add_css_class("nyx-metric-sm");
    sleep_ro.add_css_class("nyx-tabular");
    sleep_ro.set_width_chars(12);
    sleep_ro.set_xalign(1.0);

    sleep_row.append(&sleep_lbl);
    sleep_row.append(&sleep_scale);
    sleep_row.append(&sleep_ro);
    razer_box.append(&sleep_row);

    let razer_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let razer_feedback = gtk4::Label::new(Some(tr(
        loc,
        "支持板载 DPI、USB 回报率与无线休眠写入；电量在设备可读时自动刷新。",
        "Configures onboard DPI, polling rate, and idle sleep; battery updates live when readable.",
    )));
    razer_feedback.add_css_class("nyx-caption");
    razer_feedback.set_halign(gtk4::Align::Start);
    razer_feedback.set_hexpand(true);
    razer_feedback.set_wrap(true);
    razer_feedback.set_xalign(0.0);

    let read_razer_btn = gtk4::Button::with_label(tr(loc, "读取状态", "Read Status"));
    read_razer_btn.add_css_class("nyx-pill-btn");
    set_pointer(&read_razer_btn);

    let apply_razer_btn = gtk4::Button::with_label(tr(loc, "应用鼠标设置", "Apply Mouse Settings"));
    apply_razer_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_razer_btn);

    let razer_writable = !runtime.read_only_mode && razer_access.get() == Some(AccessStatus::ReadWrite);
    read_razer_btn.set_sensitive(razer_writable);
    apply_razer_btn.set_sensitive(razer_writable);
    if runtime.read_only_mode {
        read_razer_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        apply_razer_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else if razer_access.get() != Some(AccessStatus::ReadWrite) {
        let udev_tip = razer_udev_permission_hint(loc);
        read_razer_btn.set_tooltip_text(Some(udev_tip));
        apply_razer_btn.set_tooltip_text(Some(udev_tip));
    } else {
        read_razer_btn.set_tooltip_text(Some(tr(
            loc,
            "从 Razer 鼠标读取实时电量、充电状态与当前板载参数",
            "Read live battery, charging state, and current onboard settings from Razer mouse",
        )));
        apply_razer_btn.set_tooltip_text(Some(tr(
            loc,
            "将 DPI、USB 回报率与无线休眠延时写入 Razer 鼠标板载存储",
            "Write DPI, polling rate, and idle sleep timeout to Razer mouse onboard memory",
        )));
    }

    razer_act_row.append(&razer_feedback);
    razer_act_row.append(&read_razer_btn);
    razer_act_row.append(&apply_razer_btn);
    razer_box.append(&razer_act_row);
    rgb_body.append(&razer_box);

    for (preset, btn) in dpi_preset_btns.borrow().iter() {
        let target_dpi = *preset;
        let all_d = Rc::clone(&dpi_preset_btns);
        let d_state = Rc::clone(&razer_dpi);
        let sup = Rc::clone(&suppress_razer_ui);
        let spin_c = dpi_spin.clone();
        btn.connect_clicked(move |_| {
            d_state.set(target_dpi);
            for (p, b) in all_d.borrow().iter() {
                set_pill_active(b, *p == target_dpi);
            }
            sup.set(true);
            spin_c.set_value(f64::from(target_dpi));
            sup.set(false);
        });
    }
    {
        let all_d = Rc::clone(&dpi_preset_btns);
        let d_state = Rc::clone(&razer_dpi);
        let sup = Rc::clone(&suppress_razer_ui);
        dpi_spin.connect_value_changed(move |sp| {
            if sup.get() {
                return;
            }
            let v = (sp.value().round() as u16).clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            d_state.set(v);
            for (p, b) in all_d.borrow().iter() {
                set_pill_active(b, *p == v);
            }
        });
    }
    for (rate, btn) in poll_btns.borrow().iter() {
        let target_rate = *rate;
        let all_p = Rc::clone(&poll_btns);
        let p_state = Rc::clone(&razer_polling);
        btn.connect_clicked(move |_| {
            p_state.set(target_rate);
            for (r, b) in all_p.borrow().iter() {
                set_pill_active(b, *r == target_rate);
            }
        });
    }
    {
        let s_state = Rc::clone(&razer_sleep);
        let ro = sleep_ro.clone();
        let sup = Rc::clone(&suppress_razer_ui);
        sleep_scale.connect_value_changed(move |sc| {
            if sup.get() {
                return;
            }
            let secs = ((sc.value() / 10.0).round() as u16 * 10)
                .clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            s_state.set(secs);
            ro.set_text(&format_idle_sleep_label(secs, loc));
        });
    }

    let apply_mouse_status_to_ui: Rc<dyn Fn(&MouseStatus)> = {
        let batt_b = razer_batt_badge.clone();
        let dpi_s = Rc::clone(&razer_dpi);
        let poll_s = Rc::clone(&razer_polling);
        let sleep_s = Rc::clone(&razer_sleep);
        let sup = Rc::clone(&suppress_razer_ui);
        let spin_w = dpi_spin.clone();
        let dpi_btns = Rc::clone(&dpi_preset_btns);
        let poll_bs = Rc::clone(&poll_btns);
        let sl_adj = sleep_adj.clone();
        let sl_ro = sleep_ro.clone();
        Rc::new(move |status: &MouseStatus| {
            let (bk, bt) =
                format_razer_battery_badge(Some(status.battery), Some(AccessStatus::ReadWrite), loc);
            set_badge_state(&batt_b, bk, &bt);
            batt_b.set_visible(true);

            let dpi_val = status.dpi.x.clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            dpi_s.set(dpi_val);
            sup.set(true);
            spin_w.set_value(f64::from(dpi_val));
            for (p, b) in dpi_btns.borrow().iter() {
                set_pill_active(b, *p == dpi_val);
            }
            if let Ok(rate) = PollingRate::from_hz(status.polling_rate_hz) {
                poll_s.set(rate);
                for (r, b) in poll_bs.borrow().iter() {
                    set_pill_active(b, *r == rate);
                }
            }
            let sleep_val = status
                .idle_sleep_seconds
                .clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            sleep_s.set(sleep_val);
            sl_adj.set_value(f64::from(sleep_val));
            sl_ro.set_text(&format_idle_sleep_label(sleep_val, loc));
            sup.set(false);
        })
    };

    let trigger_razer_read: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&razer_dev_path);
        let apply_ui = Rc::clone(&apply_mouse_status_to_ui);
        let read_b = read_razer_btn.clone();
        let apply_b = apply_razer_btn.clone();
        let fb_lbl = razer_feedback.clone();
        let rz_acc_t = Rc::clone(&razer_access);
        Rc::new(move |show_toast: bool| {
            if rt.read_only_mode {
                return;
            }
            let cached_path = path_ref.borrow().clone();
            read_b.set_sensitive(false);
            apply_b.set_sensitive(false);

            let read_done = read_b.clone();
            let apply_done = apply_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            let apply_ui_done = Rc::clone(&apply_ui);
            let rz_acc_done = Rc::clone(&rz_acc_t);
            let ro_done = rt.read_only_mode;

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || read_razer_status_blocking(cached_path))
                        .await
                        .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    let writable = !ro_done && rz_acc_done.get() == Some(AccessStatus::ReadWrite);
                    read_done.set_sensitive(writable);
                    apply_done.set_sensitive(writable);
                    match res {
                        Ok(status) => {
                            apply_ui_done(&status);
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已读取 Razer 鼠标状态：{} DPI · {} Hz · 电量 {}%。",
                                    status.dpi.x, status.polling_rate_hz, status.battery.percent
                                ),
                                UiLocale::EnUs => format!(
                                    "Loaded Razer mouse status: {} DPI · {} Hz · {}% battery.",
                                    status.dpi.x, status.polling_rate_hz, status.battery.percent
                                ),
                            };
                            fb_done.set_text(&msg);
                            if show_toast {
                                coord_done.toast(&msg);
                            }
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            if show_toast {
                                coord_done.toast(&msg);
                            }
                        }
                    }
                },
            );
        })
    };

    {
        let read_fn = Rc::clone(&trigger_razer_read);
        read_razer_btn.connect_clicked(move |_| {
            read_fn(true);
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(&razer_dev_path);
        let d_state = Rc::clone(&razer_dpi);
        let p_state = Rc::clone(&razer_polling);
        let s_state = Rc::clone(&razer_sleep);
        let batt_b = razer_batt_badge.clone();
        let read_b = read_razer_btn.clone();
        let fb_lbl = razer_feedback;
        let spin_apply = dpi_spin;
        let rz_acc_c = Rc::clone(&razer_access);

        apply_razer_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || rz_acc_c.get() != Some(AccessStatus::ReadWrite) {
                return;
            }
            spin_apply.update();
            let dpi_val = (spin_apply.value_as_int().clamp(i32::from(RAZER_MIN_DPI), i32::from(RAZER_MAX_DPI)) as u16)
                .clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            d_state.set(dpi_val);
            let poll_val = p_state.get();
            let sleep_val = s_state.get().clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            let cached_path = path_ref.borrow().clone();

            btn.set_sensitive(false);
            read_b.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在写入 Razer 鼠标板载参数…",
                "Applying Razer mouse onboard settings…",
            ));

            let btn_done = btn.clone();
            let read_done = read_b.clone();
            let batt_done = batt_b.clone();
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            let rz_acc_done = Rc::clone(&rz_acc_c);
            let ro_done = rt.read_only_mode;

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_razer_settings_blocking(cached_path, dpi_val, poll_val, sleep_val)
                    })
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    let writable = !ro_done && rz_acc_done.get() == Some(AccessStatus::ReadWrite);
                    btn_done.set_sensitive(writable);
                    read_done.set_sensitive(writable);
                    match res {
                        Ok(summary) => {
                            if let Some(batt) = summary.battery {
                                let (bk, bt) = format_razer_battery_badge(
                                    Some(batt),
                                    Some(AccessStatus::ReadWrite),
                                    loc,
                                );
                                set_badge_state(&batt_done, bk, &bt);
                                batt_done.set_visible(true);
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已应用 Razer 鼠标设置：{} DPI · {} Hz · 休眠 {}s。",
                                    summary.dpi.x,
                                    summary.polling_rate.as_hz(),
                                    summary.idle_sleep_seconds
                                ),
                                UiLocale::EnUs => format!(
                                    "Applied Razer mouse settings: {} DPI · {} Hz · {}s idle sleep.",
                                    summary.dpi.x,
                                    summary.polling_rate.as_hz(),
                                    summary.idle_sleep_seconds
                                ),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    type ProbeUiApplier = Rc<dyn Fn(&[HidrawDeviceInfo], bool)>;
    let apply_probe_to_ui: ProbeUiApplier = {
        let sum_b = summary_badge;
        let ene_b = ene_status_badge;
        let rz_b = razer_status_badge;
        let batt_b = razer_batt_badge;
        let udev_h = razer_udev_hint;
        let ene_section = ene_box;
        let rz_section = razer_box;
        let empty_section = empty_hw_box;
        let ene_p = Rc::clone(&ene_dev_path);
        let ene_acc_u = Rc::clone(&ene_access);
        let rz_p = Rc::clone(&razer_dev_path);
        let rz_acc = Rc::clone(&razer_access);
        let sync_ene_w = sync_theme_btn;
        let apply_ene_w = apply_ene_btn;
        let read_rz_w = read_razer_btn;
        let apply_rz_w = apply_razer_btn;
        let udev_btn_w = install_udev_btn.clone();
        let read_fn = Rc::clone(&trigger_razer_read);
        let ro_mode = runtime.read_only_mode;
        Rc::new(move |devices: &[HidrawDeviceInfo], auto_read_battery: bool| {
            let (sk, st) = format_rgb_summary_badge(Some(devices), loc);
            set_badge_state(&sum_b, sk, &st);

            let ene = select_ene_argb_device(devices);
            *ene_p.borrow_mut() = ene.map(|d| d.dev_path.clone());
            let e_acc = ene.map(|d| d.permissions.status);
            ene_acc_u.set(e_acc);
            let ene_writable = !ro_mode && e_acc == Some(AccessStatus::ReadWrite);
            sync_ene_w.set_sensitive(ene_writable);
            apply_ene_w.set_sensitive(ene_writable);
            let (ek, et, etip) = format_ene_status_badge(ene, loc);
            set_badge_state(&ene_b, ek, &et);
            ene_b.set_tooltip_text(Some(&etip));
            ene_section.set_visible(ene.is_some());

            let razer = select_razer_control_device(devices);
            *rz_p.borrow_mut() = razer.map(|d| d.dev_path.clone());
            let acc = razer.map(|d| d.permissions.status);
            rz_acc.set(acc);
            let rz_writable = !ro_mode && acc == Some(AccessStatus::ReadWrite);
            read_rz_w.set_sensitive(rz_writable);
            apply_rz_w.set_sensitive(rz_writable);
            let (rk, rt_txt, rtip) = format_razer_status_badge(razer, loc);
            set_badge_state(&rz_b, rk, &rt_txt);
            rz_b.set_tooltip_text(Some(&rtip));
            rz_section.set_visible(razer.is_some());
            empty_section.set_visible(ene.is_none() && razer.is_none());

            udev_btn_w.set_visible(needs_udev_rule(e_acc, acc));
            udev_btn_w.set_sensitive(!ro_mode);
            udev_h.set_visible(matches!(
                acc,
                Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
            ));
            let (bk, bt) = format_razer_battery_badge(None, acc, loc);
            set_badge_state(&batt_b, bk, &bt);
            batt_b.set_visible(razer.is_some());

            if auto_read_battery && rz_writable {
                read_fn(false);
            }
        })
    };

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apply_probe = Rc::clone(&apply_probe_to_ui);
        install_udev_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let heading = tr(loc, "安装外设 udev 权限规则", "Install Peripheral udev Rule");
            let body = tr(
                loc,
                "通过 Polkit 写入 /etc/udev/rules.d/65-selandia-rgb.rules 并重新加载 udev，使当前登录用户可直接控制主板 ARGB 与 Razer 鼠标。",
                "Authorize via Polkit to write /etc/udev/rules.d/65-selandia-rgb.rules and reload udev so your user can control ARGB lighting and Razer mouse settings directly.",
            );
            let accept = tr(loc, "授权并安装", "Authorize & Install");
            let btn_c = btn.clone();
            let rt_c = rt.clone();
            let coord_cf = coord_c.clone();
            let apply_cf = Rc::clone(&apply_probe);
            confirm_action(Some(btn), heading, body, accept, move || {
                btn_c.set_sensitive(false);
                let btn_done = btn_c.clone();
                let rt_done = rt_c.clone();
                let coord_done = coord_cf.clone();
                let apply_done = Rc::clone(&apply_cf);
                coord_cf.spawn_scoped(
                    &rt_c,
                    async move {
                        let res = tokio::task::spawn_blocking(
                            selandia_sys::hardware_control::install_rgb_udev_rule,
                        )
                        .await
                        .map_err(|e| selandia_sys::SystemOpsError::CommandFailed(e.to_string()))?;
                        res?;
                        let devices = tokio::task::spawn_blocking(probe_hidraw_devices)
                            .await
                            .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                            .map_err(|e| selandia_sys::SystemOpsError::CommandFailed(e.to_string()))?;
                        Ok::<_, selandia_sys::SystemOpsError>(devices)
                    },
                    move |res| {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                        match res {
                            Ok(devices) => {
                                apply_done(&devices, true);
                                coord_done.toast(tr(
                                    loc,
                                    "已安装 65-selandia-rgb.rules 并重载 udev，外设控制已解锁。",
                                    "Installed 65-selandia-rgb.rules and reloaded udev; peripheral controls unlocked.",
                                ));
                            }
                            Err(selandia_sys::SystemOpsError::PermissionDenied(_)) => {
                                coord_done.toast(tr(
                                    loc,
                                    "已取消系统授权，权限规则未更改。",
                                    "Authorization cancelled; udev rules unchanged.",
                                ));
                            }
                            Err(err) => {
                                coord_done.toast(&match loc {
                                    UiLocale::ZhCn => format!("安装 udev 权限规则失败：{err}"),
                                    UiLocale::EnUs => format!("Failed installing udev rule: {err}"),
                                });
                            }
                        }
                    },
                );
            });
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apply_probe = Rc::clone(&apply_probe_to_ui);
        rescan_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let apply_done = Rc::clone(&apply_probe);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_hidraw_devices)
                        .await
                        .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(devices) => {
                            apply_done(&devices, true);
                            coord_done.toast(tr(
                                loc,
                                "已重新扫描硬件灯效与外设状态。",
                                "Rescanned hardware lighting and peripheral devices.",
                            ));
                        }
                        Err(err) => {
                            coord_done.toast(&format_rgb_error_copy(&err, loc));
                        }
                    }
                },
            );
        });
    }

    if initial.hidraw_devices.is_none() {
        let apply_done = Rc::clone(&apply_probe_to_ui);
        let coord_probe = coord.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_hidraw_devices)
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
            },
            move |res| match res {
                Ok(devices) => apply_done(&devices, true),
                Err(err) => coord_probe.toast(&format_rgb_error_copy(&err, loc)),
            },
        );
    } else if !runtime.read_only_mode && razer_access.get() == Some(AccessStatus::ReadWrite) {
        trigger_razer_read(false);
    }

    rgb_card
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn extended_mime_role_copy_passes_single_language_validation() {
        for loc in UiLocale::ALL {
            for role in ExtendedMimeRole::ALL {
                let (title, sub, _icon) = extended_mime_role_copy(role, loc);
                assert_eq!(validate_single_language_copy(loc, title), Ok(()));
                assert_eq!(validate_single_language_copy(loc, sub), Ok(()));
            }
        }
    }

    #[test]
    fn hardware_rgb_badges_errors_and_device_selection_obey_single_language_copy() {
        let mk_dev = |name: &str,
                      driver: KnownDriver,
                      is_ctrl: bool,
                      status: AccessStatus|
         -> HidrawDeviceInfo {
            HidrawDeviceInfo {
                hidraw_name: name.into(),
                dev_path: PathBuf::from(format!("/dev/{name}")),
                sysfs_path: PathBuf::from(format!("/sys/class/hidraw/{name}")),
                bus_type: 3,
                vendor_id: 0,
                product_id: 0,
                vid_pid: "0000:0000".into(),
                kernel_driver: Some("hid-generic".into()),
                hid_name: None,
                hid_phys: None,
                hid_uniq: None,
                modalias: None,
                usb_manufacturer: None,
                usb_product: None,
                interface_number: Some(0),
                interface_class: None,
                interface_subclass: None,
                interface_protocol: None,
                permissions: selandia_rgb::DevicePermissions {
                    mode_octal: Some("0600".into()),
                    has_posix_acl: status == AccessStatus::ReadWrite,
                    readable: status != AccessStatus::RootOnlyNeedsUdev
                        && status != AccessStatus::MissingNode,
                    writable: status == AccessStatus::ReadWrite,
                    status,
                },
                ioctl_info: None,
                report_descriptor: None,
                driver,
                is_control_interface: is_ctrl,
                notes: None,
            }
        };

        let ene_rw = mk_dev("hidraw5", KnownDriver::EneMsArgb, true, AccessStatus::ReadWrite);
        let ene_udev = mk_dev(
            "hidraw5",
            KnownDriver::EneMsArgb,
            true,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_aux = mk_dev(
            "hidraw8",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            false,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_udev = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::RootOnlyNeedsUdev,
        );
        let razer_rw = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::ReadWrite,
        );
        let razer_ro = mk_dev(
            "hidraw7",
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            true,
            AccessStatus::ReadOnly,
        );
        let maxsun = mk_dev(
            "hidraw3",
            KnownDriver::MaxsunCompanionHid,
            false,
            AccessStatus::RootOnlyNeedsUdev,
        );

        let probed = vec![maxsun, ene_rw.clone(), razer_aux, razer_udev.clone()];
        assert_eq!(
            select_ene_argb_device(&probed).map(|d| d.hidraw_name.as_str()),
            Some("hidraw5")
        );
        assert_eq!(
            select_razer_control_device(&probed).map(|d| d.hidraw_name.as_str()),
            Some("hidraw7")
        );

        let sample_errors = [
            RgbError::PermissionDenied {
                path: PathBuf::from("/dev/hidraw7"),
            },
            RgbError::DeviceNotFound("missing".into()),
            RgbError::RazerBusy { attempts: 5 },
            RgbError::Timeout { timeout_ms: 500 },
            RgbError::UnsupportedPollingRate(250),
            RgbError::Cli("join error".into()),
        ];

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };

            for devs_opt in [None, Some(probed.as_slice()), Some(&[][..])] {
                let (_k, txt) = format_rgb_summary_badge(devs_opt, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            for ene_opt in [Some(&ene_rw), Some(&ene_udev), None] {
                let (_k, txt, tip) = format_ene_status_badge(ene_opt, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &tip), Ok(()));
            }
            for rz_opt in [Some(&razer_rw), Some(&razer_udev), Some(&razer_ro), None] {
                let (k, txt, tip) = format_razer_status_badge(rz_opt, loc);
                if matches!(
                    rz_opt.map(|d| d.permissions.status),
                    Some(AccessStatus::RootOnlyNeedsUdev)
                ) {
                    assert_eq!(k, BadgeKind::Warn);
                    assert!(txt.contains("65-selandia-rgb.rules"));
                }
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &tip), Ok(()));
            }
            for (batt, acc) in [
                (
                    Some(BatteryStatus {
                        raw_level: 210,
                        percent: 82,
                        charging: true,
                    }),
                    Some(AccessStatus::ReadWrite),
                ),
                (
                    Some(BatteryStatus {
                        raw_level: 20,
                        percent: 8,
                        charging: false,
                    }),
                    Some(AccessStatus::ReadWrite),
                ),
                (None, Some(AccessStatus::RootOnlyNeedsUdev)),
                (None, Some(AccessStatus::ReadWrite)),
                (None, None),
            ] {
                let (_k, txt) = format_razer_battery_badge(batt, acc, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            assert_eq!(
                selandia_design::validate_single_language_copy(d_loc, razer_udev_permission_hint(loc)),
                Ok(())
            );
            for secs in [60, 150, 300, 900] {
                let txt = format_idle_sleep_label(secs, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
            for mode in [RgbMode::Static, RgbMode::Breath, RgbMode::Off] {
                let txt = format_rgb_mode_label(mode, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, txt), Ok(()));
            }
            for err in &sample_errors {
                let txt = format_rgb_error_copy(err, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, &txt), Ok(()));
            }
        }
    }
}
