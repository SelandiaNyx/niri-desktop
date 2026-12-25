//! Card `"pkg-mirrorlist"`: `/etc/pacman.d/mirrorlist` inspector, regional presets strip,
//! bounded RTT benchmarker, fastest-first sort, and Polkit atomic save.
//!
//! - **Owns**: GTK card layout and orchestration across:
//!   - `helpers.rs`: weak widget handles, monotonic guard state, Bidi/control display sanitizer,
//!     and RTT merge/preservation helpers (raw URLs stay untouched for Polkit).
//!   - `load_preset.rs`: async `/etc/pacman.d/mirrorlist` loader, reload button, and regional
//!     preset strip wiring.
//!   - `actions.rs`: bounded RTT benchmark, fastest-first sort, and Polkit atomic save wiring.
//!   - `tests.rs`: focused unit tests for sanitization, stale-load guards, and RTT sentinel checks.
//! - **Does NOT own**: row rendering/formatters (`super::mirrorlist_helpers`) or `niridesk-sys`
//!   mirrorlist parsing, probing, and Polkit write logic.
//! - **Lifecycle invariant**: sibling widgets are held strictly via `glib::WeakRef` inside
//!   `WeakMirrorlistWidgets` (zero strong GTK reference cycles); `render_slot` and preset weak
//!   slots are cleared on `card.connect_destroy`.

mod actions;
mod helpers;
mod load_preset;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ArchMirrorEntry, ArchMirrorlistDocument, curated_mirror_region_presets,
};

use self::actions::{wire_benchmark_button, wire_save_button, wire_sort_button};
use self::helpers::{
    MirrorlistGuardState, MirrorlistState, WeakMirrorlistWidgets,
};
use self::load_preset::{build_trigger_load, wire_region_presets, wire_reload_button};
use super::mirrorlist_helpers::{
    RenderMirrorsSlot, build_mirrorlist_render_fn, mirror_region_preset_label,
};
use crate::domains::{
    DomainCoordinator, build_group_label, build_section_card, make_pill_button,
};
use crate::runtime::StudioRuntime;

pub(super) fn build_mirrorlist_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "Arch 软件源 Mirrorlist 测速与排序",
            "Arch Mirrorlist Speed Benchmarker",
        ),
        Some(tr(
            loc,
            "异步检测 /etc/pacman.d/mirrorlist 镜像站 RTT 延迟，按最快优先排序并切换启停，保存前自动留存备份。",
            "Probe live RTT latency across /etc/pacman.d/mirrorlist servers, sort fastest-first, toggle mirrors, and save via Polkit with backup.",
        )),
    );

    let enabled_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading...")));
    enabled_badge.add_css_class("nd-badge");
    enabled_badge.add_css_class("nd-tabular");
    let reload_btn = make_pill_button(tr(loc, "重新读取", "Reload"), false);
    let bench_btn = make_pill_button(tr(loc, "测速全部镜像", "Benchmark RTT"), false);
    let sort_btn = make_pill_button(tr(loc, "按最快排序", "Sort Fastest"), false);
    let save_btn = make_pill_button(tr(loc, "保存 Mirrorlist", "Save Mirrorlist"), true);

    bench_btn.set_sensitive(false);
    sort_btn.set_sensitive(false);
    save_btn.set_sensitive(false);
    if runtime.read_only_mode {
        bench_btn.set_tooltip_text(Some(ro_tip));
        sort_btn.set_tooltip_text(Some(ro_tip));
        save_btn.set_tooltip_text(Some(ro_tip));
    }

    actions.append(&enabled_badge);
    actions.append(&reload_btn);
    actions.append(&bench_btn);
    actions.append(&sort_btn);
    actions.append(&save_btn);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台解析 /etc/pacman.d/mirrorlist…",
        "Reading /etc/pacman.d/mirrorlist in the background...",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    // Regional Mirror Presets Strip (stages candidates in memory; saving always requires Polkit)
    let preset_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    preset_strip.set_hexpand(true);
    let preset_lbl = build_group_label(tr(loc, "地区预设", "Region Presets"));
    preset_lbl.set_valign(gtk4::Align::Center);
    preset_lbl.set_margin_top(0);
    preset_strip.append(&preset_lbl);

    let preset_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(6)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let mut preset_widgets = Vec::new();
    let preset_weak_btns = Rc::new(RefCell::new(Vec::new()));
    for spec in curated_mirror_region_presets() {
        let lbl = mirror_region_preset_label(spec.preset, loc);
        let p_btn = make_pill_button(lbl, false);
        p_btn.set_sensitive(false);
        if runtime.read_only_mode {
            p_btn.set_tooltip_text(Some(ro_tip));
        }
        preset_flow.insert(&p_btn, -1);
        preset_weak_btns
            .borrow_mut()
            .push((spec.preset, p_btn.downgrade()));
        preset_widgets.push((spec.preset, p_btn));
    }
    super::super::shared::set_flow_children_unfocusable(&preset_flow);
    preset_strip.append(&preset_flow);
    body.append(&preset_strip);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(170)
        .max_content_height(360)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&scroller);

    let doc_state: Rc<RefCell<ArchMirrorlistDocument>> =
        Rc::new(RefCell::new(ArchMirrorlistDocument::default()));
    let entries_state: Rc<RefCell<Vec<ArchMirrorEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));
    let guard = MirrorlistGuardState::new();
    let render_slot: RenderMirrorsSlot = Rc::new(RefCell::new(None));

    let render_fn = build_mirrorlist_render_fn(
        &list_box,
        &entries_state,
        &probed_once,
        guard.busy_cell(),
        &enabled_badge,
        &render_slot,
        runtime.read_only_mode,
        loc,
    );

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));

    let widgets = WeakMirrorlistWidgets {
        status_lbl: status_lbl.downgrade(),
        reload_btn: reload_btn.downgrade(),
        bench_btn: bench_btn.downgrade(),
        sort_btn: sort_btn.downgrade(),
        save_btn: save_btn.downgrade(),
        preset_btns: Rc::clone(&preset_weak_btns),
    };

    {
        let rs_clear = Rc::clone(&render_slot);
        let pb_clear = Rc::clone(&preset_weak_btns);
        card.connect_destroy(move |_| {
            if let Ok(mut rs) = rs_clear.try_borrow_mut() {
                rs.take();
            }
            if let Ok(mut pb) = pb_clear.try_borrow_mut() {
                pb.clear();
            }
        });
    }

    let state = MirrorlistState {
        doc: doc_state,
        entries: entries_state,
        probed_once,
        guard,
        render_fn,
    };

    let trigger_load = build_trigger_load(runtime, coord, &state, &widgets, loc);
    wire_reload_button(&reload_btn, &trigger_load);
    wire_region_presets(&preset_widgets, runtime.read_only_mode, coord, &state, &widgets, loc);
    wire_benchmark_button(&bench_btn, runtime, coord, &state, &widgets, loc);
    wire_sort_button(&sort_btn, runtime, coord, &state, &widgets, loc);
    wire_save_button(&save_btn, runtime, coord, &state, &widgets, loc);

    trigger_load(false);
    card
}
