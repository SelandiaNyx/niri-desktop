//! Top-level builder for the categorized CPU core affinity dialog (`P-Cores`, `E-Cores`,
//! `Hyper-Threading`, and `Waydroid` LXC cpuset status notes).
//!
//! - **Owns**: assembling the editor widget tree, sanitizing untrusted header/Waydroid strings,
//!   spawning the non-blocking Waydroid live cpuset probe with a weak label reference, and wiring
//!   the save buttons to the shared launch settings transaction.
//! - **Does NOT own**: badge formatting (`formatters.rs`), selection state/core grids
//!   (`core_groups.rs`), or sanitization primitives (`sanitize.rs`).
//! - **Safety**: GTK main thread stays non-blocking (`spawn_scoped` + `spawn_blocking`); widget
//!   references in async callbacks and toggle state use `glib::WeakRef`.

use libadwaita::prelude::AdwDialogExt;
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuCoreClass, CpuTopologyInfo, LogicalCpuInfo, app_preferences::AppPreference,
    is_waydroid_container_desktop_id, read_waydroid_effective_cpuset,
    waydroid_subapp_android_package,
};

use super::core_groups::{CoreSelection, build_core_group, build_quick_presets_flow};
use super::formatters::{
    format_core_count_freq_badge, format_ht_group_badge, format_waydroid_container_note,
};
use super::sanitize::{
    CPU_APP_TITLE_MAX_CHARS, CPU_MODEL_MAX_CHARS, CPU_SET_DISPLAY_MAX_CHARS,
    initial_online_selection, sanitize_cpu_display_text,
};
use crate::domains::app_controls::{Controls, normalize_cpu_binding};
use crate::domains::{
    BadgeKind, app_icon_widget, configure_ellipsize, make_pill_button, set_pointer,
};

pub(in crate::domains) fn build_cpu_editor(
    controls: &Rc<Controls>,
    topo: &Rc<CpuTopologyInfo>,
    dialog: &libadwaita::Dialog,
) -> gtk4::Box {
    let loc = controls.loc;
    let app = &controls.app;

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(410, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);
    let app_title =
        sanitize_cpu_display_text(app.localized_name(loc.as_code()), CPU_APP_TITLE_MAX_CHARS);
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nd-nav-title");
    app_lbl.add_css_class("nd-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let model_name = sanitize_cpu_display_text(&topo.model_name, CPU_MODEL_MAX_CHARS);
    let model_lbl = gtk4::Label::new(Some(&model_name));
    model_lbl.add_css_class("nd-caption");
    model_lbl.add_css_class("nd-user-content");
    model_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&model_lbl, 38);
    title_col.append(&app_lbl);
    title_col.append(&model_lbl);
    head.append(&title_col);

    let sel_badge = gtk4::Label::new(None);
    sel_badge.add_css_class("nd-badge");
    sel_badge.add_css_class("nd-badge-accent");
    sel_badge.add_css_class("nd-tabular");
    sel_badge.set_valign(gtk4::Align::Center);
    head.append(&sel_badge);
    root.append(&head);

    let is_waydroid_container = is_waydroid_container_desktop_id(&app.desktop_id);
    let waydroid_subapp_pkg = waydroid_subapp_android_package(&app.desktop_id);
    append_waydroid_note(
        &root,
        is_waydroid_container,
        waydroid_subapp_pkg.is_some(),
        controls,
        loc,
    );

    let state = core_selector(
        &root,
        topo,
        &controls.record.cpu(),
        &sel_badge,
        &model_lbl,
        loc,
    );

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let reset_btn = make_pill_button(tr(loc, "恢复自动", "Reset to Auto"), false);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let apply_btn = gtk4::Button::with_label(tr(loc, "保存设置", "Save"));
    apply_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_btn);

    footer.append(&reset_btn);
    footer.append(&spacer);
    footer.append(&apply_btn);
    root.append(&footer);

    controls.enable_when_idle(&footer);
    // Keep the displayed value until confirmation. If another editor wrote
    // the same record, the saved draft must be reviewed again.
    let expected = controls.record.cpu();
    for (button, reset) in [(&reset_btn, true), (&apply_btn, false)] {
        let state = state.clone();
        let controls = controls.clone();
        let dialog = dialog.downgrade();
        let online = topo.all_online_ids.clone();
        let expected = expected.clone();
        button.connect_clicked(move |_| {
            let selected = state.selected_ids_sorted();
            if selected.is_empty() && !reset {
                controls.feedback.toast(tr(
                    loc,
                    "请选择至少一个核心，或恢复自动调度。",
                    "Select a CPU or reset to automatic scheduling.",
                ));
                return;
            }
            let desired = normalize_cpu_binding((!reset).then_some(selected), &online);
            let popup = dialog.clone();
            controls.edit(
                AppPreference::Cpu(expected.clone()),
                Some(AppPreference::Cpu(desired.unwrap_or_default())),
                move || {
                    if let Some(pop) = popup.upgrade() {
                        let _ = pop.close();
                    }
                },
            );
        });
    }

    root
}

