//! Domain 6 Submodule — Live Process & DRM GPU Task Manager (`"perf-processes"`).
//!
//! - **What this file owns**:
//!   - Card `"perf-processes"` (sub-tab `"tasks"`): full searchable `/proc` process browser with
//!     User / All / GPU-Only scope pills, CPU / Memory / Name sorting, 2-second live auto-refresh
//!     (automatically paused while hidden, switched away from `"tasks"`, or inspecting a popover),
//!     and per-process management popovers (`inspect_process_detail`, `set_process_nice`, live
//!     `apply_cpu_affinity_to_pid`, `SIGSTOP`/`SIGCONT`, and UID-guarded `SIGTERM`/`SIGKILL`).
//! - **Explicitly does NOT touch**: Never terminates PID 1, root-owned processes, or self PID,
//!   never enables live timers in `read_only_mode`, and never leaks timers past widget destroy.
//! - **Fault-isolation & safety boundaries**: Uses `coord.spawn_scoped` and weak widget handles
//!   on the 2s timer; dynamic binary names, cmdlines, and cgroup paths carry `"nyx-user-content"`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{StudioTab, UiLocale};
use selandia_sys::{
    CpuTopologyInfo, ProcessDetailInfo, ProcessEntry, apply_cpu_affinity_to_pid,
    detect_cpu_topology, inspect_process_detail, parse_linux_cpulist, set_process_nice,
    suspend_or_resume_process, terminate_user_process,
};

use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_section_card,
    clear_box_children, configure_ellipsize, confirm_destructive, make_pill_button,
    score_search_match, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{format_bytes_compact, localize_process_label};
use crate::runtime::{StudioInitialData, StudioRuntime};

type ProcRefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcSortMode {
    Cpu,
    Ram,
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcScopeFilter {
    User,
    All,
    GpuOnly,
}

struct ProcessViewOptions<'a> {
    scope: ProcScopeFilter,
    sort: ProcSortMode,
    query: &'a str,
    show_all: bool,
}

const DEFAULT_PROCESS_DISPLAY_CAP: usize = 160;

