//! Compact CPU presets for Software. Derive choices from the actual online
//! topology. Saving a preset never changes a running process implicitly.
//! The same record and normalization are used by Gaming's full core selector.

use std::{cell::RefCell, rc::Rc};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{CpuTopologyInfo, app_preferences::AppPreference};

use super::super::super::shared::set_flow_children_unfocusable;
use super::super::helpers::{
    build_cpu_presets_for_topology, cpu_preset_label, format_compact_cpu_pin_badge,
    matching_cpu_preset,
};
use crate::domains::app_controls::{Controls, cpu_editor::waydroid, normalize_cpu_binding};
use crate::domains::{make_pill_button, set_pill_active};

pub(super) fn build_cpu_section(
    controls: &Rc<Controls>,
    topology: &Rc<RefCell<CpuTopologyInfo>>,
) -> gtk4::Box {
    let Some(target) = waydroid::for_app(&controls.app) else {
        return launcher_section(controls, topology);
    };
    // Keep legacy desktop launch preferences accessible, but do not present
    // the short-lived launcher process as the Android app itself.
    let loc = controls.loc;
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-inset");
    card.append(&waydroid::button(&controls.rt, loc, target, false));
    let launcher = gtk4::Expander::new(Some(tr(loc, "启动器偏好", "Launcher preferences")));
    launcher.set_child(Some(&launcher_section(controls, topology)));
    card.append(&launcher);
    card
}

fn launcher_section(controls: &Rc<Controls>, topology: &Rc<RefCell<CpuTopologyInfo>>) -> gtk4::Box {
    let loc = controls.loc;
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-inset");
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let title = gtk4::Label::new(Some(tr(loc, "核心绑定", "CPU affinity")));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Start);
    title.set_hexpand(true);
    header.append(&title);
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-tabular");
    let topo = topology.clone();
    controls.bind(&badge, move |badge, record| {
        let cpus = record.cpu();
        if cpus.is_empty() {
            badge.set_label(tr(loc, "自动调度", "Auto"));
            badge.remove_css_class("nd-badge-accent");
        } else {
            badge.set_label(&format_compact_cpu_pin_badge(&cpus, &topo.borrow(), loc));
            badge.add_css_class("nd-badge-accent");
        }
    });
    header.append(&badge);
    let edit = make_pill_button(tr(loc, "自定义", "Customize"), false);
    controls.enable_when_idle(&edit);
    let detail = controls.clone();
    let topo = topology.clone();
    edit.connect_clicked(move |anchor| {
        let snapshot = Rc::new(topo.borrow().clone());
        detail.present(
            anchor,
            tr(loc, "核心绑定", "CPU affinity"),
            |local, dialog| {
                crate::domains::app_controls::cpu_editor::build_cpu_editor(local, &snapshot, dialog)
            },
        );
    });
    header.append(&edit);
    card.append(&header);
    let flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    for (kind, ids) in build_cpu_presets_for_topology(&topology.borrow()) {
        let button = make_pill_button(cpu_preset_label(kind, loc), false);
        let topo = topology.clone();
        let readonly = controls.rt.read_only_mode;
        controls.bind(&button, move |button, record| {
            set_pill_active(
                button,
                matching_cpu_preset(Some(&record.cpu()), &topo.borrow()) == Some(kind),
            );
            button.set_sensitive(!readonly && !record.busy());
        });
        let topo = topology.clone();
        let controls = controls.clone();
        button.connect_clicked(move |_| {
            let target = normalize_cpu_binding(ids.clone(), &topo.borrow().all_online_ids);
            controls.save(AppPreference::Cpu(target.unwrap_or_default()));
        });
        flow.insert(&button, -1);
    }
    set_flow_children_unfocusable(&flow);
    card.append(&flow);
    card
}