/// Both the launch preference and live Android editors use this same
/// topology-aware grid. The caller supplies only its currently eligible CPUs.
pub(super) fn core_selector(
    root: &gtk4::Box,
    topo: &CpuTopologyInfo,
    initial: &[u32],
    sel_badge: &gtk4::Label,
    model_lbl: &gtk4::Label,
    loc: UiLocale,
) -> CoreSelection {
    let online_set: HashSet<u32> = topo.all_online_ids.iter().copied().collect();
    let initial_selected =
        initial_online_selection(Some(initial), &online_set, &topo.all_online_ids);
    let total_online = online_set.len();
    let state = CoreSelection::new(
        initial_selected,
        online_set,
        total_online,
        topo.is_hybrid,
        sel_badge,
        model_lbl,
        loc,
    );

    root.append(&build_quick_presets_flow(topo, &state, loc));

    let sections_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let p_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::Performance)
        .collect();
    let e_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::Efficiency)
        .collect();
    let ht_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::HyperThread)
        .collect();

    let p_badge = format_core_count_freq_badge(
        p_cpus.len(),
        p_cpus.iter().filter_map(|c| c.max_freq_khz).max(),
        loc,
    );
    let e_badge = format_core_count_freq_badge(
        e_cpus.len(),
        e_cpus.iter().filter_map(|c| c.max_freq_khz).max(),
        loc,
    );
    let ht_badge = format_ht_group_badge(ht_cpus.len(), loc);

    sections_box.append(&build_core_group(
        if topo.is_hybrid {
            tr(loc, "P 核（性能核心）", "P-Cores (Performance)")
        } else {
            tr(loc, "物理主核", "Primary Physical Cores")
        },
        &p_badge,
        BadgeKind::Accent,
        &p_cpus,
        tr(
            loc,
            "未检测到在线性能核心。",
            "No online performance cores detected.",
        ),
        &state,
        loc,
    ));
    if topo.is_hybrid || !e_cpus.is_empty() {
        sections_box.append(&build_core_group(
            tr(loc, "E 核（能效核心）", "E-Cores (Efficiency)"),
            &e_badge,
            if e_cpus.is_empty() {
                BadgeKind::Neutral
            } else {
                BadgeKind::Ok
            },
            &e_cpus,
            tr(
                loc,
                "当前处理器无独立 E 核（非混合大小核架构）。",
                "No separate E-Cores on this processor (homogeneous architecture).",
            ),
            &state,
            loc,
        ));
    }
    if topo.has_smt || !ht_cpus.is_empty() {
        sections_box.append(&build_core_group(
            tr(loc, "超线程（SMT 逻辑核）", "Hyper-Threading (SMT)"),
            &ht_badge,
            if ht_cpus.is_empty() {
                BadgeKind::Neutral
            } else {
                BadgeKind::Warn
            },
            &ht_cpus,
            tr(
                loc,
                "当前处理器未启用超线程（全部为独立物理核心）。",
                "Hyper-Threading / SMT is not present or disabled on this processor.",
            ),
            &state,
            loc,
        ));
    }

    state.update_sel_badge();

    let core_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(330)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&sections_box)
        .build();
    root.append(&core_scroller);

    state
}

fn append_waydroid_note(
    root: &gtk4::Box,
    is_waydroid_container: bool,
    is_waydroid_subapp: bool,
    controls: &Controls,
    loc: UiLocale,
) {
    if is_waydroid_container {
        let note_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取安卓容器可用核心…",
            "Checking available Android container CPUs…",
        )));
        note_lbl.add_css_class("nd-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
        let note_w = note_lbl.downgrade();
        let feedback = controls.feedback.clone();
        controls.rt.spawn_on_main(
            async move {
                tokio::task::spawn_blocking(read_waydroid_effective_cpuset)
                    .await
                    .ok()
                    .flatten()
            },
            move |live_eff| {
                if !feedback.current() {
                    return;
                }
                let Some(lbl) = note_w.upgrade() else {
                    return;
                };
                let sanitized = live_eff
                    .as_deref()
                    .map(|raw| sanitize_cpu_display_text(raw, CPU_SET_DISPLAY_MAX_CHARS))
                    .filter(|s| !s.is_empty());
                lbl.set_text(&format_waydroid_container_note(sanitized.as_deref(), loc));
            },
        );
    } else if is_waydroid_subapp {
        let note_lbl = gtk4::Label::new(Some(tr(
            loc,
            "此处保存启动器偏好。运行中的安卓应用需要单独授权。",
            "This saves a launcher preference. Running Android apps require separate authorization.",
        )));
        note_lbl.add_css_class("nd-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
    }
}