/// Build Card `"perf-processes"` for Sub-Tab 4 (`"tasks"`).
///
/// The 2s live auto-refresh timer tracks `sub_scroller`'s mapped/visible state so polling stops
/// automatically whenever the user switches to another sub-tab or another Studio domain.
pub fn build_task_manager_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    sub_scroller: &gtk4::ScrolledWindow,
    app_index_rc: &Rc<DesktopAppIndex>,
    cpu_topo_rc: &Rc<CpuTopologyInfo>,
    loc: UiLocale,
) -> gtk4::Box {
    let (proc_card, proc_actions, proc_body) = build_section_card(
        tr(loc, "实时进程与显卡任务管理器", "Live Process & GPU Task Manager"),
        Some(tr(
            loc,
            "完整浏览并搜索当前用户与系统进程（含应用图标、CPU、内存与 DRM 显卡占用），支持优先级调节、核心绑定、暂停恢复与安全终止。",
            "Browse and filter all user or system processes with app icons, CPU, RAM, and DRM GPU usage, plus priority, CPU pinning, pause/resume, and termination.",
        )),
    );

    let proc_sort = Rc::new(Cell::new(ProcSortMode::Cpu));
    let proc_scope = Rc::new(Cell::new(ProcScopeFilter::User));
    let proc_show_all = Rc::new(Cell::new(false));
    let all_procs_rc: Rc<RefCell<Vec<ProcessEntry>>> =
        Rc::new(RefCell::new(initial.top_cpu_procs.clone()));

    let btn_sort_cpu = make_pill_button(tr(loc, "按 CPU", "CPU"), true);
    let btn_sort_ram = make_pill_button(tr(loc, "按内存", "Memory"), false);
    let btn_sort_name = make_pill_button(tr(loc, "按名称", "Name"), false);
    let btn_live_refresh = gtk4::ToggleButton::with_label(tr(loc, "实时刷新", "Live 2s"));
    btn_live_refresh.add_css_class("nyx-pill-btn");
    btn_live_refresh.set_active(false);
    if runtime.read_only_mode {
        btn_live_refresh.set_sensitive(false);
        btn_live_refresh.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        set_pointer(&btn_live_refresh);
        btn_live_refresh.set_tooltip_text(Some(tr(
            loc,
            "每 2 秒自动采样并刷新进程列表（离开页面或操作菜单时自动暂停）",
            "Auto-refresh process list every 2 seconds (pauses when hidden or managing a process)",
        )));
    }
    let btn_proc_refresh = gtk4::Button::with_label(tr(loc, "刷新进程", "Refresh"));
    btn_proc_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_proc_refresh);

    proc_actions.append(&btn_sort_cpu);
    proc_actions.append(&btn_sort_ram);
    proc_actions.append(&btn_sort_name);
    proc_actions.append(&btn_live_refresh);
    proc_actions.append(&btn_proc_refresh);

    let proc_toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let proc_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "按应用名、进程名、命令行或 PID 搜索进程…",
            "Search processes by app name, binary, cmdline, or PID...",
        ))
        .hexpand(true)
        .build();
    let btn_scope_user = make_pill_button(tr(loc, "用户进程", "User"), true);
    let btn_scope_all = make_pill_button(tr(loc, "全部进程", "All"), false);
    let btn_scope_gpu = make_pill_button(tr(loc, "仅显卡", "GPU Only"), false);
    proc_toolbar.append(&proc_search);
    proc_toolbar.append(&btn_scope_user);
    proc_toolbar.append(&btn_scope_all);
    proc_toolbar.append(&btn_scope_gpu);
    proc_body.append(&proc_toolbar);

    let proc_count_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let proc_count_lbl = gtk4::Label::new(None);
    proc_count_lbl.add_css_class("nyx-caption");
    proc_count_lbl.add_css_class("nyx-tabular");
    proc_count_lbl.set_halign(gtk4::Align::Start);
    proc_count_lbl.set_hexpand(true);
    let btn_proc_expand = make_pill_button(tr(loc, "展开全部", "Show All"), false);
    btn_proc_expand.set_visible(false);
    proc_count_bar.append(&proc_count_lbl);
    proc_count_bar.append(&btn_proc_expand);
    proc_body.append(&proc_count_bar);

    let proc_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let proc_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(340)
        .max_content_height(500)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&proc_list_box)
        .build();

    let proc_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "仅允许向当前登录用户所属进程发送控制与安全退出信号。",
        "Only processes owned by the active user UID can be controlled or terminated.",
    )));
    proc_status_lbl.add_css_class("nyx-caption");
    proc_status_lbl.set_halign(gtk4::Align::Start);

    proc_body.append(&proc_scroller);
    proc_body.append(&proc_status_lbl);

    let refresh_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
    let render_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
    let active_popovers: Rc<Cell<u32>> = Rc::new(Cell::new(0));
    let pending_live_render: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let refresh_in_flight: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let live_timer_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let render_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let idx_ref = Rc::clone(app_index_rc);
        let topo_ref = Rc::clone(cpu_topo_rc);
        let sort_c = Rc::clone(&proc_sort);
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let search_w = proc_search.clone();
        let list_w = proc_list_box;
        let count_w = proc_count_lbl;
        let expand_w = btn_proc_expand.clone();
        let st_lbl = proc_status_lbl;
        let slot_r = Rc::clone(&refresh_procs_slot);
        let render_slot_r = Rc::clone(&render_procs_slot);
        let pop_cnt_r = Rc::clone(&active_popovers);
        let pend_r = Rc::clone(&pending_live_render);

        Rc::new(move || {
            let procs_guard = procs_ref.borrow();
            let q = search_w.text().trim().to_lowercase();
            let opts = ProcessViewOptions {
                scope: scope_c.get(),
                sort: sort_c.get(),
                query: &q,
                show_all: show_all_c.get(),
            };
            populate_process_rows(
                &list_w,
                &count_w,
                &expand_w,
                &procs_guard,
                &idx_ref,
                &topo_ref,
                &opts,
                &rt,
                &st_lbl,
                &coord_c,
                &slot_r,
                &render_slot_r,
                &pop_cnt_r,
                &pend_r,
                loc,
            );
        })
    };
    *render_procs_slot.borrow_mut() = Some(Rc::clone(&render_procs));

    render_procs();

    let refresh_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let render_fn = Rc::clone(&render_procs);
        let in_flight = Rc::clone(&refresh_in_flight);
        let pop_cnt = Rc::clone(&active_popovers);
        let pend_render = Rc::clone(&pending_live_render);

        Rc::new(move || {
            if in_flight.replace(true) {
                return;
            }
            let sampler = Arc::clone(&rt.process_sampler);
            let procs_done = Rc::clone(&procs_ref);
            let render_done = Rc::clone(&render_fn);
            let flight_done = Rc::clone(&in_flight);
            let pop_done = Rc::clone(&pop_cnt);
            let pend_done = Rc::clone(&pend_render);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        sampler
                            .lock()
                            .ok()
                            .map(|mut s| {
                                s.get_or_insert_with(selandia_sys::ProcessSampler::new)
                                    .sample_all_processes()
                            })
                            .unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                },
                move |procs| {
                    flight_done.set(false);
                    *procs_done.borrow_mut() = procs;
                    if pop_done.get() == 0 {
                        pend_done.set(false);
                        render_done();
                    } else {
                        pend_done.set(true);
                    }
                },
            );
        })
    };
    *refresh_procs_slot.borrow_mut() = Some(Rc::clone(&refresh_procs));

    {
        let render_fn = Rc::clone(&render_procs);
        proc_search.connect_search_changed(move |_| render_fn());
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu.clone();
        let b_ram = btn_sort_ram.clone();
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_cpu.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Cpu);
            set_pill_active(&b_cpu, true);
            set_pill_active(&b_ram, false);
            set_pill_active(&b_name, false);
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu.clone();
        let b_ram = btn_sort_ram.clone();
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_ram.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Ram);
            set_pill_active(&b_cpu, false);
            set_pill_active(&b_ram, true);
            set_pill_active(&b_name, false);
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu;
        let b_ram = btn_sort_ram;
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_name.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Name);
            set_pill_active(&b_cpu, false);
            set_pill_active(&b_ram, false);
            set_pill_active(&b_name, true);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user.clone();
        let b_a = btn_scope_all.clone();
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_user.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::User);
            show_all_c.set(false);
            set_pill_active(&b_u, true);
            set_pill_active(&b_a, false);
            set_pill_active(&b_g, false);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user.clone();
        let b_a = btn_scope_all.clone();
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_all.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::All);
            show_all_c.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_a, true);
            set_pill_active(&b_g, false);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user;
        let b_a = btn_scope_all;
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_gpu.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::GpuOnly);
            show_all_c.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_a, false);
            set_pill_active(&b_g, true);
            render_fn();
        });
    }
    {
        let show_all_c = Rc::clone(&proc_show_all);
        let render_fn = Rc::clone(&render_procs);
        btn_proc_expand.connect_clicked(move |_| {
            show_all_c.set(true);
            render_fn();
        });
    }
    {
        let ref_fn = Rc::clone(&refresh_procs);
        btn_proc_refresh.connect_clicked(move |_| ref_fn());
    }
    {
        let rt_t = runtime.clone();
        let coord_t = coord.clone();
        let scroller_w = sub_scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let timer_slot = Rc::clone(&live_timer_source);
        let ref_fn = Rc::clone(&refresh_procs);
        let pop_cnt = Rc::clone(&active_popovers);
        let in_flight = Rc::clone(&refresh_in_flight);
        let expected_gen = coord.generation();

        btn_live_refresh.connect_toggled(move |btn| {
            if let Some(id) = timer_slot.borrow_mut().take() {
                id.remove();
            }
            if !btn.is_active() {
                return;
            }
            if rt_t.read_only_mode {
                btn.set_active(false);
                return;
            }

            if scroller_w
                .upgrade()
                .is_some_and(|sc| sc.is_mapped() && sc.is_visible())
                && *active_tab_ref.borrow() == StudioTab::PerformanceGaming
                && pop_cnt.get() == 0
            {
                ref_fn();
            }

            let sc_cb = scroller_w.clone();
            let btn_cb = btn.downgrade();
            let rt_cb = rt_t.clone();
            let coord_cb = coord_t.clone();
            let tab_cb = Rc::clone(&active_tab_ref);
            let slot_cb = Rc::clone(&timer_slot);
            let ref_cb = Rc::clone(&ref_fn);
            let pop_cb = Rc::clone(&pop_cnt);
            let flight_cb = Rc::clone(&in_flight);

            let source_id = glib::timeout_add_local(Duration::from_secs(2), move || {
                let Some(sc) = sc_cb.upgrade() else {
                    *slot_cb.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                };
                let Some(toggle) = btn_cb.upgrade() else {
                    *slot_cb.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                };
                if coord_cb.generation() != expected_gen || !toggle.is_active() {
                    *slot_cb.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                }
                if rt_cb.read_only_mode
                    || !sc.is_mapped()
                    || !sc.is_visible()
                    || *tab_cb.borrow() != StudioTab::PerformanceGaming
                    || pop_cb.get() > 0
                    || flight_cb.get()
                {
                    return glib::ControlFlow::Continue;
                }
                ref_cb();
                glib::ControlFlow::Continue
            });
            *timer_slot.borrow_mut() = Some(source_id);
        });
    }
    {
        let timer_destroy = Rc::clone(&live_timer_source);
        sub_scroller.connect_destroy(move |_| {
            if let Some(id) = timer_destroy.borrow_mut().take() {
                id.remove();
            }
        });
    }

    proc_card
}

