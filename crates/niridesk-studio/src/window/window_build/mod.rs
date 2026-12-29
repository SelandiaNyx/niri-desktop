//! Main `build_studio_window` constructor assembling the header bar, fixed `240px` left
//! navigation rail, non-homogeneous content stack, nav history closures, and `Ctrl+K` overlay.
//!
//! - **Owns**: The `window_build` submodule facade re-exporting [`build_studio_window`],
//!   coordinating `chrome`, `navigation`, and `sanitize` plus destroy-time cycle breaking.
//! - **Does NOT own**: `NavHistory` / `StudioShell` types (`nav_history`), full UI rebuilds
//!   (`rebuild_ui`), heartbeat/hydration hooks (`wire_hooks`), or overlay UIs (`ctrl_k_jump`,
//!   `oobe_wizard`).
//! - **Safety & lifecycle boundaries**:
//!   - All navigation closures inside `navigation` hold `glib::WeakRef` widget handles and read
//!     `DomainCoordinator` through a destroy-cleared slot so GTK signal handlers cannot form
//!     strong reference cycles keeping the window alive after close.
//!   - External `niri_version` text is whitespace-collapsed and Bidi/control-sanitized in
//!     `sanitize` before badge formatting.

mod chrome;
mod help_overlay;
mod history_nav;
mod navigation;
mod sanitize;
pub(in crate::window) use sanitize::sanitize_niri_version_input;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;

use super::ctrl_k_jump::install_ctrl_k_jump_overlay;
use super::nav_history::StudioShell;
use super::oobe_wizard::install_oobe_wizard_overlay;
use super::rebuild_ui::{RebuildUiCtx, build_rebuild_all_fn};
use super::wire_hooks::{WireHooksCtx, wire_studio_hooks};
use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};
use crate::search_jump::{JumpItem, build_jump_catalog};

use chrome::build_studio_chrome;
use history_nav::install_mouse_nav;
use navigation::build_nav_wiring;

