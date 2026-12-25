//! Domain 1 Sub-tab 2 (`"layout"`) — 4-Way Spatial Rail Dock, Live UI Language Switcher,
//! Corner Profile Toggles, Compositor Animations & Backdrop Frosted Blur (`"appearance-shell-layout"`).
//!
//! - **What this facade owns**: Thin card assembly for [`build_shell_layout_card`], delegating
//!   display-free formatting and config helpers to `helpers`, row/control builders to `layout_rows`,
//!   and signal/async/sync wiring to `wiring`.
//! - **Does NOT own**: Theme presets/archetypes (`themes_presets/`), system fonts/icons/cursors
//!   (`fonts_sync/`), or identity/account (`identity_account/`).
//! - **Fault-isolation & safety boundaries**:
//!   - Niri KDL writes are gated via `niri validate -c` inside `spawn_scoped`.
//!   - Surface translucency badges read resolved theme state locally and degrade cleanly headless.
//!   - Theme updater and async completion closures downgrade widget handles to `glib::WeakRef` /
//!     `WeakSegmentedControl` to prevent reference cycles with destroyed GTK widgets.

mod helpers;
mod layout_rows;
mod wiring;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::AppearanceSyncHooks;
use crate::domains::{DomainCoordinator, build_group_label, build_section_card};
use crate::runtime::{StudioInitialData, StudioRuntime};

use self::helpers::{format_layout_summary, frosted_badge_label, is_frosted_opacity};
use self::layout_rows::{build_effects_list, build_rail_geometry_list};
use self::wiring::{
    register_shell_layout_updater, wire_effects_switches, wire_niri_animations_switch,
};

/// Build Card `"appearance-shell-layout"` for 4-way rail dock, language, corner profile,
/// animations, and frosted backdrop blur controls.
pub(super) fn build_shell_layout_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();

    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "侧栏停靠、界面语言与动效",
            "Rail Dock, Language & Visual Motion",
        ),
        Some(tr(
            loc,
            "控制 空间桌面侧栏四向边缘停靠、纯单语界面切换、几何圆角风格、合成器动效与毛玻璃半透明背景。",
            "Configure 4-edge Spatial Rail docking, strict single-language UI switching, corner geometry, compositor animations, and frosted surface translucency.",
        )),
    );

    let init_frosted = is_frosted_opacity(&init_cfg);
    let blur_probe_badge = gtk4::Label::new(Some(frosted_badge_label(loc, init_frosted)));
    blur_probe_badge.add_css_class("nd-badge");
    if init_frosted {
        blur_probe_badge.add_css_class("nd-badge-ok");
    }
    actions.append(&blur_probe_badge);

    // 1. Rail Style, 4-Way Dock, Language & Corner Profile in one hairline-grouped `.nd-list`
    body.append(&build_group_label(tr(loc, "侧栏与几何", "Rail & Geometry")));
    let layout = build_rail_geometry_list(runtime, coord, hooks, &init_cfg, loc);
    body.append(&layout.layout_list);

    // 2. Motion, Compositor Animations & Frosted Translucency/Blur Controls in `.nd-list`
    body.append(&build_group_label(tr(
        loc,
        "显示与动效",
        "Visuals & Motion",
    )));
    let effects = build_effects_list(&init_cfg, initial, runtime.read_only_mode, loc);
    body.append(&effects.effects_list);

    let status_lbl = gtk4::Label::new(Some(&format_layout_summary(&init_cfg)));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let updating_switches = Rc::new(Cell::new(false));
    wire_effects_switches(runtime, coord, hooks, &effects, &updating_switches);
    wire_niri_animations_switch(runtime, coord, &effects.niri_anim_switch, &status_lbl, loc);
    register_shell_layout_updater(
        hooks,
        &layout,
        &effects,
        &blur_probe_badge,
        &status_lbl,
        updating_switches,
    );

    card
}
