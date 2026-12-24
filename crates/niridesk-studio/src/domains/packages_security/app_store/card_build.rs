//! Outer card builder for Sub-tab 1 (`"pkg-app-store"`).
//!
//! # Responsibilities
//! - Builds the section card header, installed badge, refresh button, category pill filter bar,
//!   debounced search entry, responsive tile grid, and empty state.
//!
//! # Safety & Invariants
//! - Category button list stores `glib::WeakRef<gtk4::Button>` to break the 7-way strong cycle.
//! - Refresh async callback captures only `btn.downgrade()` so closing the tab drops widgets cleanly.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CuratedAppCategory, probe_curated_app_store};

use super::filters::{
    filter_curated_apps, format_store_filter_summary, format_store_installed_badge,
};
use super::tile_build::build_curated_app_tile;
use crate::domains::packages_security::shared::{
    AppControlShared, DomainSyncHooks, connect_debounced_search, set_flow_children_unfocusable,
};
use crate::domains::{
    DomainCoordinator, build_empty_state, build_section_card, build_tile_grid, make_pill_button,
    set_pill_active,
};
use crate::runtime::StudioRuntime;

type CategoryFilterButtons =
    Rc<RefCell<Vec<(Option<CuratedAppCategory>, glib::WeakRef<gtk4::Button>)>>>;

