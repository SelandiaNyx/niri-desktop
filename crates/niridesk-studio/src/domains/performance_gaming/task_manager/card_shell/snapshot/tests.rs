//! Synthetic snapshots only. Assert that metadata matching survives argument
//! disposal and that search, tooltips and hidden rows cannot reveal arguments.
//! No live process sampling or signal handlers are invoked by these tests.

use super::*;
use crate::domains::performance_gaming::task_manager::{
    ProcScopeFilter, ProcSortMode, ProcessRowContext, ProcessViewOptions,
    card_shell::state::TaskCardState, process_rows::populate_process_rows,
};
use crate::domains::performance_gaming::task_manager_tree::populate_grouped_process_tree;
use crate::domains::{DomainCoordinator, clear_box_children};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_ipc::StudioTab;
use niridesk_sys::CpuTopologyInfo;

mod paging;

fn entry(pid: i32, owned: bool) -> ProcessEntry {
    ProcessEntry {
        target: None,
        pid,
        ppid: if pid == 7316 { 7315 } else { 1 },
        uid: if owned { 1000 } else { 1111 },
        owned_by_current_user: owned,
        name: format!("process-{pid}"),
        cmdline: "/privatehidden/launcher --type=renderer --token=privatehidden".into(),
        cpu_percent: 4.0,
        rss_kib: 800,
        pss_kib: None,
        cgroup_path: "/app.slice/app-privatehidden-7315.scope".into(),
        uses_drm_gpu: false,
    }
}

#[test]
fn action_readbacks_revoke_stale_scans_coalesce_and_end_on_hide() {
    let state = TaskSession::default();
    state.mapped.set(true);
    let stale = state.start();
    for _ in 0..500 {
        state.request_readback();
    }
    assert_eq!(stale.active.strong_count(), 0);
    assert!(state.take_readback());
    assert!(!state.take_readback());
    let next = state.start();
    assert_eq!(next.active.strong_count(), 1);
    state.request_readback();
    state.hide();
    state.mapped.set(true);
    let remapped = state.start();
    assert_eq!(next.active.strong_count(), 0);
    assert_eq!(remapped.active.strong_count(), 1);
    assert!(!state.take_readback());
}

#[test]
fn task_session_retires_rows_and_revokes_old_requests_even_after_remap() {
    let state = TaskSession::default();
    state.mapped.set(true);
    let request = state.start();
    let mut snapshot = TaskSnapshot::default();
    let mut row = entry(7315, true);
    snapshot.identify(&row, &DesktopAppIndex::default(), UiLocale::EnUs);
    row.cmdline = String::new();
    assert_eq!(snapshot.role(row.pid), Some(SubprocessRole::Renderer));
    snapshot.entries.push(row);
    state.snapshot.replace(Rc::new(snapshot));
    let rows = Rc::downgrade(&state.snapshot.borrow());
    assert_eq!(request.active.strong_count(), 1);
    state.hide();
    state.hide();
    assert!(rows.upgrade().is_none());
    assert_eq!(request.active.strong_count(), 0);
    assert!(state.snapshot.borrow().entries.is_empty());
    state.mapped.set(true);
    let next = state.start();
    assert_eq!(next.active.strong_count(), 1);
    assert_eq!(request.active.strong_count(), 0);
}

fn texts(root: &impl IsA<gtk4::Widget>) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = root.first_child();
    while let Some(widget) = it {
        it = widget.next_sibling();
        if let Some(label) = widget.downcast_ref::<gtk4::Label>() {
            out.push(label.text().to_string());
        }
        if let Some(text) = widget.tooltip_text() {
            out.push(text.to_string());
        }
        out.extend(texts(&widget));
    }
    out
}

fn check_views(locale: UiLocale, runtime: &StudioRuntime) {
    let coord = DomainCoordinator::new(
        libadwaita::ToastOverlay::new(),
        gtk4::Overlay::new(),
        StudioTab::PerformanceGaming,
    );
    let state = TaskCardState::new();
    let ctx = ProcessRowContext {
        rt: runtime,
        status_lbl: &gtk4::Label::new(None),
        coord: &coord,
        cpu_topo: &Rc::new(CpuTopologyInfo::default()),
        refresh_slot: &state.refresh_procs_weak,
        render_slot: &state.render_procs_weak,
        active_popovers: &state.active_popovers,
        pending_render: &state.pending_live_render,
        locale,
        self_pid: 400,
        observations: &Default::default(),
    };
    // Deliberately inject the unprojected value here as a second line of
    // defense. Neither renderer should consult it, even for cross-scope counts.
    let mut snapshot = TaskSnapshot::default();
    snapshot
        .entries
        .extend([entry(7315, true), entry(7316, true), entry(7654, false)]);
    snapshot.labels.insert(
        7315,
        (
            Some(ProcessAppIdentity {
                app_key: "example".to_owned(),
                display_name: "Example".to_owned(),
                icon: None,
                is_desktop_app: true,
            }),
            None,
        ),
    );
    snapshot
        .labels
        .insert(7316, (None, Some(SubprocessRole::Renderer)));
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    let count = gtk4::Label::new(None);
    let pager = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let scope = ProcScopeFilter::User;
    let sort = ProcSortMode::Cpu;
    for grouped in [false, true] {
        for query in ["example", "7316", "privatehidden", "nomatchdummy"] {
            let options = ProcessViewOptions {
                scope,
                sort,
                query,
                pages: &state.pages,
            };
            if grouped {
                populate_grouped_process_tree(
                    &list,
                    &count,
                    &pager,
                    &snapshot,
                    &options,
                    &state.expanded_groups,
                    &ctx,
                );
            } else {
                populate_process_rows(&list, &count, &pager, &snapshot, &options, &ctx);
            }
            let text = texts(&list).join(" ");
            assert!(!text.contains("privatehidden"));
            assert_eq!(text.contains("PID 7316"), query == "7316");
            if query == "example" {
                assert!(text.contains("Example"));
            }
            if matches!(query, "privatehidden" | "nomatchdummy") {
                assert!(count.text().contains('0'));
                assert!(!count.text().contains("All") && !count.text().contains("全部进程"));
                assert!(!text.contains("Example"));
            }
            if grouped && query == "7316" {
                let row = list.first_child().unwrap();
                assert!(row.has_css_class("nd-proc-group"));
                let header = row.first_child().unwrap().downgrade();
                clear_box_children(&list);
                drop(row);
                assert!(
                    header.upgrade().is_none(),
                    "group callback retained the old header"
                );
            }
        }
    }
}

#[test]
fn flat_and_grouped_results_never_display_or_match_arguments() {
    crate::run_on_adw_test_thread(|| {
        let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            check_views(locale, &runtime);
        }
        eprintln!("GTK_COMPLETED private_task_views");
    });
}
