//! Searchable Waydroid Android apps launcher section embedded inside `"pkg-live-containers"`.
//!
//! - **What this file owns**: `build_render_waydroid_ui` — renders session status badge,
//!   app count badge, filter `SearchEntry`, 2-column app flow grid, and detached `launch_waydroid_app`.
//! - **Explicitly does NOT touch**: Docker/Podman container rows (`live_containers_card.rs`) or
//!   Waydroid daemon Polkit start/stop (`virt_overview_card.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemOpsError, WaydroidAppsReport, launch_waydroid_app};

use super::super::shared::{AppControlShared, set_flow_children_unfocusable};
use crate::domains::app_controls::cpu_editor::waydroid;
use crate::domains::{
    BadgeKind, DomainCoordinator, app_icon_widget, clear_box_children, configure_ellipsize,
    make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;
use niridesk_sys::waydroid_cpu::Target;

use super::helpers::{filter_waydroid_apps, format_waydroid_count_badge, sanitize_single_line};

const MAX_WAYDROID_NAME_CHARS: usize = 128;
const MAX_WAYDROID_PKG_CHARS: usize = 160;
const MAX_WAYDROID_ERR_CHARS: usize = 240;

// Single internal call site (`live_containers_card::mod`); captures 8 distinct runtime/state/widget handles in the renderer closure.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_render_waydroid_ui(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    waydroid_state: &Rc<RefCell<WaydroidAppsReport>>,
    probed_once: &Rc<Cell<bool>>,
    waydroid_query: &Rc<RefCell<String>>,
    waydroid_section: &gtk4::Box,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt_c = runtime.clone();
    let coord_c = coord.clone();
    let idx_ref = Rc::clone(&shared.app_index);
    let wd_ref = Rc::clone(waydroid_state);
    let probed_ref = Rc::clone(probed_once);
    let q_ref = Rc::clone(waydroid_query);
    let host = waydroid_section.downgrade();

    Rc::new(move || {
        let Some(host) = host.upgrade() else {
            return;
        };
        clear_box_children(&host);
        let wd = wd_ref.borrow().clone();
        if !wd.waydroid_installed {
            return;
        }
        let probed = probed_ref.get();

        let waydroid_fallback_icon = idx_ref.borrow().resolve_icon_for_package("waydroid");

        let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let title_lbl = gtk4::Label::new(Some(tr(
            loc,
            "Waydroid Android 应用启动器",
            "Waydroid Android Apps Launcher",
        )));
        title_lbl.add_css_class("nd-section-title");
        title_lbl.set_halign(gtk4::Align::Start);
        title_lbl.set_hexpand(true);
        hdr_row.append(&title_lbl);

        let sess_badge = gtk4::Label::new(None);
        if !probed {
            set_badge_state(
                &sess_badge,
                BadgeKind::Neutral,
                tr(loc, "探测中…", "Probing…"),
            );
        } else if wd.session_status.session_running {
            set_badge_state(
                &sess_badge,
                BadgeKind::Ok,
                tr(loc, "会话运行中", "Session Running"),
            );
        } else {
            set_badge_state(
                &sess_badge,
                BadgeKind::Neutral,
                tr(loc, "会话已停止", "Session Stopped"),
            );
        }
        hdr_row.append(&sess_badge);

        let app_count_badge =
            gtk4::Label::new(Some(&format_waydroid_count_badge(wd.apps.len(), loc)));
        app_count_badge.add_css_class("nd-badge");
        app_count_badge.add_css_class("nd-tabular");
        hdr_row.append(&app_count_badge);
        host.append(&hdr_row);

        if !probed && !rt_c.read_only_mode {
            let note = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
            note.add_css_class("nd-inset");
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "正在后台探测 Waydroid 会话与已安装 Android 应用…",
                "Probing Waydroid session and Android apps in the background...",
            )));
            lbl.add_css_class("nd-caption");
            lbl.set_halign(gtk4::Align::Start);
            note.append(&lbl);
            host.append(&note);
            return;
        }

        if !wd.session_status.session_running {
            let note = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
            note.add_css_class("nd-inset");
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "Waydroid Android 会话当前未运行；启动会话并点击刷新即可浏览与启动已安装安卓应用。",
                "Waydroid session is stopped; start a Waydroid session and refresh to browse and launch Android apps.",
            )));
            lbl.add_css_class("nd-caption");
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_wrap(true);
            lbl.set_xalign(0.0);
            note.append(&lbl);
            host.append(&note);
            return;
        }

        // The container can be scheduled even before the first app starts.
        // Keep its scope visibly separate from the individual application tiles.
        let live = waydroid::button(&rt_c, loc, Target::Container, false);
        live.set_halign(gtk4::Align::Start);
        host.append(&live);

        if wd.apps.is_empty() {
            let note = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
            note.add_css_class("nd-inset");
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "Waydroid 会话已运行，暂未检测到已安装的 Android 应用。",
                "Waydroid session is running with no installed Android apps found.",
            )));
            lbl.add_css_class("nd-caption");
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_wrap(true);
            note.append(&lbl);
            host.append(&note);
            return;
        }

        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text(tr(
                loc,
                "搜索 Waydroid 应用名称或包名…",
                "Filter Waydroid apps by name or package...",
            ))
            .text(q_ref.borrow().as_str())
            .hexpand(true)
            .build();
        host.append(&search_entry);

        let flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(8)
            .row_spacing(8)
            .homogeneous(true)
            .hexpand(true)
            .valign(gtk4::Align::Start)
            .build();

        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(200)
            .max_content_height(360)
            .propagate_natural_height(true)
            .hexpand(true)
            .child(&flow)
            .build();
        host.append(&scroller);

        let populate_wd_flow: Rc<dyn Fn()> = {
            let wd_inner = Rc::clone(&wd_ref);
            let q_inner = Rc::clone(&q_ref);
            let flow_w = flow.downgrade();
            let rt_w = rt_c.clone();
            let coord_w = coord_c.clone();
            let fb_icon = waydroid_fallback_icon.clone();

            Rc::new(move || {
                let Some(flow_w) = flow_w.upgrade() else {
                    return;
                };
                while let Some(c) = flow_w.first_child() {
                    flow_w.remove(&c);
                }
                let report = wd_inner.borrow();
                let q = q_inner.borrow();
                let matches = filter_waydroid_apps(&report.apps, &q);
                if matches.is_empty() {
                    let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                    empty_box.add_css_class("nd-inset");
                    let lbl = gtk4::Label::new(Some(tr(
                        loc,
                        "未找到匹配的 Waydroid 应用。",
                        "No matching Waydroid apps found.",
                    )));
                    lbl.add_css_class("nd-caption");
                    lbl.set_halign(gtk4::Align::Start);
                    empty_box.append(&lbl);
                    flow_w.insert(&empty_box, -1);
                    set_flow_children_unfocusable(&flow_w);
                    return;
                }

                for app in matches {
                    let tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    tile.add_css_class("nd-tile");

                    let icon_path_str = app.icon_path.as_deref().and_then(|p| p.to_str());
                    let ic = app_icon_widget(icon_path_str, &fb_icon, 24);
                    tile.append(&ic);

                    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                    col.add_css_class("nd-user-content");
                    col.set_hexpand(true);

                    let display_name = sanitize_single_line(&app.name, MAX_WAYDROID_NAME_CHARS);
                    let display_pkg =
                        sanitize_single_line(&app.package_name, MAX_WAYDROID_PKG_CHARS);
                    let title_text = if display_name.is_empty() {
                        display_pkg.as_str()
                    } else {
                        display_name.as_str()
                    };

                    let n_lbl = gtk4::Label::new(Some(title_text));
                    n_lbl.add_css_class("nd-row-title");
                    n_lbl.add_css_class("nd-user-content");
                    n_lbl.set_halign(gtk4::Align::Start);
                    if !title_text.is_empty() {
                        n_lbl.set_tooltip_text(Some(title_text));
                    }
                    configure_ellipsize(&n_lbl, 24);

                    let p_lbl = gtk4::Label::new(Some(&display_pkg));
                    p_lbl.add_css_class("nd-caption");
                    p_lbl.add_css_class("nd-user-content");
                    p_lbl.set_halign(gtk4::Align::Start);
                    if !display_pkg.is_empty() {
                        p_lbl.set_tooltip_text(Some(&display_pkg));
                    }
                    configure_ellipsize(&p_lbl, 30);

                    col.append(&n_lbl);
                    col.append(&p_lbl);
                    tile.append(&col);

                    if let Ok(target) = Target::package(&app.package_name) {
                        tile.append(&waydroid::button(&rt_w, loc, target, true));
                    }
                    let launch_btn = make_pill_button(tr(loc, "启动", "Launch"), false);
                    if rt_w.read_only_mode {
                        launch_btn.set_sensitive(false);
                        launch_btn.set_tooltip_text(Some(tr(
                            loc,
                            "只读预览模式",
                            "Read-only preview",
                        )));
                    } else {
                        // Keep raw package_name strictly for CLI launch; sanitize display text for toasts.
                        let pkg = app.package_name.clone();
                        let name_done = title_text.to_string();
                        let rt_l = rt_w.clone();
                        let coord_l = coord_w.clone();
                        launch_btn.connect_clicked(move |btn| {
                            if rt_l.read_only_mode {
                                return;
                            }
                            btn.set_sensitive(false);
                            let btn_done = btn.downgrade();
                            let pkg_bg = pkg.clone();
                            let name_toast = name_done.clone();
                            let coord_done = coord_l.clone();
                            coord_l.spawn_scoped(
                                &rt_l,
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        launch_waydroid_app(&pkg_bg)
                                    })
                                    .await
                                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                                },
                                move |res| {
                                    if let Some(b) = btn_done.upgrade() {
                                        b.set_sensitive(true);
                                    }
                                    match res {
                                        Ok(_) => {
                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("已启动 Waydroid 应用：{name_toast}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Launched {name_toast}")
                                                }
                                            };
                                            coord_done.toast(&msg);
                                        }
                                        Err(err) => {
                                            let err_txt = sanitize_single_line(
                                                &err.to_string(),
                                                MAX_WAYDROID_ERR_CHARS,
                                            );
                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("启动失败：{err_txt}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Launch failed: {err_txt}")
                                                }
                                            };
                                            coord_done.toast(&msg);
                                        }
                                    }
                                },
                            );
                        });
                    }

                    tile.append(&launch_btn);
                    flow_w.insert(&tile, -1);
                }
                set_flow_children_unfocusable(&flow_w);
            })
        };

        populate_wd_flow();

        {
            let q_s = Rc::clone(&q_ref);
            let pop_fn = Rc::clone(&populate_wd_flow);
            search_entry.connect_search_changed(move |entry| {
                *q_s.borrow_mut() = entry.text().to_string();
                pop_fn();
            });
        }
    })
}