/// Build the complete monitor-adaptive (`960×640..1280×840`) 11-page (`Home` + 10 domains)
/// `AdwApplicationWindow`.
pub fn build_studio_window(
    app: Option<&libadwaita::Application>,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    initial_tab: StudioTab,
) -> StudioShell {
    let init_cfg = runtime.theme_state.borrow().clone();
    let init_loc = init_cfg.locale;
    let chrome = build_studio_chrome(app, &init_cfg, initial, initial_tab);

    let coord = DomainCoordinator::new(
        chrome.toast_overlay.clone(),
        chrome.overlay_host.clone(),
        initial_tab,
    );
    coord.set_locale(init_loc);
    coord.set_reduced_motion(init_cfg.reduced_motion);
    // Treat pre-hydrated snapshots (e.g. `StudioRuntime::initialize()` in `--self-test` /
    // screenshots) as already hydrated so Home secondary probes run right away without waiting
    // for a second rebuild pass; cold-start `initialize_fast()` sets this inside `apply_hydrated_fn`.
    coord.set_hydrated(initial.health_audit.is_some() || initial.telemetry.is_some());
    let data_state: Rc<RefCell<StudioInitialData>> = Rc::new(RefCell::new(initial.clone()));

    let nav = build_nav_wiring(&chrome, runtime, &coord, initial_tab);

    // ========================================================================
    // Instant `Ctrl+K` Single-Language Command & Setting Jump Bar Overlay
    // ========================================================================
    let jump_catalog: Rc<RefCell<Vec<JumpItem>>> =
        Rc::new(RefCell::new(build_jump_catalog(&initial.keybinds)));
    let (toggle_jump_fn, refresh_jump_locale_fn, close_jump_fn) = install_ctrl_k_jump_overlay(
        &chrome.window,
        &chrome.overlay_host,
        &chrome.stack,
        &jump_catalog,
        &coord,
        &runtime.theme_state,
        Rc::clone(&nav.activate_tab_only_fn),
        Rc::clone(&nav.switch_tab_fn),
        Rc::clone(&nav.navigate_card_fn),
        Rc::clone(&nav.record_history_fn),
        Rc::clone(&nav.go_back_fn),
        Rc::clone(&nav.go_forward_fn),
        Rc::clone(&nav.hydrated_once),
        Rc::clone(&nav.pending_post_hydrate_card),
    );
    *nav.close_jump_slot.borrow_mut() = Some(Rc::clone(&close_jump_fn));

    // First-Run OOBE Welcome Wizard overlay (auto-shown only on fresh first boot or `--welcome`)
    let oobe_handles = install_oobe_wizard_overlay(
        &chrome.window,
        &chrome.overlay_host,
        runtime,
        &data_state,
        &coord,
        Rc::clone(&nav.navigate_card_fn),
        &nav.close_jump_slot,
    );
    *nav.close_oobe_slot.borrow_mut() = Some(Rc::clone(&oobe_handles.close_fn));
    {
        let open_oobe = Rc::clone(&oobe_handles.open_fn);
        *coord.open_oobe_hook.borrow_mut() = Some(Rc::new(move || open_oobe(0)));
    }

    help_overlay::install(chrome.window.upcast_ref(), &chrome.overlay_host);
    install_mouse_nav(
        &chrome.window,
        &nav.go_back_fn,
        &nav.go_forward_fn,
        &close_jump_fn,
    );

    {
        let tj = Rc::clone(&toggle_jump_fn);
        let close_oobe_b = Rc::clone(&oobe_handles.close_fn);
        chrome.rail_jump_btn.connect_clicked(move |_| {
            close_oobe_b();
            tj(None);
        });
    }

    // Break strong widget/coordinator references owned by `window_build` on destroy
    // (complementing `wire_hooks`' cleanup of `locale_switch_hook`, `navigate_card_hook`,
    // and `close_jump_slot`).
    {
        let coord_slot_d = Rc::clone(&nav.coord_slot);
        let close_oobe_d = Rc::clone(&nav.close_oobe_slot);
        let row_tab_d = Rc::clone(&nav.row_tab_map);
        let tab_row_d = Rc::clone(&nav.tab_row_map);
        let open_oobe_d = Rc::clone(&coord.open_oobe_hook);
        chrome.window.connect_destroy(move |_| {
            if let Ok(mut s) = coord_slot_d.try_borrow_mut() {
                *s = None;
            }
            if let Ok(mut s) = close_oobe_d.try_borrow_mut() {
                *s = None;
            }
            if let Ok(mut s) = open_oobe_d.try_borrow_mut() {
                *s = None;
            }
            if let Ok(mut m) = row_tab_d.try_borrow_mut() {
                m.clear();
            }
            if let Ok(mut m) = tab_row_d.try_borrow_mut() {
                m.clear();
            }
        });
    }

    let rebuild_all_fn = build_rebuild_all_fn(RebuildUiCtx {
        window: &chrome.window,
        stack: &chrome.stack,
        nav_list: &chrome.nav_list,
        suppress_nav_signal: &nav.suppress_nav_signal,
        row_tab_map: &nav.row_tab_map,
        tab_row_map: &nav.tab_row_map,
        coord: &coord,
        runtime,
        data_state: &data_state,
        css_provider: &chrome.css_provider,
        activate_tab_only_fn: &nav.activate_tab_only_fn,
        sync_back_btn_fn: &nav.sync_back_btn_fn,
        jump_catalog: &jump_catalog,
        refresh_jump_locale_fn: &refresh_jump_locale_fn,
        refresh_oobe_locale_fn: &oobe_handles.refresh_locale_fn,
        hdr_brand: &chrome.hdr_brand,
        niri_badge: &chrome.niri_badge,
        hdr_mode_btn: &chrome.hdr_mode_btn,
        hdr_mode_icon: &chrome.hdr_mode_icon,
        hdr_loc_btn: &chrome.hdr_loc_btn,
        rj_lbl: &chrome.rj_lbl,
        footer_ipc_dot: &chrome.footer_ipc_dot,
        footer_ipc_val: &chrome.footer_ipc_val,
    });

    let wired = wire_studio_hooks(WireHooksCtx {
        window: &chrome.window,
        stack: &chrome.stack,
        coord: &coord,
        runtime,
        data_state: &data_state,
        rebuild_all_fn: &rebuild_all_fn,
        activate_tab_only_fn: &nav.activate_tab_only_fn,
        sync_back_btn_fn: &nav.sync_back_btn_fn,
        jump_catalog: &jump_catalog,
        hydrated_once: &nav.hydrated_once,
        pending_post_hydrate_card: &nav.pending_post_hydrate_card,
        close_jump_slot: &nav.close_jump_slot,
        niri_badge: &chrome.niri_badge,
        footer_ipc_dot: &chrome.footer_ipc_dot,
        footer_ipc_val: &chrome.footer_ipc_val,
        hdr_mode_btn: &chrome.hdr_mode_btn,
        hdr_loc_btn: &chrome.hdr_loc_btn,
    });

    StudioShell {
        window: chrome.window,
        stack: chrome.stack,
        nav_list: chrome.nav_list,
        coord,
        css_provider: chrome.css_provider,
        switch_tab_fn: nav.switch_tab_fn,
        navigate_card_fn: nav.navigate_card_fn,
        go_back_fn: nav.go_back_fn,
        go_forward_fn: nav.go_forward_fn,
        can_go_back_fn: nav.can_go_back_fn,
        can_go_forward_fn: nav.can_go_forward_fn,
        history_len_fn: nav.history_len_fn,
        toggle_jump_fn,
        open_oobe_fn: oobe_handles.open_fn,
        close_oobe_fn: oobe_handles.close_fn,
        is_oobe_open_fn: oobe_handles.is_open_fn,
        set_locale_fn: wired.set_locale_fn,
        apply_hydrated_fn: wired.apply_hydrated_fn,
    }
}