#[allow(clippy::too_many_arguments)]
fn populate_process_rows(
    container: &gtk4::Box,
    count_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    procs: &[ProcessEntry],
    app_index: &DesktopAppIndex,
    cpu_topo: &Rc<CpuTopologyInfo>,
    opts: &ProcessViewOptions<'_>,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    refresh_slot: &ProcRefreshSlot,
    render_slot: &ProcRefreshSlot,
    active_popovers: &Rc<Cell<u32>>,
    pending_render: &Rc<Cell<bool>>,
    locale: UiLocale,
) {
    clear_box_children(container);
    if procs.is_empty() {
        count_lbl.set_text(tr(locale, "当前暂无进程数据", "No process data"));
        expand_btn.set_visible(false);
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "点击刷新进程加载实时系统任务列表。",
            "Click Refresh to load active system processes.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let mut filtered: Vec<(u32, &ProcessEntry, Option<String>, Option<String>)> = procs
        .iter()
        .filter(|p| match opts.scope {
            ProcScopeFilter::User => p.owned_by_current_user,
            ProcScopeFilter::All => true,
            ProcScopeFilter::GpuOnly => p.uses_drm_gpu,
        })
        .filter_map(|p| {
            let (icon_spec, friendly) = app_index.resolve_for_process(p, locale);
            let pid_str = p.pid.to_string();
            let score = score_search_match(
                opts.query,
                &[
                    friendly.as_deref().unwrap_or(""),
                    &p.name,
                    &pid_str,
                ],
                &[&p.cmdline],
            )?;
            Some((score, p, icon_spec, friendly))
        })
        .collect();

    let searching = !opts.query.trim().is_empty();
    match opts.sort {
        ProcSortMode::Cpu => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| {
                    b.1.cpu_percent
                        .partial_cmp(&a.1.cpu_percent)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.1.rss_kib.cmp(&a.1.rss_kib))
                .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
        ProcSortMode::Ram => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| b.1.rss_kib.cmp(&a.1.rss_kib))
                    .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
        ProcSortMode::Name => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| {
                    let an = a.3.as_deref().unwrap_or(&a.1.name).to_ascii_lowercase();
                    let bn = b.3.as_deref().unwrap_or(&b.1.name).to_ascii_lowercase();
                    an.cmp(&bn)
                })
                .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
    }

    let hidden_other_scope = if searching && opts.scope != ProcScopeFilter::All {
        procs
            .iter()
            .filter(|p| match opts.scope {
                ProcScopeFilter::User => !p.owned_by_current_user,
                ProcScopeFilter::GpuOnly => !p.uses_drm_gpu,
                ProcScopeFilter::All => false,
            })
            .filter(|p| {
                let (_, friendly) = app_index.resolve_for_process(p, locale);
                let pid_str = p.pid.to_string();
                score_search_match(
                    opts.query,
                    &[friendly.as_deref().unwrap_or(""), &p.name, &pid_str],
                    &[&p.cmdline],
                )
                .is_some()
            })
            .count()
    } else {
        0
    };

    let total_matched = filtered.len();
    let total_all = procs.len();
    let limit = if opts.show_all || searching {
        total_matched
    } else {
        total_matched.min(DEFAULT_PROCESS_DISPLAY_CAP)
    };
    expand_btn.set_visible(total_matched > limit);

    count_lbl.set_text(&match locale {
        UiLocale::ZhCn => {
            if hidden_other_scope > 0 {
                format!(
                    "共显示 {total_matched} 个进程（另有 {hidden_other_scope} 个匹配项在「全部进程」中）"
                )
            } else if limit < total_matched {
                format!("显示前 {limit} / {total_matched} 个匹配进程（系统总计 {total_all} 个）")
            } else {
                format!("共显示 {total_matched} 个进程（系统总计 {total_all} 个）")
            }
        }
        UiLocale::EnUs => {
            if hidden_other_scope > 0 {
                format!(
                    "Showing {total_matched} processes ({hidden_other_scope} more matches under All)"
                )
            } else if limit < total_matched {
                format!("Showing {limit} of {total_matched} matching processes ({total_all} total)")
            } else {
                format!("Showing {total_matched} processes ({total_all} total)")
            }
        }
    });

    if filtered.is_empty() {
        let empty_msg = if hidden_other_scope > 0 {
            match locale {
                UiLocale::ZhCn => format!(
                    "当前筛选范围无匹配进程，但系统进程中另有 {hidden_other_scope} 个匹配项，点击「全部进程」即可查看。"
                ),
                UiLocale::EnUs => format!(
                    "No matches in this filter, but {hidden_other_scope} matching processes exist under All."
                ),
            }
        } else {
            tr(
                locale,
                "未找到符合筛选条件的进程。",
                "No processes match the current filter.",
            )
            .to_string()
        };
        let empty = gtk4::Label::new(Some(&empty_msg));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let self_pid = std::process::id() as i32;
    for (_, proc, icon_spec, friendly) in filtered.into_iter().take(limit) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let icon_w = app_icon_widget(
            icon_spec.as_deref(),
            "application-x-executable-symbolic",
            24,
        );
        row.append(&icon_w);

        let title_text = match friendly {
            Some(ref app_title)
                if !app_title.eq_ignore_ascii_case(proc.name.trim()) =>
            {
                format!("{app_title} ({})", proc.name.trim())
            }
            Some(app_title) => app_title,
            None => localize_process_label(&proc.name, &proc.cmdline, proc.pid, locale),
        };

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        info_col.add_css_class("nyx-user-content");
        info_col.set_hexpand(true);

        let name_lbl = gtk4::Label::new(Some(&title_text));
        name_lbl.add_css_class("nyx-nav-title");
        name_lbl.add_css_class("nyx-user-content");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 34);
        info_col.append(&name_lbl);

        let cmd_clean = proc.cmdline.trim();
        if !cmd_clean.is_empty() && cmd_clean != title_text {
            let cmd_lbl = gtk4::Label::new(Some(cmd_clean));
            cmd_lbl.add_css_class("nyx-caption");
            cmd_lbl.add_css_class("nyx-user-content");
            cmd_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&cmd_lbl, 46);
            info_col.append(&cmd_lbl);
        }
        if !cmd_clean.is_empty() {
            info_col.set_tooltip_text(Some(cmd_clean));
        }
        row.append(&info_col);

        if proc.uses_drm_gpu {
            let gpu_pill = gtk4::Label::new(Some("DRM GPU"));
            gpu_pill.add_css_class("nyx-badge");
            gpu_pill.add_css_class("nyx-badge-accent");
            row.append(&gpu_pill);
        }

        let pid_pill = gtk4::Label::new(Some(&format!("PID {}", proc.pid)));
        pid_pill.add_css_class("nyx-badge");
        pid_pill.add_css_class("nyx-tabular");

        let cpu_pill = gtk4::Label::new(Some(&format!("CPU {:.1}%", proc.cpu_percent)));
        cpu_pill.add_css_class("nyx-badge");
        cpu_pill.add_css_class("nyx-tabular");

        let rss_pill = gtk4::Label::new(Some(&format_bytes_compact(proc.rss_kib * 1024)));
        rss_pill.add_css_class("nyx-badge");
        rss_pill.add_css_class("nyx-tabular");

        row.append(&pid_pill);
        row.append(&cpu_pill);
        row.append(&rss_pill);

        let is_user_controllable =
            proc.owned_by_current_user && proc.pid > 1 && proc.pid != self_pid;
        if is_user_controllable {
            let manage_btn = gtk4::MenuButton::builder()
                .label(tr(locale, "控制", "Manage"))
                .valign(gtk4::Align::Center)
                .build();
            manage_btn.add_css_class("nyx-cpu-menu");
            if rt.read_only_mode {
                manage_btn.set_sensitive(false);
                manage_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                set_pointer(&manage_btn);
                manage_btn.set_tooltip_text(Some(tr(
                    locale,
                    "查看进程详情、调节优先级、绑定 CPU 核心或暂停/恢复",
                    "Inspect process details, adjust priority, pin CPU cores, or pause/resume",
                )));
                let proc_owned = proc.clone();
                let icon_owned = icon_spec.clone();
                let title_owned = title_text.clone();
                let topo_c = Rc::clone(cpu_topo);
                let rt_c = rt.clone();
                let st_c = status_lbl.clone();
                let coord_c = coord.clone();
                let ref_slot_c = Rc::clone(refresh_slot);
                let ren_slot_c = Rc::clone(render_slot);
                let pop_cnt_c = Rc::clone(active_popovers);
                let pend_c = Rc::clone(pending_render);

                manage_btn.set_create_popup_func(move |mb| {
                    let pop = build_process_manage_popover(
                        mb,
                        &proc_owned,
                        icon_owned.as_deref(),
                        &title_owned,
                        &topo_c,
                        &rt_c,
                        &st_c,
                        &coord_c,
                        &ref_slot_c,
                        &ren_slot_c,
                        &pop_cnt_c,
                        &pend_c,
                        locale,
                    );
                    mb.set_popover(Some(&pop));
                });
            }
            row.append(&manage_btn);
        }

        let can_kill = !rt.read_only_mode && is_user_controllable;
        let kill_btn = gtk4::Button::with_label(tr(locale, "结束进程", "Terminate"));
        kill_btn.add_css_class("nyx-action-danger");
        kill_btn.set_sensitive(can_kill);
        if rt.read_only_mode {
            kill_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if can_kill {
            set_pointer(&kill_btn);
            let target_pid = proc.pid;
            let disp_name = localize_process_label(&proc.name, &proc.cmdline, target_pid, locale);
            let rt_c = rt.clone();
            let st_c = status_lbl.clone();
            let coord_c = coord.clone();
            let slot_c = Rc::clone(refresh_slot);
            kill_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let heading = match locale {
                    UiLocale::ZhCn => format!("结束进程 {disp_name} (PID {target_pid})？"),
                    UiLocale::EnUs => format!("Terminate {disp_name} (PID {target_pid})?"),
                };
                let body = tr(
                    locale,
                    "将向该用户进程发送终止信号 (SIGTERM)，未保存的数据可能会丢失。",
                    "This sends SIGTERM to terminate the user process; unsaved work may be lost.",
                );
                let accept = tr(locale, "结束进程", "Terminate");
                let btn_confirm = btn.clone();
                let rt_bg = rt_c.clone();
                let st_done = st_c.clone();
                let coord_done = coord_c.clone();
                let slot_done = Rc::clone(&slot_c);
                confirm_destructive(Some(btn), &heading, body, accept, move || {
                    btn_confirm.set_sensitive(false);
                    let btn_fin = btn_confirm.clone();
                    let st_fin = st_done.clone();
                    let coord_fin = coord_done.clone();
                    let slot_fin = Rc::clone(&slot_done);
                    coord_done.spawn_scoped(
                        &rt_bg,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                terminate_user_process(target_pid, false).map_err(|e| e.to_string())
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        },
                        move |res| match res {
                            Ok(()) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => {
                                        format!("已向进程 PID {target_pid} 发送退出信号。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Sent termination signal to PID {target_pid}.")
                                    }
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if let Some(ref f) = *slot_fin.borrow() {
                                    f();
                                }
                            }
                            Err(err) => {
                                btn_fin.set_sensitive(true);
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("结束进程失败：{err}"),
                                    UiLocale::EnUs => format!("Failed terminating process: {err}"),
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                            }
                        },
                    );
                });
            });
        }
        row.append(&kill_btn);

        container.append(&row);
    }
}

