//! Thin facade for the `"appearance-rail-modules"` GTK4 card builder.
//!
//! - **Owns**: Assembling the rail modules card layout, building the async persistence closure,
//!   wiring clock/switch/capsule/restore controls, anchoring `refresh_owner` to
//!   `card.connect_destroy`, and kicking off the initial off-thread config load.
//! - **Submodules**:
//!   - `layout`: static GTK widget tree construction (`RailCardWidgets`).
//!   - `actions`: async persistence, module switch wiring, defaults/restore, and initial load.
//!   - `capsule_form`: pure Bidi-sanitized capsule validation and Add button wiring.
//!   - `tests`: headless unit tests for capsule validation, sanitization, and copy purity.
//! - **Does NOT own**: list row refresh logic (`super::lists_refresh`), capsule ID/probe helpers
//!   (`super::helpers`), or `appearance.json` rail style/edge controls.
//! - **Lifecycle safety**: Zero strong widget cycles — `refresh_ui` captures only `glib::WeakRef`
//!   and `WeakSegmentedControl`, `persist_cfg` captures only `WeakFnSlot` and `glib::WeakRef`,
//!   and `card.connect_destroy` clears both `refresh_slot` and `refresh_owner`.

mod actions;
mod capsule_form;
mod layout;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{RailClockFormat, RailLayoutConfig};

use self::actions::{
    build_persist_cfg, spawn_initial_load, wire_defaults_and_restore, wire_module_switches,
};
use self::capsule_form::wire_add_capsule_button;
use self::layout::build_rail_card_layout;
use super::helpers::WeakFnSlot;
use super::lists_refresh::{RefreshTargets, build_refresh_ui};
use crate::domains::{DomainCoordinator, build_segmented};
use crate::runtime::StudioRuntime;

/// Build Domain 1 card `"appearance-rail-modules"` inside Sub-tab `"layout"`.
pub(in crate::domains::appearance) fn build_rail_modules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ro = runtime.read_only_mode;
    let w = build_rail_card_layout(loc, ro);

    let state = Rc::new(RefCell::new(RailLayoutConfig::default()));
    let updating = Rc::new(Cell::new(false));
    let refresh_slot: WeakFnSlot = Rc::new(RefCell::new(None));

    let persist_cfg = build_persist_cfg(
        runtime,
        coord,
        Rc::clone(&state),
        w.status_lbl.downgrade(),
        Rc::clone(&refresh_slot),
        loc,
    );

    let clock_opts: Vec<(RailClockFormat, &str, Option<&str>)> = RailClockFormat::ALL
        .iter()
        .map(|&fmt| (fmt, fmt.label(loc), None))
        .collect();
    let clock_seg = {
        let st_ref = Rc::clone(&state);
        let upd_ref = Rc::clone(&updating);
        let persist_c = Rc::clone(&persist_cfg);
        build_segmented(&clock_opts, RailClockFormat::Standard24, move |fmt| {
            if ro || upd_ref.get() {
                return;
            }
            let mut next = st_ref.borrow().clone();
            next.clock_format = fmt;
            persist_c(
                next,
                tr(loc, "已更新侧栏时钟格式。", "Updated rail clock format."),
            );
        })
    };
    if ro {
        clock_seg.container.set_sensitive(false);
    }
    w.clock_row_trailing.append(&clock_seg.container);

    wire_module_switches(&w, &state, &updating, &persist_cfg, ro, loc);

    let refresh_ui = build_refresh_ui(
        Rc::clone(&state),
        Rc::clone(&updating),
        Rc::clone(&persist_cfg),
        RefreshTargets {
            order_w: w.order_list.downgrade(),
            cap_w: w.cap_list.downgrade(),
            lunar_w: w.lunar_sw.downgrade(),
            ws_w: w.ws_sw.downgrade(),
            apps_w: w.apps_sw.downgrade(),
            media_w: w.media_sw.downgrade(),
            dots_w: w.dots_sw.downgrade(),
            tray_w: w.tray_sw.downgrade(),
            batt_w: w.batt_sw.downgrade(),
            perf_w: w.perf_sw.downgrade(),
            ai_w: w.ai_sw.downgrade(),
            clock_seg_w: clock_seg.downgrade(),
        },
        ro,
        loc,
    );
    *refresh_slot.borrow_mut() = Some(Rc::downgrade(&refresh_ui));

    // Anchor strong owner on `card` and clear on destroy (zero cycle because `refresh_ui` holds only WeakRefs).
    type RefreshOwnerSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let refresh_owner: RefreshOwnerSlot = Rc::new(RefCell::new(Some(Rc::clone(&refresh_ui))));
    {
        let owner_d = Rc::clone(&refresh_owner);
        let slot_d = Rc::clone(&refresh_slot);
        w.card.connect_destroy(move |_| {
            *slot_d.borrow_mut() = None;
            *owner_d.borrow_mut() = None;
        });
    }

    wire_add_capsule_button(&w, &state, &persist_cfg, ro, loc);
    wire_defaults_and_restore(&w, runtime, coord, &state, &persist_cfg, &refresh_ui, loc);
    spawn_initial_load(
        runtime,
        coord,
        &state,
        &refresh_ui,
        w.status_lbl.downgrade(),
        loc,
    );

    w.card
}
