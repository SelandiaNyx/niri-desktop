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
use niridesk_sys::CuratedAppCategory;

use super::filters::{
    filter_curated_apps, format_store_filter_summary, format_store_installed_badge,
};
use super::tile_build::build_curated_app_tile;
use crate::domains::packages_security::search_rows::Rendered;
use crate::domains::packages_security::shared::{
    AppControlShared, DomainSyncHooks, set_flow_children_unfocusable,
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
            "按分类查找应用。安装或卸载前可查看将受影响的软件包，社区软件由本机助手处理。",
            "Browse by category and review affected packages before installing or removing apps. Community builds use your local helper.",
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

            if rt_c.gallery {
                badge_w.set_text(tr(loc, "演示预览", "Demo preview"));
                sum_w.set_text(tr(
                    loc,
                    "演示时不读取本机已安装的软件。",
                    "The demo does not read installed software.",
                ));
                flow_w.set_visible(false);
                empty_w.set_visible(false);
                return;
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
            sum_w.set_text(&format_store_filter_summary(filtered.len(), total_all, loc));

            if filtered.is_empty() {
                flow_w.set_visible(false);
                empty_w.set_visible(true);
                return;
            }
            empty_w.set_visible(false);
            flow_w.set_visible(true);

            for entry in filtered {
                let tile = build_curated_app_tile(entry, &rt_c, &coord_c, &shared_c, &hooks_c, loc);
                flow_w.insert(&tile, -1);
            }
            set_flow_children_unfocusable(&flow_w);
        })
    };

    let rendered = Rendered::default();
    let render_store: Rc<dyn Fn()> = {
        let (entry, tiles, done) = (
            search_entry.downgrade(),
            tiles_flow.downgrade(),
            rendered.clone(),
        );
        Rc::new(move || {
            if let (Some(entry), Some(tiles)) = (entry.upgrade(), tiles.upgrade()) {
                let text = entry.text();
                render_store();
                done.complete(text, &entry, &tiles);
            }
        })
    };
    DomainSyncHooks::bind_renderer(&hooks.refresh_store_ui, &render_store);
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

    // An earlier Manage lookup must not reopen an old tile after editing,
    // even if the asynchronous answer wins the race against GTK's delay.
    let scans = shared.scans.clone();
    rendered.bind(&search_entry, &tiles_flow, render_store, move || {
        scans.begin_store_lookup();
    });

    super::super::catalog_sync::wire_refresh(&refresh_btn, runtime, coord, shared, hooks, loc);

    store_card
}
