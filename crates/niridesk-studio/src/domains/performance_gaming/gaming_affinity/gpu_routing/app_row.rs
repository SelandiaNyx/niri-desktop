//! Per-application routing row. GPU, CPU and launch settings are views of
//! one shared record. Core grids and window details are created on demand.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::CpuTopologyInfo;
use std::rc::Rc;

use crate::domains::app_controls::cpu_editor::{
    build_cpu_editor, format_cpu_binding_button_label, waydroid,
};
use crate::domains::app_controls::{LaunchTools, build_recipe_row};
use crate::domains::{app_controls::Controls, app_icon_widget, configure_ellipsize, set_pointer};

pub(super) fn build_app_routing_row(
    controls: &Rc<Controls>,
    topo: &Rc<CpuTopologyInfo>,
    tools: LaunchTools,
    manage: &gtk4::Button,
) -> gtk4::Box {
    let loc = controls.loc;
    let app = &controls.app;
    let desktop_id = app.desktop_id.clone();
    let card_row = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card_row.add_css_class("nd-row");

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 20);
    row.append(&icon_w);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    text_col.set_hexpand(true);
    let disp_title = app.localized_name(loc.as_code());
    let lbl = gtk4::Label::new(Some(disp_title));
    lbl.add_css_class("nd-row-title");
    lbl.add_css_class("nd-user-content");
    lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&lbl, 30);

    let id_lbl = gtk4::Label::new(Some(&desktop_id));
    id_lbl.add_css_class("nd-caption");
    id_lbl.add_css_class("nd-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 34);

    text_col.append(&lbl);
    text_col.append(&id_lbl);
    controls.help_on(&id_lbl);
    row.append(&text_col);

    row.append(&controls.gpu_flow(false));
    let cpu = if let Some(target) = waydroid::for_app(app) {
        waydroid::button(&controls.rt, loc, target, true)
    } else {
        launcher_button(controls, topo)
    };
    row.append(&cpu);
    card_row.append(&row);
    card_row.append(&build_recipe_row(controls, tools, Some(manage)));
    card_row
}

fn launcher_button(controls: &Rc<Controls>, topo: &Rc<CpuTopologyInfo>) -> gtk4::Button {
    let loc = controls.loc;
    let cpu = gtk4::Button::builder().valign(gtk4::Align::Center).build();
    cpu.add_css_class("nd-pill-btn");
    set_pointer(&cpu);
    controls.describe(
        &cpu,
        tr(
            loc,
            "选择下次启动时可用的处理器核心",
            "Choose which CPUs to use on the next launch",
        ),
    );
    controls.enable_when_idle(&cpu);
    {
        let topo = topo.clone();
        controls.bind(&cpu, move |button, record| {
            let cpus = record.cpu();
            button.set_label(&format_cpu_binding_button_label(Some(&cpus), &topo, loc));
            if cpus.is_empty() {
                button.remove_css_class("active");
            } else {
                button.add_css_class("active");
            }
        });
    }
    {
        let controls = controls.clone();
        let topo = topo.clone();
        cpu.connect_clicked(move |anchor| {
            controls.present(
                anchor,
                tr(loc, "核心绑定", "CPU affinity"),
                |controls, dialog| build_cpu_editor(controls, &topo, dialog),
            );
        });
    }
    cpu
}