fn format_nice_value(nice: i32) -> String {
    if nice > 0 {
        format!("+{nice}")
    } else {
        nice.to_string()
    }
}

fn process_priority_presets(locale: UiLocale) -> [(i32, &'static str); 4] {
    [
        (-5, tr(locale, "高优先 (-5)", "High (-5)")),
        (0, tr(locale, "标准 (0)", "Normal (0)")),
        (10, tr(locale, "后台 (+10)", "Background (+10)")),
        (19, tr(locale, "极低 (+19)", "Idle (+19)")),
    ]
}

fn build_process_affinity_presets(
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> Vec<(String, Vec<u32>)> {
    let mut presets = Vec::new();
    if !topo.all_online_ids.is_empty() {
        presets.push((
            tr(locale, "全部核心", "All Cores").to_string(),
            topo.all_online_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 P 核", "P-Cores").to_string(),
            topo.p_core_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.e_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 E 核", "E-Cores").to_string(),
            topo.e_core_ids.clone(),
        ));
    }
    if topo.has_smt {
        let phys = topo.physical_core_ids();
        if !phys.is_empty() && phys != topo.all_online_ids {
            presets.push((tr(locale, "物理核", "Physical").to_string(), phys));
        }
        if topo.is_hybrid && !topo.p_core_ids.is_empty() {
            let p_ht = topo.p_cores_with_ht_ids();
            if p_ht != topo.p_core_ids && p_ht != topo.all_online_ids {
                presets.push((tr(locale, "P 核 + 超线程", "P + HT").to_string(), p_ht));
            }
        }
    }
    presets
}

fn make_detail_kv_labels(
    key_text: &str,
    value_tabular: bool,
    user_content: bool,
) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key_text));
    k.add_css_class("nyx-caption");
    k.set_halign(gtk4::Align::Start);

    let v = gtk4::Label::new(Some("—"));
    v.add_css_class("nyx-caption");
    if value_tabular {
        v.add_css_class("nyx-tabular");
    }
    if user_content {
        v.add_css_class("nyx-user-content");
    }
    v.set_halign(gtk4::Align::Start);
    v.set_hexpand(true);
    (k, v)
}

