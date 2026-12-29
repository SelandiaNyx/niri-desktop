//! Weak-reference selection state, quick preset buttons, and categorized P/E/HT core grid cards
//! for the CPU affinity editor.
//!
//! - **Owns**: [`CoreSelection`] (stores only `gtk4::glib::WeakRef` handles to toggle
//!   buttons and the selection count badge so signal closures never form strong GTK cycles),
//!   [`build_quick_presets_flow`], and [`build_core_group`].
//! - **Does NOT own**: editor chrome, Waydroid status notes, or commit wiring (`editor.rs`).
//! - **Safety**: Zero strong GTK widget refs stored inside `Rc` or closures; O(1) group toggle
//!   lookup via `HashSet`; checked `i32` grid coordinates via [`grid_position`].

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuTopologyInfo, LogicalCpuInfo};

use super::formatters::{format_core_chip_label, format_core_chip_tooltip, format_selection_badge};
use super::sanitize::{filter_online_selection, grid_position};
use crate::domains::{BadgeKind, make_pill_button, set_badge_state, set_pointer};

const CORE_GRID_COLS: usize = 4;

type WeakToggleList = Rc<RefCell<Vec<(u32, glib::WeakRef<gtk4::ToggleButton>)>>>;

/// Cycle-free reactive state shared across quick preset buttons, group toggles, and core chips.
///
/// Every GTK widget reference held here is a [`glib::WeakRef`] so destroying or replacing the
/// editor releases all toggle buttons and labels immediately without reference cycles.
#[derive(Clone)]
pub(super) struct CoreSelection {
    caption: Rc<crate::domains::app_controls::Caption>,
    selected: Rc<RefCell<HashSet<u32>>>,
    toggles: WeakToggleList,
    syncing: Rc<Cell<bool>>,
    sel_badge: glib::WeakRef<gtk4::Label>,
    online_set: Rc<HashSet<u32>>,
    total_online: usize,
    is_hybrid: bool,
    loc: UiLocale,
}

impl CoreSelection {
    pub(super) fn new(
        initial_selected: HashSet<u32>,
        online_set: HashSet<u32>,
        total_online: usize,
        is_hybrid: bool,
        sel_badge: &gtk4::Label,
        model: &gtk4::Label,
        loc: UiLocale,
    ) -> Self {
        Self {
            selected: Rc::new(RefCell::new(initial_selected)),
            toggles: Rc::new(RefCell::new(Vec::new())),
            syncing: Rc::new(Cell::new(false)),
            caption: crate::domains::app_controls::Caption::new(model),
            sel_badge: sel_badge.downgrade(),
            online_set: Rc::new(online_set),
            total_online,
            is_hybrid,
            loc,
        }
    }

    pub(super) fn selected_ids_sorted(&self) -> Vec<u32> {
        let mut chosen: Vec<u32> = self.selected.borrow().iter().copied().collect();
        chosen.sort_unstable();
        chosen
    }

    pub(super) fn contains(&self, cpu_id: u32) -> bool {
        self.selected.borrow().contains(&cpu_id)
    }

    pub(super) fn update_sel_badge(&self) {
        let Some(badge) = self.sel_badge.upgrade() else {
            return;
        };
        let cnt = self.selected.borrow().len();
        badge.set_text(&format_selection_badge(cnt, self.total_online, self.loc));
    }

    pub(super) fn apply_selection_set(&self, ids: &[u32]) {
        let new_set = filter_online_selection(ids, &self.online_set);
        *self.selected.borrow_mut() = new_set.clone();
        self.syncing.set(true);
        for (cpu_id, tb_weak) in self.toggles.borrow().iter() {
            if let Some(tb) = tb_weak.upgrade() {
                tb.set_active(new_set.contains(cpu_id));
            }
        }
        self.syncing.set(false);
        self.update_sel_badge();
    }

    fn toggle_group_ids(&self, group_ids: &HashSet<u32>) {
        let all_checked = {
            let s = self.selected.borrow();
            group_ids.iter().all(|id| s.contains(id))
        };
        let snap = {
            let mut s = self.selected.borrow_mut();
            for &id in group_ids {
                if all_checked {
                    s.remove(&id);
                } else {
                    s.insert(id);
                }
            }
            s.clone()
        };
        self.syncing.set(true);
        for (cid, tb_weak) in self.toggles.borrow().iter() {
            if group_ids.contains(cid)
                && let Some(tb) = tb_weak.upgrade()
            {
                tb.set_active(snap.contains(cid));
            }
        }
        self.syncing.set(false);
        self.update_sel_badge();
    }

