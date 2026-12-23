//! Categorized CPU core affinity popover (`P-Cores`, `E-Cores`, `SMT` / `Hyper-Threading`,
//! and `Waydroid` LXC cpuset display) plus topology/binding badge formatters.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuCoreClass, CpuTopologyInfo, DesktopAppEntry, LogicalCpuInfo, format_linux_cpulist,
    is_waydroid_container_desktop_id, read_waydroid_effective_cpuset,
    waydroid_subapp_android_package,
};

use super::cpu_affinity_commit::{CpuCommitCtx, build_cpu_commit_binding};
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(crate) fn format_cpu_topology_badge(topo: &CpuTopologyInfo, locale: UiLocale) -> String {
    let p = topo.p_core_ids.len();
    let e = topo.e_core_ids.len();
    let ht = topo.ht_thread_ids.len();
    match locale {
        UiLocale::ZhCn => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P 核 · {e} E 核 · {ht} 超线程")
            } else if topo.is_hybrid {
                format!("{p} P 核 · {e} E 核")
            } else if topo.has_smt {
                format!("{p} 物理核 · {ht} 超线程")
            } else {
                format!("{} 物理核", topo.all_online_ids.len())
            }
        }
        UiLocale::EnUs => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P · {e} E · {ht} HT")
            } else if topo.is_hybrid {
                format!("{p} P-Cores · {e} E-Cores")
            } else if topo.has_smt {
                format!("{p} Physical · {ht} HT")
            } else {
                format!("{} Cores", topo.all_online_ids.len())
            }
        }
    }
}

pub(crate) fn format_cpu_binding_button_label(
    bound: Option<&[u32]>,
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> String {
    let Some(cpus) = bound.filter(|v| !v.is_empty()) else {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    };
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    if !topo.all_online_ids.is_empty() && sorted == topo.all_online_ids {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    }
    let compact = format_linux_cpulist(&sorted);

    if !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        return match locale {
            UiLocale::ZhCn => format!("P 核 ({compact})"),
            UiLocale::EnUs => format!("P-Cores ({compact})"),
        };
    }
    if !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
        return match locale {
            UiLocale::ZhCn => format!("E 核 ({compact})"),
            UiLocale::EnUs => format!("E-Cores ({compact})"),
        };
    }
    if topo.has_smt && !topo.ht_thread_ids.is_empty() && sorted == topo.ht_thread_ids {
        return match locale {
            UiLocale::ZhCn => format!("超线程 ({compact})"),
            UiLocale::EnUs => format!("HT ({compact})"),
        };
    }
    if topo.has_smt && !topo.p_core_ids.is_empty() && sorted == topo.p_cores_with_ht_ids() {
        return match locale {
            UiLocale::ZhCn => format!("P 核 + 超线程 ({compact})"),
            UiLocale::EnUs => format!("P+HT ({compact})"),
        };
    }
    if topo.has_smt && sorted == topo.physical_core_ids() {
        return match locale {
            UiLocale::ZhCn => format!("物理核 ({})", sorted.len()),
            UiLocale::EnUs => format!("Physical ({})", sorted.len()),
        };
    }
    if compact.len() <= 11 {
        match locale {
            UiLocale::ZhCn => format!("CPU：{compact}"),
            UiLocale::EnUs => format!("CPU: {compact}"),
        }
    } else {
        match locale {
            UiLocale::ZhCn => format!("CPU：{} 核", sorted.len()),
            UiLocale::EnUs => format!("CPU: {} cores", sorted.len()),
        }
    }
}

fn format_freq_ghz(khz_opt: Option<u32>) -> Option<String> {
    let khz = khz_opt?;
    if khz == 0 {
        return None;
    }
    Some(format!("{:.1} GHz", f64::from(khz) / 1_000_000.0))
}