type AffinityPresetButtons = Rc<RefCell<Vec<(String, Vec<u32>, gtk4::Button)>>>;

#[allow(clippy::too_many_arguments)]
fn build_process_manage_popover(
    menu_btn: &gtk4::MenuButton,
    proc: &ProcessEntry,
    icon_spec: Option<&str>,
    display_title: &str,
    topo: &Rc<CpuTopologyInfo>,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    refresh_slot: &ProcRefreshSlot,
    render_slot: &ProcRefreshSlot,
    active_popovers: &Rc<Cell<u32>>,
    pending_render: &Rc<Cell<bool>>,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let dirty_flag = Rc::new(Cell::new(false));
    let counted = Rc::new(Cell::new(false));
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        popover.connect_show(move |_| {
            if !c_flag.replace(true) {
                cnt.set(cnt.get().saturating_add(1));
            }
        });
    }
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        let pend = Rc::clone(pending_render);
        let ren_slot = Rc::clone(render_slot);
        let ref_slot = Rc::clone(refresh_slot);
        let dirty = Rc::clone(&dirty_flag);
        popover.connect_closed(move |_| {
            if c_flag.replace(false) {
                cnt.set(cnt.get().saturating_sub(1));
            }
            if cnt.get() == 0 {
                if dirty.replace(false) {
                    if let Some(ref f) = *ref_slot.borrow() {
                        f();
                    }
                } else if pend.replace(false)
                    && let Some(ref f) = *ren_slot.borrow()
                {
                    f();
                }
            }
        });
    }
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        popover.connect_destroy(move |_| {
            if c_flag.replace(false) {
                cnt.set(cnt.get().saturating_sub(1));
            }
        });
    }

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nyx-cpu-popover-body");
    root.set_size_request(460, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(icon_spec, "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nyx-user-content");
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(display_title));
    title_lbl.add_css_class("nyx-nav-title");
    title_lbl.add_css_class("nyx-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title_lbl, 30);

    let init_sub = if proc.cmdline.trim().is_empty() {
        proc.name.trim()
    } else {
        proc.cmdline.trim()
    };
    let sub_lbl = gtk4::Label::new(Some(init_sub));
    sub_lbl.add_css_class("nyx-caption");
    sub_lbl.add_css_class("nyx-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sub_lbl, 42);
    title_col.append(&title_lbl);
    title_col.append(&sub_lbl);
    head.append(&title_col);

    let pid_badge = gtk4::Label::new(Some(&format!("PID {}", proc.pid)));
    pid_badge.add_css_class("nyx-badge");
    pid_badge.add_css_class("nyx-badge-accent");
    pid_badge.add_css_class("nyx-tabular");
    pid_badge.set_valign(gtk4::Align::Center);
    head.append(&pid_badge);
    root.append(&head);

    let detail_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    detail_card.add_css_class("nyx-subcard");

    let detail_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let detail_title = gtk4::Label::new(Some(tr(loc, "进程详情与内核拓扑", "Process Telemetry")));
    detail_title.add_css_class("nyx-nav-title");
    detail_title.set_halign(gtk4::Align::Start);
    detail_title.set_hexpand(true);

    let detail_badge = gtk4::Label::new(None);
    set_badge_state(
        &detail_badge,
        BadgeKind::Neutral,
        tr(loc, "读取中…", "Loading..."),
    );
    detail_head.append(&detail_title);
    detail_head.append(&detail_badge);
    detail_card.append(&detail_head);

    let detail_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(4)
        .hexpand(true)
        .build();

    let (pid_k, pid_val) = make_detail_kv_labels(tr(loc, "PID", "PID"), true, true);
    let (ppid_k, ppid_val) = make_detail_kv_labels(tr(loc, "父 PID", "Parent PID"), true, true);
    let (threads_k, threads_val) = make_detail_kv_labels(tr(loc, "线程数", "Threads"), true, true);
    let (nice_k, nice_val) = make_detail_kv_labels(tr(loc, "优先级", "Nice"), true, true);
    let (state_k, state_val) = make_detail_kv_labels(tr(loc, "进程状态", "State"), false, true);
    let (rss_k, rss_val) = make_detail_kv_labels(tr(loc, "物理内存", "Memory"), true, true);
    let (cpus_k, cpus_val) = make_detail_kv_labels(tr(loc, "允许核心", "Allowed CPUs"), true, true);
    let (cgroup_k, cgroup_val) =
        make_detail_kv_labels(tr(loc, "cgroup 路径", "cgroup Path"), false, true);
    configure_ellipsize(&cpus_val, 34);
    configure_ellipsize(&cgroup_val, 38);

    pid_val.set_text(&proc.pid.to_string());
    rss_val.set_text(&format_bytes_compact(proc.rss_kib * 1024));

    detail_grid.attach(&pid_k, 0, 0, 1, 1);
    detail_grid.attach(&pid_val, 1, 0, 1, 1);
    detail_grid.attach(&ppid_k, 2, 0, 1, 1);
    detail_grid.attach(&ppid_val, 3, 0, 1, 1);

    detail_grid.attach(&threads_k, 0, 1, 1, 1);
    detail_grid.attach(&threads_val, 1, 1, 1, 1);
    detail_grid.attach(&nice_k, 2, 1, 1, 1);
    detail_grid.attach(&nice_val, 3, 1, 1, 1);

    detail_grid.attach(&state_k, 0, 2, 1, 1);
    detail_grid.attach(&state_val, 1, 2, 1, 1);
    detail_grid.attach(&rss_k, 2, 2, 1, 1);
    detail_grid.attach(&rss_val, 3, 2, 1, 1);

    detail_grid.attach(&cpus_k, 0, 3, 1, 1);
    detail_grid.attach(&cpus_val, 1, 3, 3, 1);

    detail_grid.attach(&cgroup_k, 0, 4, 1, 1);
    detail_grid.attach(&cgroup_val, 1, 4, 3, 1);

    detail_card.append(&detail_grid);
    root.append(&detail_card);

    let prio_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    prio_card.add_css_class("nyx-subcard");
    let prio_title = gtk4::Label::new(Some(tr(loc, "进程优先级预设", "Process Priority Presets")));
    prio_title.add_css_class("nyx-nav-title");
    prio_title.set_halign(gtk4::Align::Start);
    prio_card.append(&prio_title);

    let prio_hint = gtk4::Label::new(Some(tr(
        loc,
        "降低优先级（+10 / +19）即时生效；提升至 -5 需管理员授权。",
        "Lowering priority (+10 / +19) applies immediately; -5 requires Polkit.",
    )));
    prio_hint.add_css_class("nyx-caption");
    prio_hint.set_halign(gtk4::Align::Start);
    prio_hint.set_xalign(0.0);
    prio_hint.set_wrap(true);
    prio_card.append(&prio_hint);

    let prio_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    let prio_btns: Rc<RefCell<Vec<(i32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for (nice_val_preset, lbl) in process_priority_presets(loc) {
        let b = make_pill_button(lbl, false);
        prio_row.insert(&b, -1);
        prio_btns.borrow_mut().push((nice_val_preset, b));
    }
    prio_card.append(&prio_row);
    root.append(&prio_card);

    let aff_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    aff_card.add_css_class("nyx-subcard");
    let aff_title = gtk4::Label::new(Some(tr(loc, "即时 CPU 绑核", "Live CPU Core Affinity")));
    aff_title.add_css_class("nyx-nav-title");
    aff_title.set_halign(gtk4::Align::Start);
    aff_card.append(&aff_title);

    let effective_topo = if topo.all_online_ids.is_empty() {
        detect_cpu_topology()
    } else {
        topo.as_ref().clone()
    };
    let aff_presets = build_process_affinity_presets(&effective_topo, loc);
    let aff_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(5)
        .hexpand(true)
        .build();
    let aff_btns: AffinityPresetButtons = Rc::new(RefCell::new(Vec::new()));
    for (label, cpus) in aff_presets {
        let b = make_pill_button(&label, false);
        aff_flow.insert(&b, -1);
        aff_btns.borrow_mut().push((label, cpus, b));
    }
    aff_card.append(&aff_flow);
    root.append(&aff_card);

    let state_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    state_card.add_css_class("nyx-subcard");
    let state_title = gtk4::Label::new(Some(tr(loc, "进程状态控制", "Process State Control")));
    state_title.add_css_class("nyx-nav-title");
    state_title.set_halign(gtk4::Align::Start);
    state_card.append(&state_title);

    let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pause_btn = make_pill_button(tr(loc, "暂停", "Pause (SIGSTOP)"), false);
    let resume_btn = make_pill_button(tr(loc, "恢复", "Resume (SIGCONT)"), false);
    let ctrl_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    ctrl_spacer.set_hexpand(true);
    let force_kill_btn = gtk4::Button::with_label(tr(loc, "强制终止", "Force Kill"));
    force_kill_btn.add_css_class("nyx-action-danger");
    set_pointer(&force_kill_btn);

    ctrl_row.append(&pause_btn);
    ctrl_row.append(&resume_btn);
    ctrl_row.append(&ctrl_spacer);
    ctrl_row.append(&force_kill_btn);
    state_card.append(&ctrl_row);
    root.append(&state_card);

    let pop_msg_lbl = gtk4::Label::new(None);
    pop_msg_lbl.add_css_class("nyx-caption");
    pop_msg_lbl.add_css_class("nyx-user-content");
    pop_msg_lbl.set_halign(gtk4::Align::Start);
    pop_msg_lbl.set_xalign(0.0);
    pop_msg_lbl.set_wrap(true);
    pop_msg_lbl.set_visible(false);
    root.append(&pop_msg_lbl);

    let target_pid = proc.pid;
    let disp_name = localize_process_label(&proc.name, &proc.cmdline, target_pid, loc);

    let reload_detail: Rc<dyn Fn()> = {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let root_w = root.downgrade();
        let badge_w = detail_badge.clone();
        let sub_w = sub_lbl;
        let pid_w = pid_val;
        let ppid_w = ppid_val;
        let thr_w = threads_val;
        let nice_w = nice_val;
        let st_w = state_val;
        let rss_w = rss_val;
        let cpus_w = cpus_val;
        let cg_w = cgroup_val;
        let prio_b = Rc::clone(&prio_btns);
        let aff_b = Rc::clone(&aff_btns);
        let pause_w = pause_btn.clone();
        let resume_w = resume_btn.clone();

        Rc::new(move || {
            set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "读取中…", "Loading..."));
            let root_chk = root_w.clone();
            let badge_fin = badge_w.clone();
            let sub_fin = sub_w.clone();
            let pid_fin = pid_w.clone();
            let ppid_fin = ppid_w.clone();
            let thr_fin = thr_w.clone();
            let nice_fin = nice_w.clone();
            let st_fin = st_w.clone();
            let rss_fin = rss_w.clone();
            let cpus_fin = cpus_w.clone();
            let cg_fin = cg_w.clone();
            let prio_fin = Rc::clone(&prio_b);
            let aff_fin = Rc::clone(&aff_b);
            let pause_fin = pause_w.clone();
            let resume_fin = resume_w.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        inspect_process_detail(target_pid).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res: Result<ProcessDetailInfo, String>| {
                    if root_chk.upgrade().is_none() {
                        return;
                    }
                    match res {
                        Ok(info) => {
                            let is_stopped = info.state.trim_start().starts_with(['T', 't']);
                            if is_stopped {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Warn,
                                    tr(loc, "已暂停", "Paused"),
                                );
                            } else {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Ok,
                                    tr(loc, "运行中", "Active"),
                                );
                            }
                            set_pill_active(&pause_fin, is_stopped);
                            set_pill_active(&resume_fin, false);

                            if let Some(ref exe) = info.exe_path
                                && !exe.trim().is_empty()
                            {
                                sub_fin.set_text(exe);
                                sub_fin.set_tooltip_text(Some(exe));
                            } else if !info.cmdline.trim().is_empty() {
                                sub_fin.set_text(&info.cmdline);
                                sub_fin.set_tooltip_text(Some(&info.cmdline));
                            }

                            pid_fin.set_text(&info.pid.to_string());
                            ppid_fin.set_text(&info.ppid.to_string());
                            thr_fin.set_text(&info.threads.to_string());
                            nice_fin.set_text(&format_nice_value(info.nice));
                            st_fin.set_text(&info.state);
                            rss_fin.set_text(&format_bytes_compact(info.vm_rss_kib * 1024));

                            let cpus_txt = if info.cpus_allowed_list.is_empty() {
                                "—"
                            } else {
                                &info.cpus_allowed_list
                            };
                            cpus_fin.set_text(cpus_txt);
                            cpus_fin.set_tooltip_text(Some(cpus_txt));

                            let cg_txt = if info.cgroup_path.is_empty() {
                                "—"
                            } else {
                                &info.cgroup_path
                            };
                            cg_fin.set_text(cg_txt);
                            cg_fin.set_tooltip_text(Some(cg_txt));

                            for (preset_nice, b) in prio_fin.borrow().iter() {
                                set_pill_active(b, *preset_nice == info.nice);
                            }
                            let cur_cpus = parse_linux_cpulist(&info.cpus_allowed_list);
                            for (_, preset_cpus, b) in aff_fin.borrow().iter() {
                                set_pill_active(b, !cur_cpus.is_empty() && cur_cpus == *preset_cpus);
                            }
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_fin,
                                BadgeKind::Err,
                                tr(loc, "不可用", "Unavailable"),
                            );
                            st_fin.set_text(&err);
                        }
                    }
                },
            );
        })
    };

    reload_detail();

    for (preset_nice, btn) in prio_btns.borrow().iter() {
        let target_nice = *preset_nice;
        let mb_c = menu_btn.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);
        let ref_slot_c = Rc::clone(refresh_slot);
        let name_c = disp_name.clone();

        let run_renice = Rc::new(move || {
            if rt_c.read_only_mode {
                return;
            }
            if root_w.upgrade().is_some() {
                pop_msg_c.set_text(tr(loc, "正在设置进程优先级…", "Applying process priority..."));
                pop_msg_c.set_visible(true);
            }
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);
            let slot_fin = Rc::clone(&ref_slot_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    set_process_nice(target_pid, target_nice)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| match res {
                    Ok(()) => {
                        dirty_fin.set(true);
                        let nice_str = format_nice_value(target_nice);
                        let msg = match loc {
                            UiLocale::ZhCn => {
                                format!("已将进程 PID {target_pid} 优先级设为 {nice_str}。")
                            }
                            UiLocale::EnUs => {
                                format!("Set PID {target_pid} nice priority to {nice_str}.")
                            }
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                            reload_fin();
                        } else if let Some(ref f) = *slot_fin.borrow() {
                            f();
                        }
                    }
                    Err(err) => {
                        let msg = if err.contains("cancelled") {
                            tr(
                                loc,
                                "已取消 Polkit 授权，进程优先级未变更。",
                                "Polkit authentication cancelled; priority unchanged.",
                            )
                            .to_string()
                        } else {
                            match loc {
                                UiLocale::ZhCn => format!("调整进程优先级失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed changing process priority: {err}")
                                }
                            }
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                        }
                    }
                },
            );
        });

        btn.connect_clicked(move |_| {
            if target_nice < 0 {
                let heading = match loc {
                    UiLocale::ZhCn => format!(
                        "将进程 {name_c} (PID {target_pid}) 设为高优先 ({})？",
                        format_nice_value(target_nice)
                    ),
                    UiLocale::EnUs => format!(
                        "Boost {name_c} (PID {target_pid}) to high priority ({})?",
                        format_nice_value(target_nice)
                    ),
                };
                let body = tr(
                    loc,
                    "调高至负优先级数值需要通过 Polkit 管理员授权。",
                    "Setting a negative nice priority requires Polkit administrator authorization.",
                );
                let accept = tr(loc, "授权并应用", "Authorize & Apply");
                let exec_fn = Rc::clone(&run_renice);
                confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                    exec_fn();
                });
            } else {
                run_renice();
            }
        });
    }

    for (label, cpus, btn) in aff_btns.borrow().iter() {
        let lbl_c = label.clone();
        let cpus_c = cpus.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);

        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let cpus_bg = cpus_c.clone();
            let lbl_fin = lbl_c.clone();
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_cpu_affinity_to_pid(target_pid, &cpus_bg).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(threads_ok) => {
                        dirty_fin.set(true);
                        let msg = match loc {
                            UiLocale::ZhCn => format!(
                                "已将进程 PID {target_pid} 绑定至 {lbl_fin}（作用于 {threads_ok} 个线程）。"
                            ),
                            UiLocale::EnUs => format!(
                                "Pinned PID {target_pid} to {lbl_fin} ({threads_ok} threads)."
                            ),
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                            reload_fin();
                        }
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("即时 CPU 绑核失败：{err}"),
                            UiLocale::EnUs => format!("Failed pinning CPU cores: {err}"),
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                        }
                    }
                },
            );
        });
    }

    for (btn_ref, suspend) in [(&pause_btn, true), (&resume_btn, false)] {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);

        btn_ref.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        suspend_or_resume_process(target_pid, suspend).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(()) => {
                        dirty_fin.set(true);
                        let msg = match (suspend, loc) {
                            (true, UiLocale::ZhCn) => format!("已暂停进程 PID {target_pid}。"),
                            (true, UiLocale::EnUs) => {
                                format!("Suspended PID {target_pid} (SIGSTOP).")
                            }
                            (false, UiLocale::ZhCn) => format!("已恢复进程 PID {target_pid}。"),
                            (false, UiLocale::EnUs) => {
                                format!("Resumed PID {target_pid} (SIGCONT).")
                            }
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                            reload_fin();
                        }
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("进程状态切换失败：{err}"),
                            UiLocale::EnUs => format!("Failed updating process state: {err}"),
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                        }
                    }
                },
            );
        });
    }

    {
        let mb_c = menu_btn.clone();
        let pop_w = popover.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let slot_c = Rc::clone(refresh_slot);
        let name_c = disp_name;

        force_kill_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = match loc {
                UiLocale::ZhCn => format!("强制终止进程 {name_c} (PID {target_pid})？"),
                UiLocale::EnUs => format!("Force kill {name_c} (PID {target_pid})?"),
            };
            let body = tr(
                loc,
                "将立即向该用户进程发送不可捕获的强制终止信号，未保存数据将立即丢失。",
                "This sends SIGKILL to terminate the process immediately; unsaved data will be lost.",
            );
            let accept = tr(loc, "强制终止", "Force Kill");

            let pop_done = pop_w.clone();
            let rt_bg = rt_c.clone();
            let coord_done = coord_c.clone();
            let st_done = st_c.clone();
            let slot_done = Rc::clone(&slot_c);

            confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                pop_done.popdown();
                let coord_fin = coord_done.clone();
                let st_fin = st_done.clone();
                let slot_fin = Rc::clone(&slot_done);
                coord_done.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            terminate_user_process(target_pid, true).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| match res {
                        Ok(()) => {
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已向进程 PID {target_pid} 发送强制终止信号。")
                                }
                                UiLocale::EnUs => {
                                    format!("Force killed PID {target_pid} (SIGKILL).")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if let Some(ref f) = *slot_fin.borrow() {
                                f();
                            }
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("强制终止进程失败：{err}"),
                                UiLocale::EnUs => format!("Failed force killing process: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                        }
                    },
                );
            });
        });
    }

    popover.set_child(Some(&root));
    popover
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn task_manager_controls_and_affinity_presets_obey_i18n_and_topology_rules() {
        let hybrid_ht = CpuTopologyInfo {
            model_name: "Hybrid SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: vec![8, 9, 10, 11],
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..12).collect(),
            is_hybrid: true,
            has_smt: true,
        };
        let homo_smt = CpuTopologyInfo {
            model_name: "Homogeneous SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: Vec::new(),
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..8).collect(),
            is_hybrid: false,
            has_smt: true,
        };
        let plain = CpuTopologyInfo {
            model_name: "Plain".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 1, 2, 3],
            e_core_ids: Vec::new(),
            ht_thread_ids: Vec::new(),
            all_online_ids: vec![0, 1, 2, 3],
            is_hybrid: false,
            has_smt: false,
        };

        assert_eq!(build_process_affinity_presets(&hybrid_ht, UiLocale::ZhCn).len(), 5);
        assert_eq!(build_process_affinity_presets(&homo_smt, UiLocale::ZhCn).len(), 2);
        assert_eq!(build_process_affinity_presets(&plain, UiLocale::ZhCn).len(), 1);
        assert_eq!(format_nice_value(-5), "-5");
        assert_eq!(format_nice_value(0), "0");
        assert_eq!(format_nice_value(10), "+10");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for topo in [&hybrid_ht, &homo_smt, &plain] {
                for (lbl, _) in build_process_affinity_presets(topo, loc) {
                    assert_eq!(
                        validate_single_language_copy(loc, &lbl),
                        Ok(()),
                        "invalid affinity preset ({loc:?}): {lbl}"
                    );
                }
            }
            for (_, lbl) in process_priority_presets(loc) {
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "invalid priority preset ({loc:?}): {lbl}"
                );
            }
            let static_labels = [
                tr(loc, "实时刷新", "Live 2s"),
                tr(loc, "控制", "Manage"),
                tr(loc, "进程详情与内核拓扑", "Process Telemetry"),
                tr(loc, "读取中…", "Loading..."),
                tr(loc, "运行中", "Active"),
                tr(loc, "已暂停", "Paused"),
                tr(loc, "不可用", "Unavailable"),
                tr(loc, "PID", "PID"),
                tr(loc, "父 PID", "Parent PID"),
                tr(loc, "线程数", "Threads"),
                tr(loc, "优先级", "Nice"),
                tr(loc, "进程状态", "State"),
                tr(loc, "物理内存", "Memory"),
                tr(loc, "允许核心", "Allowed CPUs"),
                tr(loc, "cgroup 路径", "cgroup Path"),
                tr(loc, "进程优先级预设", "Process Priority Presets"),
                tr(
                    loc,
                    "降低优先级（+10 / +19）即时生效；提升至 -5 需管理员授权。",
                    "Lowering priority (+10 / +19) applies immediately; -5 requires Polkit.",
                ),
                tr(loc, "即时 CPU 绑核", "Live CPU Core Affinity"),
                tr(loc, "进程状态控制", "Process State Control"),
                tr(loc, "暂停", "Pause (SIGSTOP)"),
                tr(loc, "恢复", "Resume (SIGCONT)"),
                tr(loc, "强制终止", "Force Kill"),
                tr(loc, "授权并应用", "Authorize & Apply"),
                tr(
                    loc,
                    "仅允许向当前登录用户所属进程发送控制与安全退出信号。",
                    "Only processes owned by the active user UID can be controlled or terminated.",
                ),
            ];
            for copy in static_labels {
                assert_eq!(
                    validate_single_language_copy(loc, copy),
                    Ok(()),
                    "invalid task manager copy ({loc:?}): {copy}"
                );
            }
        }
    }
}
