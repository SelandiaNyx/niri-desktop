//! Signal handlers and weak-handle theme synchronization
//! for `shell_layout`.
//!
//! - **What this file owns**:
//!   1. `tele_island_switch`, `motion_switch`, and `frosted_switch` signal wiring with a shared
//!      re-entrancy guard (`updating_switches`).
//!   2. The desktop animation row has a separate scoped editor in mod.rs.
//!   3. `hooks.register_theme_updater` callback syncing segmented controls, switches, frosted
//!      badge, and summary caption via downgraded weak handles.
//! - **Does NOT own**: Widget construction (`layout_rows.rs`), card chrome (`mod.rs`), or pure
//!   format/path helpers (`helpers.rs`).
//! - **Lifecycle & safety invariants**: Both async `spawn_scoped` completion closures and the
//!   registered theme updater capture only `glib::WeakRef` / `WeakSegmentedControl` handles so
//!   teardown never leaks or cycles destroyed GTK widgets.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use super::super::AppearanceSyncHooks;
use super::helpers::{
    format_layout_summary, frosted_badge_label, is_frosted_opacity,
    resolve_frosted_opacity_override,
};
use super::layout_rows::{EffectsControls, LayoutControls};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Wire telemetry island, reduced motion, and frosted blur switches with bidirectional feedback
/// suppression via `updating_switches`.
pub(super) fn wire_effects_switches(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    effects: &EffectsControls,
    updating_switches: &Rc<Cell<bool>>,
) {
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(updating_switches);
        effects
            .tele_island_switch
            .connect_state_set(move |_, show| {
                if !guard_ref.get() {
                    rt.theme_state.borrow_mut().rail_show_telemetry = show;
                    hooks_c.sync_rail_style_change(&rt, &coord_c);
                }
                glib::Propagation::Proceed
            });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(updating_switches);
        effects.motion_switch.connect_state_set(move |_, active| {
            if !guard_ref.get() {
                rt.theme_state.borrow_mut().reduced_motion = active;
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(updating_switches);
        effects.frosted_switch.connect_state_set(move |_, frosted| {
            if !guard_ref.get() {
                let mut st = rt.theme_state.borrow_mut();
                st.opacity_override = resolve_frosted_opacity_override(&st.preset_id, frosted);
                drop(st);
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }
}

/// Register a cycle-safe theme updater on `hooks` using downgraded weak widget handles.
pub(super) fn register_shell_layout_updater(
    hooks: &AppearanceSyncHooks,
    layout: &LayoutControls,
    effects: &EffectsControls,
    blur_probe_badge: &gtk4::Label,
    status_lbl: &gtk4::Label,
    updating_switches: Rc<Cell<bool>>,
) {
    let style_seg_w = layout.style_seg.downgrade();
    let edge_seg_w = layout.edge_seg.downgrade();
    let corner_seg_w = layout.corner_seg.downgrade();
    let tele_w = effects.tele_island_switch.downgrade();
    let motion_w = effects.motion_switch.downgrade();
    let frosted_w = effects.frosted_switch.downgrade();
    let blur_badge_w = blur_probe_badge.downgrade();
    let st_w = status_lbl.downgrade();

    hooks.register_theme_updater(move |cfg| {
        style_seg_w.set_active(cfg.rail_style);
        edge_seg_w.set_active(cfg.rail_edge);
        corner_seg_w.set_active(cfg.resolved.corner_profile);

        let frosted = is_frosted_opacity(cfg);
        updating_switches.set(true);
        if let Some(tele) = tele_w.upgrade()
            && tele.is_active() != cfg.rail_show_telemetry
        {
            tele.set_active(cfg.rail_show_telemetry);
        }
        if let Some(motion) = motion_w.upgrade()
            && motion.is_active() != cfg.reduced_motion
        {
            motion.set_active(cfg.reduced_motion);
        }
        if let Some(frosted_sw) = frosted_w.upgrade()
            && frosted_sw.is_active() != frosted
        {
            frosted_sw.set_active(frosted);
        }
        updating_switches.set(false);

        if let Some(badge) = blur_badge_w.upgrade() {
            let kind = if frosted {
                BadgeKind::Ok
            } else {
                BadgeKind::Neutral
            };
            set_badge_state(&badge, kind, frosted_badge_label(cfg.locale, frosted));
        }

        if let Some(st) = st_w.upgrade() {
            st.remove_css_class("nd-user-content");
            st.set_text(&format_layout_summary(cfg));
        }
    });
}