pub(in crate::domains::packages_security) fn build_app_store_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (store_card, store_actions, store_body) = build_section_card(
        tr(loc, "精选软件商店", "Curated App Store"),
        Some(tr(
            loc,
            "严选日常高频开源与主流桌面软件，直接展示原始软件名，支持按分类检索并通过 Polkit 或 AUR 助手一键安装卸载。",
            "Hand-picked mainstream desktop software using original app names, with instant category filtering and one-click Polkit or AUR install/removal.",
        )),
    );

    let installed_badge = gtk4::Label::new(None);
    installed_badge.add_css_class("nd-badge");
    installed_badge.add_css_class("nd-badge-accent");
    installed_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新扫描本地 pacman 软件包安装状态",
        "Rescan local pacman package installation status",
    )));

    store_actions.append(&installed_badge);
    store_actions.append(&refresh_btn);

    // Top filter bar: category pills + instant search entry
    let active_cat: Rc<RefCell<Option<CuratedAppCategory>>> = Rc::new(RefCell::new(None));
    let cat_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(8)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let cat_btns: CategoryFilterButtons = Rc::new(RefCell::new(Vec::new()));
    let mut local_cat_btns: Vec<(Option<CuratedAppCategory>, gtk4::Button)> =
        Vec::with_capacity(1 + CuratedAppCategory::ALL.len());

    let all_btn = make_pill_button(tr(loc, "全部", "All"), true);
    cat_flow.insert(&all_btn, -1);
    cat_btns.borrow_mut().push((None, all_btn.downgrade()));
    local_cat_btns.push((None, all_btn));

    for cat in CuratedAppCategory::ALL {
        let btn = make_pill_button(cat.label(loc.is_zh()), false);
        cat_flow.insert(&btn, -1);
        cat_btns.borrow_mut().push((Some(cat), btn.downgrade()));
        local_cat_btns.push((Some(cat), btn));
    }
    set_flow_children_unfocusable(&cat_flow);
    store_body.append(&cat_flow);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索精选软件名称、软件包名或功能说明…",
            "Search curated apps by title, package name, or description...",
        ))
        .hexpand(true)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索精选软件",
        "Search curated apps",
    ))]);
    store_body.append(&search_entry);

    let summary_lbl = gtk4::Label::new(None);
    summary_lbl.add_css_class("nd-caption");
    summary_lbl.add_css_class("nd-tabular");
    summary_lbl.set_halign(gtk4::Align::Start);
    store_body.append(&summary_lbl);

    let tiles_flow = build_tile_grid(3);
    tiles_flow.set_min_children_per_line(2);
    tiles_flow.set_valign(gtk4::Align::Start);
    store_body.append(&tiles_flow);

    let empty_state = build_empty_state(
        "system-search-symbolic",
        tr(loc, "未找到匹配的精选软件", "No Matching Curated Apps"),
        tr(
            loc,
            "请尝试切换分类或清空搜索关键词。",
            "Try another category or clear your search term.",
        ),
    );
    empty_state.set_visible(false);
    store_body.append(&empty_state);

    let render_store: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let cat_c = Rc::clone(&active_cat);
        let search_w = search_entry.downgrade();
        let badge_w = installed_badge.downgrade();
        let sum_w = summary_lbl.downgrade();
        let flow_w = tiles_flow.downgrade();
        let empty_w = empty_state.downgrade();

        Rc::new(move || {
            let (Some(search_w), Some(badge_w), Some(sum_w), Some(flow_w), Some(empty_w)) = (
                search_w.upgrade(),
                badge_w.upgrade(),
                sum_w.upgrade(),
                flow_w.upgrade(),
                empty_w.upgrade(),
            ) else {
                return;
            };
            while let Some(child) = flow_w.first_child() {
                flow_w.remove(&child);
            }

            if !shared_c.curated_loaded.get() {
                badge_w.set_text(tr(loc, "扫描中…", "Scanning…"));
                sum_w.set_text(tr(
                    loc,
                    "正在后台扫描本地 pacman 数据库以核对精选软件安装状态…",
                    "Scanning local pacman database in the background...",
                ));
                flow_w.set_visible(false);
                empty_w.set_visible(false);
                return;
            }

            let entries = shared_c.curated_entries.borrow();
            let total_all = entries.len();
            let installed_all = entries.iter().filter(|e| e.installed).count();
            badge_w.set_text(&format_store_installed_badge(installed_all, total_all, loc));

            let selected_cat = *cat_c.borrow();
            let q = search_w.text();
            let filtered = filter_curated_apps(&entries, selected_cat, &q, loc);
            sum_w.set_text(&format_store_filter_summary(
                filtered.len(),
                total_all,
                loc,
            ));

            if filtered.is_empty() {
                flow_w.set_visible(false);
                empty_w.set_visible(true);
                return;
            }
            empty_w.set_visible(false);
            flow_w.set_visible(true);

            for entry in filtered {
                let tile =
                    build_curated_app_tile(entry, &rt_c, &coord_c, &shared_c, &hooks_c, loc);
                flow_w.insert(&tile, -1);
            }
            set_flow_children_unfocusable(&flow_w);
        })
    };

    *hooks.refresh_store_ui.borrow_mut() = Some(Rc::clone(&render_store));
    {
        let hook_slot = Rc::clone(&hooks.refresh_store_ui);
        store_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }
    render_store();

    for (target_cat, btn) in local_cat_btns {
        let cat_ref = Rc::clone(&active_cat);
        let btns_ref = Rc::clone(&cat_btns);
        let render_fn = Rc::clone(&render_store);
        btn.connect_clicked(move |_| {
            *cat_ref.borrow_mut() = target_cat;
            for (c, b_weak) in btns_ref.borrow().iter() {
                if let Some(b) = b_weak.upgrade() {
                    set_pill_active(&b, *c == target_cat);
                }
            }
            render_fn();
        });
    }

    {
        let render_fn = Rc::clone(&render_store);
        connect_debounced_search(&search_entry, 150, move || {
            render_fn();
        });
    }

    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let render_fn = Rc::clone(&render_store);
        refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_w = btn.downgrade();
            let shared_done = shared_c.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(probe_curated_app_store)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn_done) = btn_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(entries) => {
                            *shared_done.curated_entries.borrow_mut() = entries;
                            shared_done.curated_loaded.set(true);
                            render_done();
                            coord_done.toast(tr(
                                loc,
                                "已刷新精选软件安装状态。",
                                "Refreshed curated app store status.",
                            ));
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("刷新精选软件商店失败：{err}"),
                                UiLocale::EnUs => format!("Failed refreshing curated store: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    store_card
}
