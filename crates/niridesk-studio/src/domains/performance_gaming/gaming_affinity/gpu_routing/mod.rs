//! Per-app launch settings shared with Installed Applications. Keep a bounded
//! page of widgets and rank the entire catalog before paging. Re-indexing
//! should not create a second copy of saved settings or reset the filter.

mod app_row;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::CpuTopologyInfo;
use std::cell::Cell;
use std::rc::Rc;

use crate::domains::app_controls::cpu_editor::format_cpu_topology_badge;
use crate::domains::app_controls::{Controls, matching_apps, pagination::BrowserPager};
use crate::domains::packages_security::ApplicationHub;
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, make_pill_button,
    set_pill_active,
};
use crate::runtime::{StudioInitialData, StudioRuntime};
use app_row::build_app_routing_row;

/// Build Card `"perf-gpu-routing"` for Sub-Tab 3 (`"gaming"`).
pub fn build_gpu_routing_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    cpu_topo_rc: &Rc<CpuTopologyInfo>,
    loc: UiLocale,
) -> gtk4::Box {
    let (route_card, route_actions, route_body) = build_section_card(
        tr(
            loc,
            "应用启动配方、显卡路由与 CPU 核心绑定",
            "Per-App Launch Recipes, GPU Routing & CPU Affinity",
        ),
        Some(tr(
            loc,
            "选择下次启动时使用的显卡、核心和游戏工具。在「控制」中可切换窗口、应用核心设置或撤销修改。",
            "Choose a GPU, CPUs and tools for the next launch. Use Manage to switch windows, apply CPU settings or undo changes.",
        )),
    );

    let topo_badge_txt = format_cpu_topology_badge(cpu_topo_rc, loc);
    let topo_badge = gtk4::Label::new(Some(&topo_badge_txt));
    topo_badge.add_css_class("nd-badge");
    topo_badge.add_css_class("nd-badge-accent");
    topo_badge.add_css_class("nd-tabular");
    topo_badge.set_visible(!cpu_topo_rc.all_online_ids.is_empty());

    let route_badge = gtk4::Label::new(Some(tr(loc, "启动配方", "Launch Recipes")));
    route_badge.add_css_class("nd-badge");
    route_actions.append(&topo_badge);
    route_actions.append(&route_badge);

    let route_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "按应用名称、标识或关键词搜索…",
            "Search by application name, ID or keyword…",
        ))
        .search_delay(120)
        .hexpand(true)
        .build();
    route_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索桌面应用",
        "Filter desktop apps",
    ))]);
    route_body.append(&route_search);

    let customized_only = Rc::new(Cell::new(false));
    let filter_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let btn_all_apps = make_pill_button(tr(loc, "全部应用", "All Apps"), true);
    let btn_custom_apps = make_pill_button(tr(loc, "仅已配置配方", "Customized Only"), false);
    filter_row.append(&btn_all_apps);
    filter_row.append(&btn_custom_apps);
    route_body.append(&filter_row);

    let route_count_lbl = gtk4::Label::new(None);
    route_count_lbl.add_css_class("nd-caption");
    route_count_lbl.set_halign(gtk4::Align::Start);
    route_count_lbl.set_hexpand(true);
    let counts = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    counts.append(&route_count_lbl);
    route_body.append(&counts);

    let route_list_box = build_list();
    let route_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(260)
        .max_content_height(460)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&route_list_box)
        .build();
    route_body.append(&route_scroller);

    let hub = ApplicationHub::attach(runtime, initial, coord, &route_card);
    let scope = coord.clone();
    let pager = BrowserPager::new(&counts, &route_scroller, loc);
    let render: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let feedback = coord.feedback();
        let custom = customized_only.clone();
        let topo = cpu_topo_rc.clone();
        let search = route_search.downgrade();
        let list = route_list_box.downgrade();
        let count = route_count_lbl.downgrade();
        let pager = pager.clone();
        Rc::new(move || {
            let (Some(list), Some(search)) = (list.upgrade(), search.upgrade()) else {
                return;
            };
            clear_box_children(&list);
            let apps = rt.applications.apps.borrow();
            let matches = matching_apps(&apps, &search.text(), loc, |id| {
                !custom.get() || rt.applications.customized(id)
            });
            let n = matches.len();
            let range = pager.window(n);
            if let Some(label) = count.upgrade() {
                let first = range.start + usize::from(n != 0);
                let last = range.end;
                label.set_text(&match loc {
                    UiLocale::ZhCn => format!("显示 {first}–{last} 项，共匹配 {n} 款应用"),
                    UiLocale::EnUs => format!("Showing {first}–{last} of {n} matching apps"),
                });
            }
            if matches.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的已安装桌面应用。",
                    "No matching installed desktop applications found.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                list.append(&empty);
                return;
            }
            for app in &matches[range] {
                let controls = Controls::from_feedback(app, &rt, feedback.clone(), loc);
                list.append(&build_app_routing_row(
                    &controls,
                    &topo,
                    hub.tools(),
                    &hub.button(&controls, &scope),
                ));
            }
        })
    };
    pager.connect(&render);
    runtime.applications.catalog_changed.observe(&render);
    render();
    {
        let pager = pager.clone();
        let render = render.clone();
        route_search.connect_search_changed(move |_| {
            pager.jump(0);
            render();
        });
    }
    for (button, configured) in [(&btn_all_apps, false), (&btn_custom_apps, true)] {
        let all = btn_all_apps.downgrade();
        let saved = btn_custom_apps.downgrade();
        let custom = customized_only.clone();
        let pager = pager.clone();
        let render = render.clone();
        button.connect_clicked(move |_| {
            custom.set(configured);
            if let Some(button) = all.upgrade() {
                set_pill_active(&button, !configured);
            }
            if let Some(button) = saved.upgrade() {
                set_pill_active(&button, configured);
            }
            pager.jump(0);
            render();
        });
    }
    route_card
}
