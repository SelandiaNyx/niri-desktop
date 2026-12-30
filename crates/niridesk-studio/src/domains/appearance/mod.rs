//! Domain 1 — 5-Sub-Tab Appearance, Layout, Fonts/Icons/Cursors, Identity & Terminal Workspace
//! (`StudioTab::Appearance`):
//!
//! - **What this file owns**: Thin facade exporting Domain 1's sibling modules and assembling the
//!   5-sub-tab segmented workspace in [`build_appearance_domain`], keeping the public signature
//!   100% compatible with `window.rs` and wiring `Ctrl+K` preset application plus external theme
//!   toggle synchronization.
//! - **Sibling layout**:
//!   - `sync_hooks`: [`AppearanceSyncHooks`] coordinator & WCAG contrast badge formatters.
//!   - `subtabs`: [`subtab_labels`] metadata and per-subtab card assembly / jump registration.
//!   - `tests`: display-free unit tests for metadata, contrast badges, and copy hygiene.
//!   - Existing card modules/subdirs (`themes_presets/`, `shell_layout.rs`, `fonts_sync/`,
//!     `identity_account/`, `terminal_studio/`, etc.) own their individual card UIs.
//! - **Does NOT own**: Other Studio domains, `domains/mod.rs`, `search_jump.rs`, or `niridesk-sys`.
//! - **Fault-isolation & synchronization**: Each sub-tab owns an isolated vertical
//!   `ScrolledWindow`. [`AppearanceSyncHooks`] uses a re-entrancy guard so external theme toggles
//!   and sub-tab updates never panic or loop.

pub mod accessibility_ui;
pub mod dynamic_remix;
pub mod fonts_sync;
pub mod identity_account;
pub mod preview_stage;
pub mod rail_modules_ui;
mod rail_placement;
pub mod shell_layout;
pub mod stage_policy;
pub mod terminal_studio;
pub mod theme_packs_schedule;
pub mod themes_presets;
pub mod users_biometrics_ui;

mod object_review;
mod subtabs;
mod sync_hooks;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;

use crate::domains::{DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) use subtabs::subtab_labels;
pub(super) use sync_hooks::{AppearanceSyncHooks, format_wcag_contrast_badge};

/// Construct Domain 1 (`StudioTab::Appearance`) as a 5-sub-tab segmented workspace.
pub fn build_appearance_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let init_cfg = runtime.theme_state.borrow().clone();
    let loc = init_cfg.locale;
    let init_hero_badge = sync_hooks::compact_theme_badge_label(&init_cfg.resolved, loc);

    let (themes_scroller, themes_page) = create_subtab_scroller();
    let (layout_scroller, layout_page) = create_subtab_scroller();
    let (fonts_scroller, fonts_page) = create_subtab_scroller();
    let (identity_scroller, identity_page) = create_subtab_scroller();
    let (terminal_scroller, terminal_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 5] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            themes_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            layout_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            fonts_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            identity_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[4].0,
            meta[4].1,
            meta[4].2,
            terminal_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let frame = build_domain_frame(&init_hero_badge, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hooks = AppearanceSyncHooks::new(frame.status_badge);

    let target = |slug, scroller, page| subtabs::SubtabTarget {
        slug,
        switch_to: &pane.switch_to,
        scroller,
        page,
    };

    subtabs::populate_themes_subtab(
        runtime,
        initial,
        coord,
        &hooks,
        &target("themes", &themes_scroller, &themes_page),
        loc,
    );
    subtabs::populate_layout_subtab(
        runtime,
        coord,
        &hooks,
        &init_cfg,
        &target("layout", &layout_scroller, &layout_page),
        loc,
    );
    subtabs::populate_fonts_sync_subtab(
        runtime,
        coord,
        &hooks,
        &target("fonts-sync", &fonts_scroller, &fonts_page),
        loc,
    );
    subtabs::populate_identity_subtab(
        runtime,
        initial,
        coord,
        &target("identity", &identity_scroller, &identity_page),
        loc,
    );
    subtabs::populate_terminal_subtab(
        runtime,
        coord,
        &hooks,
        &target("terminal", &terminal_scroller, &terminal_page),
        loc,
    );

    // Register Ctrl+K `ApplyThemePreset` hook.
    let preset_hook: Rc<dyn Fn(&str)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        Rc::new(move |preset_id: &str| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.dynamic_palette_active = false;
                guard.corner_override = None;
                guard.opacity_override = None;
            }
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        })
    };
    *coord.apply_preset_hook.borrow_mut() = Some(Rc::clone(&preset_hook));

    // Keep Domain 1 widgets synced when theme is toggled externally (e.g., header Dark/Light button).
    {
        let hooks_ext = hooks.clone();
        coord.on_theme_changed(move |new_cfg| {
            if !hooks_ext.is_notifying() {
                hooks_ext.apply_ui_updates(new_cfg);
            }
        });
    }

    // Break GTK ↔ `Rc` updater and preset-hook cycles when Domain 1 is torn down.
    {
        let hooks_destroy = hooks;
        let coord_destroy = coord.clone();
        let preset_hook_destroy = Rc::downgrade(&preset_hook);
        outer_scroller.connect_destroy(move |_| {
            hooks_destroy.clear_hooks();
            if let Some(target_hook) = preset_hook_destroy.upgrade()
                && let Ok(mut slot) = coord_destroy.apply_preset_hook.try_borrow_mut()
                && slot
                    .as_ref()
                    .is_some_and(|cur| Rc::ptr_eq(cur, &target_hook))
            {
                *slot = None;
            }
        });
    }

    outer_scroller
}
