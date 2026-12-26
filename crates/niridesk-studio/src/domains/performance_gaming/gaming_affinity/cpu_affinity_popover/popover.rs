//! Top-level builder for the categorized CPU core affinity popover (`P-Cores`, `E-Cores`,
//! `Hyper-Threading`, and `Waydroid` LXC cpuset status notes).
//!
//! - **Owns**: assembling the popover widget tree, sanitizing untrusted header/Waydroid strings,
//!   spawning the non-blocking Waydroid live cpuset probe with a weak label reference, and wiring
//!   `Reset to Auto` / `Apply & Save` to [`build_cpu_commit_binding`].
//! - **Does NOT own**: badge formatting (`formatters.rs`), selection state/core grids
//!   (`core_groups.rs`), or sanitization primitives (`sanitize.rs`).
//! - **Safety**: GTK main thread stays non-blocking (`spawn_scoped` + `spawn_blocking`); widget
//!   references in async callbacks and toggle state use `glib::WeakRef`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuCoreClass, CpuTopologyInfo, DesktopAppEntry, LogicalCpuInfo,
    is_waydroid_container_desktop_id, read_waydroid_effective_cpuset,
    waydroid_subapp_android_package,
};

use super::super::cpu_affinity_commit::{CpuCommitCtx, build_cpu_commit_binding};
use super::core_groups::{WeakCpuPopoverState, build_core_group, build_quick_presets_flow};
use super::formatters::{
    format_core_count_freq_badge, format_ht_group_badge, format_waydroid_container_note,
};
use super::sanitize::{
    CPU_APP_TITLE_MAX_CHARS, CPU_MODEL_MAX_CHARS, CPU_SET_DISPLAY_MAX_CHARS,
    initial_online_selection, sanitize_cpu_display_text,
};
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, configure_ellipsize,
    make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

// Single internal call site (`gpu_routing::app_row`); wires 9 distinct app/topology/runtime handles into the popover.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::performance_gaming::gaming_affinity) fn build_cpu_affinity_popover(
    menu_btn: &gtk4::MenuButton,
    app: &DesktopAppEntry,
    topo: &Rc<CpuTopologyInfo>,
    cpu_prefs: &Rc<RefCell<HashMap<String, Vec<u32>>>>,
    app_index: &Rc<DesktopAppIndex>,
    rt: &StudioRuntime,
    card_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(410, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);
    let app_title = sanitize_cpu_display_text(
        app.localized_name(loc.as_code()),
        CPU_APP_TITLE_MAX_CHARS,
    );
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
        rt,
        coord,
        loc,
    );

    let online_set: HashSet<u32> = topo.all_online_ids.iter().copied().collect();
    let initial_selected = {
        let prefs = cpu_prefs.borrow();
        initial_online_selection(
            prefs.get(&app.desktop_id).map(Vec::as_slice),
            &online_set,
            &topo.all_online_ids,
        )
    };
    let total_online = online_set.len();
    let state = WeakCpuPopoverState::new(
        initial_selected,
        online_set,
        total_online,
        topo.is_hybrid,
        &sel_badge,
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
        tr(loc, "未检测到在线性能核心。", "No online performance cores detected."),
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

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let reset_btn = make_pill_button(tr(loc, "恢复自动", "Reset to Auto"), false);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let apply_btn = gtk4::Button::with_label(tr(loc, "应用并保存", "Apply & Save"));
    apply_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_btn);

    footer.append(&reset_btn);
    footer.append(&spacer);
    footer.append(&apply_btn);
    root.append(&footer);

    let commit_binding = build_cpu_commit_binding(CpuCommitCtx {
        menu_btn,
        popover: &popover,
        app,
        app_title: &app_title,
        cpu_prefs,
        topo,
        app_index,
        rt,
        card_badge,
        coord,
        is_waydroid_container,
        waydroid_subapp_pkg,
        loc,
    });

    {
        let commit_fn = Rc::clone(&commit_binding);
        reset_btn.connect_clicked(move |_| commit_fn(None));
    }
    {
        let state_apply = state.clone();
        let commit_fn = Rc::clone(&commit_binding);
        let coord_c = coord.clone();
        apply_btn.connect_clicked(move |_| {
            let chosen = state_apply.selected_ids_sorted();
            if chosen.is_empty() {
                coord_c.toast(tr(
                    loc,
                    "请至少勾选 1 个 CPU 核心，或点击「恢复自动」。",
                    "Select at least 1 CPU core, or click Reset to Auto.",
                ));
                return;
            }
            commit_fn(Some(chosen));
        });
    }

    popover.set_child(Some(&root));
    popover
}

fn append_waydroid_note(
    root: &gtk4::Box,
    is_waydroid_container: bool,
    is_waydroid_subapp: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    if is_waydroid_container {
        let note_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取当前 Waydroid 容器 cgroup cpuset 状态…",
            "Checking live Waydroid container cgroup cpuset...",
        )));
        note_lbl.add_css_class("nd-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
        let note_w = note_lbl.downgrade();
        coord.spawn_scoped(
            rt,
            async move {
                tokio::task::spawn_blocking(read_waydroid_effective_cpuset)
                    .await
                    .ok()
                    .flatten()
            },
            move |live_eff| {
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
            "Waydroid 安卓子应用：保存将通过 Polkit 实时绑定当前运行中的安卓进程；若需所有安卓应用持久运行于指定核心，请直接为 Waydroid 容器绑核。",
            "Waydroid Android app: pins live processes via Polkit; to persist across all Android launches, pin the main Waydroid container entry.",
        )));
        note_lbl.add_css_class("nd-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
    }
}
