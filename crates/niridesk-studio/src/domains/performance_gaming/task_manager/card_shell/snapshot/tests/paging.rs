//! Exercise bounded task rendering against synthetic flat, grouped and
//! child-only results. No thread samples /proc or sends process signals.

use super::*;
use crate::domains::performance_gaming::task_manager::paging::{
    FLAT_ROWS, GROUP_ROWS, child_capacity,
};

fn synthetic(groups: i32, members: i32) -> TaskSnapshot {
    let mut snapshot = TaskSnapshot::default();
    for group in 0..groups {
        let leader = 10_000 + group * members;
        for index in 0..members {
            let pid = leader + index;
            let mut row = entry(pid, true);
            row.name = if index == 0 && members > 1 {
                format!("leader-{pid}")
            } else {
                format!("worker-{pid}")
            };
            row.ppid = if index == 0 { 1 } else { leader };
            row.cgroup_path = format!("/user.slice/app.slice/app-task-{leader}.scope");
            row.cmdline.clear();
            snapshot.entries.push(row);
        }
    }
    snapshot
}

struct View<'a> {
    list: gtk4::Box,
    count: gtk4::Label,
    pager: gtk4::Box,
    state: &'a TaskCardState,
    ctx: ProcessRowContext<'a>,
}

impl View<'_> {
    fn draw(&self, snapshot: &TaskSnapshot, query: &str, grouped: bool, scope: ProcScopeFilter) {
        let options = ProcessViewOptions {
            scope,
            sort: ProcSortMode::Cpu,
            query,
            pages: &self.state.pages,
        };
        if grouped {
            populate_grouped_process_tree(
                &self.list,
                &self.count,
                &self.pager,
                snapshot,
                &options,
                &self.state.expanded_groups,
                &self.ctx,
            );
        } else {
            populate_process_rows(
                &self.list,
                &self.count,
                &self.pager,
                snapshot,
                &options,
                &self.ctx,
            );
        }
    }

    fn pids(&self) -> Vec<i32> {
        texts(&self.list)
            .into_iter()
            .filter_map(|s| s.strip_prefix("PID ")?.parse().ok())
            .collect()
    }
}

fn with_view(test: fn(View<'_>)) {
    crate::run_on_adw_test_thread(move || {
        let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            gtk4::Overlay::new(),
            StudioTab::PerformanceGaming,
        );
        let state = TaskCardState::new();
        test(View {
            list: gtk4::Box::new(gtk4::Orientation::Vertical, 1),
            count: gtk4::Label::new(None),
            pager: gtk4::Box::new(gtk4::Orientation::Horizontal, 4),
            state: &state,
            ctx: ProcessRowContext {
                rt: &runtime,
                status_lbl: &gtk4::Label::new(None),
                coord: &coord,
                cpu_topo: &Rc::new(CpuTopologyInfo::default()),
                refresh_slot: &state.refresh_procs_weak,
                render_slot: &state.render_procs_weak,
                active_popovers: &state.active_popovers,
                pending_render: &state.pending_live_render,
                locale: UiLocale::EnUs,
                self_pid: 400,
                observations: &Default::default(),
            },
        });
    });
}

fn next(bar: &gtk4::Widget) -> gtk4::Button {
    let button = bar
        .last_child()
        .unwrap()
        .downcast::<gtk4::Button>()
        .unwrap();
    assert_eq!(button.tooltip_text().as_deref(), Some("Next page"));
    button
}

#[test]
fn broad_flat_query_preserves_total_and_rejects_detached_navigation() {
    with_view(|view| {
        let mut snapshot = synthetic(2049, 1);
        let draw = |s: &TaskSnapshot| view.draw(s, "worker", false, ProcScopeFilter::All);
        draw(&snapshot);
        let pids = view.pids();
        assert_eq!(pids.len(), FLAT_ROWS);
        assert!(view.count.text().starts_with("2049 "));
        let stale = next(view.pager.upcast_ref());
        draw(&snapshot);
        stale.emit_clicked();
        assert_eq!(view.state.pages.first_offset().get(), 0);
        let jump = next(view.pager.upcast_ref());
        jump.emit_clicked();
        draw(&snapshot);
        let second = view.pids();
        assert_eq!(second.len(), FLAT_ROWS);
        assert!(second.iter().all(|pid| !pids.contains(pid)));
        // Simulate a live refresh that removes every subsequent page.
        snapshot.entries.truncate(7);
        draw(&snapshot);
        assert_eq!(view.pids().len(), 7);
        assert_eq!(view.state.pages.first_offset().get(), 0);
        assert!(!view.pager.property::<bool>("visible"));
        assert!(view.pager.first_child().is_none());
    });
}

#[test]
fn broad_tree_query_bounds_all_autoexpanded_children_and_pages_independently() {
    with_view(|view| {
        let snapshot = synthetic(40, 70);
        let draw = || view.draw(&snapshot, "worker", true, ProcScopeFilter::All);
        draw();
        let pids = view.pids();
        let cap = child_capacity(GROUP_ROWS);
        assert_eq!(pids.len(), GROUP_ROWS * cap);
        assert!(
            view.count
                .text()
                .starts_with("40 app groups / 2760 processes")
        );
        let children = view.list.first_child().unwrap().last_child().unwrap();
        let child_pager = children.first_child().unwrap();
        next(&child_pager).emit_clicked();
        draw();
        let changed = view.pids();
        assert_eq!(changed.len(), pids.len());
        assert_ne!(changed[..cap], pids[..cap]);
        assert_eq!(changed[cap..], pids[cap..]);
        next(view.pager.upcast_ref()).emit_clicked();
        draw();
        assert!(!next(view.pager.upcast_ref()).is_sensitive());
        assert!(view.pids().iter().all(|pid| !pids.contains(pid)));
        view.state.pages.reset();
        view.draw(&snapshot, "10005", true, ProcScopeFilter::GpuOnly);
        assert!(view.count.text().contains("(1 more under All)"));
        assert!(view.pids().is_empty());
    });
}

#[test]
fn exact_pid_outranks_numeric_titles_and_reveals_its_page_even_when_the_title_matches() {
    with_view(|view| {
        let mut snapshot = synthetic(1, 187);
        for row in &mut snapshot.entries {
            row.name = "10186".into();
        }
        view.draw(&snapshot, "10186", false, ProcScopeFilter::All);
        assert_eq!(view.pids()[0], 10186);
        view.state.pages.reset();
        view.draw(&snapshot, "10186", true, ProcScopeFilter::All);
        assert!(view.pids().contains(&10186));
        assert!(view.pids().len() <= child_capacity(1));
        let children = view.list.first_child().unwrap().last_child().unwrap();
        let pager = children.first_child().unwrap();
        assert!(!next(&pager).is_sensitive());
        let prev = pager
            .first_child()
            .unwrap()
            .downcast::<gtk4::Button>()
            .unwrap();
        prev.emit_clicked();
        view.draw(&snapshot, "10186", true, ProcScopeFilter::All);
        assert!(!view.pids().contains(&10186));
        assert_eq!(view.pids().len(), child_capacity(1));
    });
}