    fn register_toggle(&self, cpu_id: u32, tb: &gtk4::ToggleButton) {
        let state_c = self.clone();
        tb.connect_toggled(move |b| {
            if state_c.syncing.get() {
                return;
            }
            if b.is_active() {
                state_c.selected.borrow_mut().insert(cpu_id);
            } else {
                state_c.selected.borrow_mut().remove(&cpu_id);
            }
            state_c.update_sel_badge();
        });
        self.toggles.borrow_mut().push((cpu_id, tb.downgrade()));
    }
}

/// Build the quick preset `FlowBox` (`All`, `P-Cores Only`, `E-Cores Only`, `P + HT`, etc.).
pub(super) fn build_quick_presets_flow(
    topo: &CpuTopologyInfo,
    state: &CoreSelection,
    loc: UiLocale,
) -> gtk4::FlowBox {
    let quick_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();

    let add_quick_btn = |label: &str, ids: Vec<u32>| {
        let b = make_pill_button(label, false);
        let state_c = state.clone();
        b.connect_clicked(move |_| state_c.apply_selection_set(&ids));
        quick_flow.insert(&b, -1);
        if let Some(child) = quick_flow.last_child() {
            child.set_focusable(false);
        }
    };

    // A live cgroup can explicitly pin every currently online CPU. Inheriting
    // from the parent is a separate choice when CPUs can be hotplugged.
    add_quick_btn(tr(loc, "全选", "Select all"), topo.all_online_ids.clone());
    // Only emit P/E quick presets on genuinely hybrid CPUs so homogeneous+SMT hosts rely on
    // "Physical Only" / "HT Only" / "Select all" without duplicate P-Core buttons.
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 P 核", "P-Cores Only"), topo.p_core_ids.clone());
    }
    if !topo.e_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 E 核", "E-Cores Only"), topo.e_core_ids.clone());
    }
    if topo.is_hybrid && topo.has_smt && !topo.p_core_ids.is_empty() {
        add_quick_btn(
            tr(loc, "P 核 + 超线程", "P + HT"),
            topo.p_cores_with_ht_ids(),
        );
    }
    if topo.has_smt && (!topo.p_core_ids.is_empty() || !topo.e_core_ids.is_empty()) {
        add_quick_btn(
            tr(loc, "仅物理核", "Physical Only"),
            topo.physical_core_ids(),
        );
    }
    if topo.has_smt {
        add_quick_btn(tr(loc, "仅超线程", "HT Only"), topo.ht_thread_ids.clone());
    }
    add_quick_btn(tr(loc, "清空勾选", "Clear"), Vec::new());
    quick_flow
}

/// Build one categorized core group card (`P-Cores`, `E-Cores`, or `Hyper-Threading`).
pub(super) fn build_core_group(
    title: &str,
    badge_txt: &str,
    badge_kind: BadgeKind,
    group_cpus: &[&LogicalCpuInfo],
    empty_msg: &str,
    state: &CoreSelection,
    loc: UiLocale,
) -> gtk4::Box {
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
        let group_ids: HashSet<u32> = group_cpus.iter().map(|c| c.cpu_id).collect();
        let toggle_group_btn = make_pill_button(tr(loc, "全选/取消", "Toggle All"), false);
        let state_c = state.clone();
        toggle_group_btn.connect_clicked(move |_| state_c.toggle_group_ids(&group_ids));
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

    for (idx, info) in group_cpus.iter().enumerate() {
        let Some((col, row)) = grid_position(idx, CORE_GRID_COLS) else {
            continue;
        };
        let tb = gtk4::ToggleButton::with_label(&format_core_chip_label(info, state.is_hybrid));
        tb.add_css_class("nd-pill-btn");
        tb.add_css_class("nd-tabular");
        tb.set_active(state.contains(info.cpu_id));
        set_pointer(&tb);
        state
            .caption
            .describe(&tb, &format_core_chip_tooltip(info, state.is_hybrid, loc));

        state.register_toggle(info.cpu_id, &tb);
        grid.attach(&tb, col, row, 1, 1);
    }
    card.append(&grid);
    card
}