type CpuSelectionFn = Rc<dyn Fn(&[u32])>;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_cpu_affinity_popover(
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
    let app_title = app.localized_name(loc.as_code()).to_string();
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nd-nav-title");
    app_lbl.add_css_class("nd-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let model_lbl = gtk4::Label::new(Some(&topo.model_name));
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
                let note_txt = match (loc, live_eff.as_deref()) {
                    (UiLocale::ZhCn, Some(eff)) => format!(
                        "Waydroid 容器通过 Polkit 实时写入 cgroup cpuset（当前内核生效：{eff}）并持久化到 LXC 配置，覆盖容器内全部安卓进程。"
                    ),
                    (UiLocale::ZhCn, None) => {
                        "Waydroid 容器通过 Polkit 写入 LXC cpuset 配置，启动后对容器内全部安卓进程生效。"
                            .to_string()
                    }
                    (UiLocale::EnUs, Some(eff)) => format!(
                        "Waydroid container updates live cgroup cpuset (currently {eff}) and LXC config via Polkit for all Android processes."
                    ),
                    (UiLocale::EnUs, None) => {
                        "Waydroid container persists LXC cpuset via Polkit for all Android processes on next start."
                            .to_string()
                    }
                };
                lbl.set_text(&note_txt);
            },
        );
    } else if waydroid_subapp_pkg.is_some() {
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

    let initial_selected: HashSet<u32> = cpu_prefs
        .borrow()
        .get(&app.desktop_id)
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().copied().collect())
        .unwrap_or_else(|| topo.all_online_ids.iter().copied().collect());
    let selected_rc: Rc<RefCell<HashSet<u32>>> = Rc::new(RefCell::new(initial_selected));
    let toggles_rc: Rc<RefCell<Vec<(u32, gtk4::ToggleButton)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let syncing = Rc::new(Cell::new(false));

    let total_online = topo.all_online_ids.len();
    let update_sel_badge: Rc<dyn Fn()> = {
        let sel_r = Rc::clone(&selected_rc);
        let badge_w = sel_badge.clone();
        Rc::new(move || {
            let cnt = sel_r.borrow().len();
            badge_w.set_text(&match loc {
                UiLocale::ZhCn => format!("已选 {cnt} / {total_online} 核"),
                UiLocale::EnUs => format!("{cnt} / {total_online} CPUs"),
            });
        })
    };

    let apply_selection_set: CpuSelectionFn = {
        let sel_r = Rc::clone(&selected_rc);
        let togs_r = Rc::clone(&toggles_rc);
        let sync_flag = Rc::clone(&syncing);
        let upd_badge = Rc::clone(&update_sel_badge);
        Rc::new(move |ids: &[u32]| {
            let new_set: HashSet<u32> = ids.iter().copied().collect();
            *sel_r.borrow_mut() = new_set.clone();
            sync_flag.set(true);
            for (cpu_id, tb) in togs_r.borrow().iter() {
                tb.set_active(new_set.contains(cpu_id));
            }
            sync_flag.set(false);
            upd_badge();
        })
    };

    let quick_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();

    let add_quick_btn = |label: &str, ids: Vec<u32>| {
        let b = make_pill_button(label, false);
        let apply_fn = Rc::clone(&apply_selection_set);
        b.connect_clicked(move |_| apply_fn(&ids));
        quick_flow.insert(&b, -1);
        if let Some(child) = quick_flow.last_child() {
            child.set_focusable(false);
        }
    };

    add_quick_btn(
        tr(loc, "全选（自动）", "All (Auto)"),
        topo.all_online_ids.clone(),
    );
    if !topo.p_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 P 核", "P-Cores Only"), topo.p_core_ids.clone());
    }
    if !topo.e_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 E 核", "E-Cores Only"), topo.e_core_ids.clone());
    }
    if topo.has_smt && !topo.p_core_ids.is_empty() {
        add_quick_btn(
            tr(loc, "P 核 + 超线程", "P + HT"),
            topo.p_cores_with_ht_ids(),
        );
    }
    if topo.has_smt {
        add_quick_btn(
            tr(loc, "仅物理核", "Physical Only"),
            topo.physical_core_ids(),
        );
        add_quick_btn(
            tr(loc, "仅超线程", "HT Only"),
            topo.ht_thread_ids.clone(),
        );
    }
    add_quick_btn(tr(loc, "清空勾选", "Clear"), Vec::new());
    root.append(&quick_flow);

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

    let p_freq = p_cpus
        .iter()
        .filter_map(|c| c.max_freq_khz)
        .max()
        .and_then(|f| format_freq_ghz(Some(f)));
    let e_freq = e_cpus
        .iter()
        .filter_map(|c| c.max_freq_khz)
        .max()
        .and_then(|f| format_freq_ghz(Some(f)));

    let p_badge = match (loc, p_freq.as_deref()) {
        (UiLocale::ZhCn, Some(f)) => format!("{} 核 · {f}", p_cpus.len()),
        (UiLocale::ZhCn, None) => format!("{} 核", p_cpus.len()),
        (UiLocale::EnUs, Some(f)) => format!("{} Cores · {f}", p_cpus.len()),
        (UiLocale::EnUs, None) => format!("{} Cores", p_cpus.len()),
    };
    let e_badge = match (loc, e_freq.as_deref()) {
        (UiLocale::ZhCn, Some(f)) => format!("{} 核 · {f}", e_cpus.len()),
        (UiLocale::ZhCn, None) => format!("{} 核", e_cpus.len()),
        (UiLocale::EnUs, Some(f)) => format!("{} Cores · {f}", e_cpus.len()),
        (UiLocale::EnUs, None) => format!("{} Cores", e_cpus.len()),
    };
    let ht_badge = match loc {
        UiLocale::ZhCn => format!("{} 逻辑核", ht_cpus.len()),
        UiLocale::EnUs => format!("{} Threads", ht_cpus.len()),
    };

    let build_core_group = |title: &str,
                            badge_txt: &str,
                            badge_kind: BadgeKind,
                            group_cpus: &[&LogicalCpuInfo],
                            empty_msg: &str| {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-inset");

        let g_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let g_title = gtk4::Label::new(Some(title));
        g_title.add_css_class("nd-row-title");
        g_title.set_halign(gtk4::Align::Start);
        g_title.set_hexpand(true);

        let g_badge = gtk4::Label::new(None);
        set_badge_state(&g_badge, badge_kind, badge_txt);
        g_badge.add_css_class("nd-tabular");
        g_head.append(&g_title);
        g_head.append(&g_badge);

        if !group_cpus.is_empty() {
            let group_ids: Vec<u32> = group_cpus.iter().map(|c| c.cpu_id).collect();
            let toggle_group_btn = make_pill_button(tr(loc, "全选/取消", "Toggle All"), false);
            let sel_r = Rc::clone(&selected_rc);
            let togs_r = Rc::clone(&toggles_rc);
            let sync_flag = Rc::clone(&syncing);
            let upd_badge = Rc::clone(&update_sel_badge);
            toggle_group_btn.connect_clicked(move |_| {
                let all_checked = {
                    let s = sel_r.borrow();
                    group_ids.iter().all(|id| s.contains(id))
                };
                {
                    let mut s = sel_r.borrow_mut();
                    for &id in &group_ids {
                        if all_checked {
                            s.remove(&id);
                        } else {
                            s.insert(id);
                        }
                    }
                }
                let snap = sel_r.borrow().clone();
                sync_flag.set(true);
                for (cid, tb) in togs_r.borrow().iter() {
                    if group_ids.contains(cid) {
                        tb.set_active(snap.contains(cid));
                    }
                }
                sync_flag.set(false);
                upd_badge();
            });
            g_head.append(&toggle_group_btn);
        }
        card.append(&g_head);

        if group_cpus.is_empty() {
            let empty = gtk4::Label::new(Some(empty_msg));
            empty.add_css_class("nd-caption");
            empty.set_halign(gtk4::Align::Start);
            empty.set_wrap(true);
            card.append(&empty);
            return card;
        }

        let grid = gtk4::Grid::builder()
            .column_spacing(6)
            .row_spacing(6)
            .column_homogeneous(true)
            .hexpand(true)
            .build();
        let cols: usize = 4;
        for (idx, info) in group_cpus.iter().enumerate() {
            let chip_lbl = match info.class {
                CpuCoreClass::Performance | CpuCoreClass::Efficiency => {
                    format!("CPU {}", info.cpu_id)
                }
                CpuCoreClass::HyperThread => {
                    let parent_tag = if info.parent_is_efficiency { "E" } else { "P" };
                    format!("CPU {} ({}{})", info.cpu_id, parent_tag, info.sibling_primary_cpu)
                }
            };
            let tb = gtk4::ToggleButton::with_label(&chip_lbl);
            tb.add_css_class("nd-pill-btn");
            tb.add_css_class("nd-tabular");
            tb.set_active(selected_rc.borrow().contains(&info.cpu_id));
            set_pointer(&tb);

            let freq_tip = format_freq_ghz(info.max_freq_khz).unwrap_or_default();
            let tip = match (info.class, loc) {
                (CpuCoreClass::Performance, UiLocale::ZhCn) => format!(
                    "P 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Performance, UiLocale::EnUs) => format!(
                    "P-Core primary · Logical CPU {} · Core #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Efficiency, UiLocale::ZhCn) => format!(
                    "E 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Efficiency, UiLocale::EnUs) => format!(
                    "E-Core primary · Logical CPU {} · Core #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::HyperThread, UiLocale::ZhCn) => format!(
                    "超线程 SMT 逻辑核 · CPU {}（共享 CPU {} 物理核）{}",
                    info.cpu_id, info.sibling_primary_cpu, freq_tip
                ),
                (CpuCoreClass::HyperThread, UiLocale::EnUs) => format!(
                    "Hyper-Threading SMT · CPU {} (sibling of CPU {}) {}",
                    info.cpu_id, info.sibling_primary_cpu, freq_tip
                ),
            };
            tb.set_tooltip_text(Some(tip.trim()));

            let cpu_id = info.cpu_id;
            let sel_r = Rc::clone(&selected_rc);
            let sync_flag = Rc::clone(&syncing);
            let upd_badge = Rc::clone(&update_sel_badge);
            tb.connect_toggled(move |b| {
                if sync_flag.get() {
                    return;
                }
                if b.is_active() {
                    sel_r.borrow_mut().insert(cpu_id);
                } else {
                    sel_r.borrow_mut().remove(&cpu_id);
                }
                upd_badge();
            });

            toggles_rc.borrow_mut().push((cpu_id, tb.clone()));
            grid.attach(&tb, (idx % cols) as i32, (idx / cols) as i32, 1, 1);
        }
        card.append(&grid);
        card
    };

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
        ));
    }

    update_sel_badge();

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
        let sel_r = Rc::clone(&selected_rc);
        let commit_fn = Rc::clone(&commit_binding);
        let coord_c = coord.clone();
        apply_btn.connect_clicked(move |_| {
            let chosen: Vec<u32> = sel_r.borrow().iter().copied().collect();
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

